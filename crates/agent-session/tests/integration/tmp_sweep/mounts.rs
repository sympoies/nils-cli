use super::*;
use pretty_assertions::assert_eq;
use std::process::Command;

fn namespace() -> Command {
    let mut command = Command::new("unshare");
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LC_ALL", "C")
        .args([
            "--user",
            "--map-root-user",
            "--mount",
            "--propagation",
            "private",
            "--",
        ]);
    command
}

fn private_namespaces_available() -> bool {
    let probe = namespace().arg("true").output();
    match probe {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped: unshare is unavailable");
            false
        }
        Ok(output)
            if !output.status.success()
                && String::from_utf8_lossy(&output.stderr).contains("Operation not permitted") =>
        {
            eprintln!("skipped: private user/mount namespaces are unavailable");
            false
        }
        other => {
            assert!(other.unwrap().status.success(), "namespace probe failed");
            true
        }
    }
}

#[test]
fn sweep_preserves_a_same_device_bind_mount_and_its_external_contents() {
    if !private_namespaces_available() {
        return;
    }

    let fixture = tempfile::TempDir::new().unwrap();
    let home = fixture.path().join("home");
    let state = fixture.path().join("state");
    let external = fixture.path().join("external-volume");
    fs::create_dir_all(&external).unwrap();
    fs::write(external.join("keep"), "external canary").unwrap();
    owned_dir(&home, &state, "expired");
    let candidate = home.join("tmp/expired");
    let mountpoint = candidate.join("mounted");
    fs::create_dir(&mountpoint).unwrap();
    // Same device on both sides: st_dev alone cannot recognize this boundary.
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        fs::metadata(&external).unwrap().dev(),
        fs::metadata(&mountpoint).unwrap().dev()
    );
    let report = sweep_with_bind_mount(fixture.path(), &external, &mountpoint);
    assert_eq!(
        fs::read_to_string(external.join("keep")).ok().as_deref(),
        Some("external canary"),
        "sweep crossed the mount boundary"
    );
    assert!(candidate.join(OWNER_FILE).is_file());
    assert_eq!(report["data"]["removed"], 0);
    assert_eq!(report["data"]["retained"]["untrusted"], 1);
}

#[test]
fn sweep_keeps_the_whole_tree_for_a_bind_mounted_socket() {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixListener;

    if !private_namespaces_available() {
        return;
    }

    let (fixture, socket) = nils_test_support::short_socket_path("s");
    let _listener = UnixListener::bind(&socket).unwrap();
    let home = fixture.path().join("home");
    owned_dir(&home, &fixture.path().join("state"), "expired");
    let dir = home.join("tmp/expired");
    let mountpoint = dir.join("nested/mounted");
    fs::write(&mountpoint, "covered").unwrap();

    let report = sweep_with_bind_mount(fixture.path(), &socket, &mountpoint);
    // A late unlink failure on a busy mount must not count as a preflight refusal.
    assert_eq!(report["data"]["retained"]["untrusted"], 1);
    assert_eq!(report["data"]["removed"], 0);
    assert!(dir.join(OWNER_FILE).is_file());
    assert_eq!(fs::read(dir.join("scratch.txt")).unwrap(), b"data");
    assert_eq!(
        fs::read(dir.join("nested/scratch.txt")).unwrap(),
        b"nested data"
    );
    assert_eq!(fs::read(mountpoint).unwrap(), b"covered");
    assert!(socket.metadata().unwrap().file_type().is_socket());
}

fn sweep_with_bind_mount(fixture: &Path, source: &Path, mountpoint: &Path) -> Value {
    // The mapped namespace identity need not traverse the build user's home.
    let binary = fixture.join("agent-session");
    fs::copy(nils_test_support::bin::resolve("agent-session"), &binary).unwrap();
    let output = namespace()
        .env("AGENT_HOME", fixture.join("home"))
        .args([
            "sh",
            "-eu",
            "-c",
            "mount --bind \"$1\" \"$2\"; exec \"$3\" --state-dir \"$4\" tmp sweep --grace-secs 0 --format json",
            "fixture",
        ])
        .arg(source)
        .arg(mountpoint)
        .arg(binary)
        .arg(fixture.join("state"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "fixture sweep failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
