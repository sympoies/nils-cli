use super::*;
use pretty_assertions::assert_eq;

#[test]
fn incomplete_holder_probes_retain_target() {
    for script in [
        "#!/bin/sh\nexit 2\n",
        "#!/bin/sh\necho 'incomplete inventory' >&2\nexit 1\n",
        "#!/bin/sh\nprintf malformed\n",
        "#!/bin/sh\nexit 0\n",
        "#!/bin/sh\nexec python3 -c 'import sys; sys.stdout.write(\"x\" * (9 * 1024 * 1024))'\n",
    ] {
        let fixture = RemovalFixture::new();
        fixture.probes.write_exe("lsof", script);
        fixture.refused("removal-proof-unavailable");
    }
}

#[test]
fn unfiltered_process_inventory_is_not_requested() {
    let fixture = RemovalFixture::new();
    // Enforce target selection and prove a reported outside name cannot undo
    // lsof's positive inode selection. No real OS probe is used in this test.
    fixture.probes.write_exe("lsof", "#!/bin/sh\n[ \"$1\" = -nP ] && [ \"$2\" = -F0pcfn ] && [ \"$3\" = +D ] && [ -d \"$4\" ] && [ \"$5\" = -x ] && [ \"$6\" = f ] || exit 2\nprintf 'p2147483647\\0cworker\\0\\nfmem\\0noutside-alias\\0\\n'\n");
    let result = fixture.remove("safe");
    assert_eq!(
        parse_json(&result)["error"]["code"],
        "removal-process-active",
        "{}",
        result.stdout_text()
    );
    assert!(Path::new(&fixture.target).exists());
}

#[test]
fn real_inventory_retains_mapping_without_a_descriptor() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let fixture = RemovalFixture::new();
    let path = Path::new(&fixture.target).join("README.md");
    let mut child = Command::new("python3")
        .args([
            "-c",
            include_str!("mapped_holder.py"),
            path.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    // Exercise the system-wide production selection, with no PID restriction.
    fixture.probes.write_exe(
        "lsof",
        "#!/bin/sh\nexec /usr/bin/env PATH=/usr/bin:/usr/sbin:/bin:/sbin lsof \"$@\"\n",
    );
    let result = fixture.remove("safe");
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(
        parse_json(&result)["error"]["code"],
        "removal-process-active",
        "{}",
        result.stdout_text()
    );
    assert_eq!(parse_json(&result)["error"]["details"]["pid"], child.id());
    assert!(path.exists());
}

#[test]
fn removal_completes_when_the_launch_symlink_disappears() {
    // A package upgrade relinks `bin/git-cli` while the running version's own
    // file stays in place. The fence must keep using the running executable.
    let fixture = RemovalFixture::new();
    let bin = tempfile::TempDir::new().unwrap();
    let launch = bin.path().join("git-cli");
    std::os::unix::fs::symlink(fixture.harness.git_cli_bin(), &launch).unwrap();
    // The session inventory is an early fence probe; later probes still follow.
    fixture.probes.write_exe(
        "agent-session",
        &format!(
            "#!/bin/sh\nrm -f '{}'\nprintf '%s\\n' '{{\"ok\":true,\"data\":[]}}'\n",
            launch.display()
        ),
    );
    let result = nils_test_support::cmd::run_with(
        &launch,
        &["worktree", "remove", "safe", "--format", "json"],
        &fixture.options(fixture.repo.path()),
    );
    assert!(
        fs::symlink_metadata(&launch).is_err(),
        "the launch symlink must be gone before the later probes"
    );
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    assert!(!Path::new(&fixture.target).exists());
}

#[test]
fn removal_reports_group_writable_worker_parent() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = RemovalFixture::new();
    let bin = tempfile::TempDir::new().unwrap();
    let worker = bin.path().join("git-cli");
    fs::copy(fixture.harness.git_cli_bin(), &worker).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(bin.path(), fs::Permissions::from_mode(0o770)).unwrap();
    let remove = |format| {
        let result = nils_test_support::cmd::run_with(
            &worker,
            &["worktree", "remove", "safe", "--format", format],
            &fixture.options(fixture.repo.path()),
        );
        assert_eq!(result.code, 65);
        assert!(Path::new(&fixture.target).exists());
        for stream in [result.stdout_text(), result.stderr_text()] {
            assert!(!stream.contains(bin.path().to_str().unwrap()));
        }
        result
    };
    let text = remove("text").stderr_text();
    let json = parse_json(&remove("json"));
    let error = &json["error"];
    assert_eq!(error["code"], "removal-proof-unavailable");
    assert_eq!(
        error["details"]["reason"],
        "dirty-checkout-resource-unavailable"
    );
    let cause = "worker-path-group-writable";
    let remedy = "Remove group write permission from the worker parent directory";
    assert_eq!(error["details"]["cause"], cause);
    assert!(error["hint"].as_str().unwrap().contains(remedy));
    assert!(text.contains(cause));
    assert!(text.contains(remedy));
}
