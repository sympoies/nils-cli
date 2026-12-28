//! The local list follows the running launch, even when the reader uses another build.
use super::cli::{fake_agent, fake_tmux, sha256_hex, write_executable};
use nils_test_support::cmd::run_with;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

const CANARY: &str = "synthetic-unrelated-value";

fn install(dir: &Path, version: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let binary = dir.join(nils_common::session_binary::NAME);
    let source = env!("CARGO_BIN_EXE_agent-session");
    if fs::hard_link(source, &binary).is_err() {
        fs::copy(source, &binary).unwrap();
    }
    write_executable(
        &dir.join("agent-hook"),
        &format!(
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 64\necho '{CANARY}' >&2\necho 'agent-hook {version} (fixture)'\n"
        ),
    );
    binary
}

fn cli(dir: &Path, binary: &Path, args: &[&str]) -> Value {
    let options = super::hermetic_provider_options(dir)
        .with_env("AGENT_SESSION_TMUX_BIN", dir.join("tmux").to_str().unwrap())
        .with_env(
            "AGENT_SESSION_FAKE_TMUX_LOG",
            dir.join("tmux.log").to_str().unwrap(),
        )
        .with_env(
            "AGENT_SESSION_FAKE_TMUX_HAS_SESSION",
            if args[0] == "resume" { "0" } else { "1" },
        )
        .with_env("NILS_TEST_PANE_LIFETIME_MS", "500")
        .with_env("UNRELATED_SETTING", CANARY);
    let state = dir.join("state");
    let mut command = vec!["--state-dir", state.to_str().unwrap()];
    command.extend(args);
    command.extend(["--format", "json"]);
    let out = run_with(binary, &command, &options);
    assert!(!out.stdout_text().contains(CANARY));
    assert!(!out.stderr_text().contains(CANARY));
    assert_eq!(out.code, 0, "{}", out.stderr_text());
    out.stdout_json()["data"].clone()
}

fn start(dir: &Path, binary: &Path) {
    fake_tmux(dir);
    let agent = fake_agent(dir, "claude");
    cli(
        dir,
        binary,
        &[
            "start",
            "--agent",
            "claude",
            "--id",
            "sample",
            "--cwd",
            dir.to_str().unwrap(),
            "--agent-bin",
            agent.to_str().unwrap(),
            "--paste-delay-ms",
            "0",
        ],
    );
}

fn list(dir: &Path) -> Value {
    let rows = cli(
        dir,
        Path::new(env!("CARGO_BIN_EXE_agent-session")),
        &["list"],
    );
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["id"], "sample");
    assert_eq!(rows[0]["status"], "running");
    assert!(rows[0].get("nils_cli_bundle").is_some());
    rows[0]["nils_cli_bundle"].clone()
}

#[test]
fn older_launch_is_distinct_from_the_reader_and_resume_replaces_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let old = install(&dir.join("first"), "0.1.0");
    let new = install(&dir.join("second"), "0.2.0");
    start(dir, &old);
    assert_eq!(
        list(dir),
        json!({"version":"0.1.0", "agent_hook":old.with_file_name("agent-hook").canonicalize().unwrap()})
    );

    let session = dir.join("state/sessions/sample");
    let record: Value =
        serde_json::from_slice(&fs::read(session.join("session.json")).unwrap()).unwrap();
    let launch = record["runtime"]["launch_id"].as_str().unwrap();
    let capability = session.join(format!("coordination/capability-{}", sha256_hex(launch)));
    cli(
        dir,
        &old,
        &[
            "broker",
            "stop",
            "--session",
            "sample",
            "--capability-file",
            capability.to_str().unwrap(),
        ],
    );
    fs::remove_file(session.join("coordination/heartbeat")).unwrap();
    let group = record["delete_tmux_identity"]["process_group_id"]
        .as_i64()
        .unwrap() as libc::pid_t;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while unsafe { libc::kill(-group, 0) } == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture pane still running"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    cli(dir, &new, &["resume", "sample"]);
    assert_eq!(
        list(dir),
        json!({"version":"0.2.0", "agent_hook":new.with_file_name("agent-hook").canonicalize().unwrap()})
    );
}

#[test]
fn unknown_launch_stays_listed_without_forwarding_probe_output() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let binary = install(&dir.join("invalid"), CANARY);
    start(dir, &binary);
    assert_eq!(list(dir), Value::Null);
}

#[test]
fn a_moved_package_link_invalidates_the_launch_version() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let old = install(&dir.join("Cellar/nils-cli/first/bin"), "0.1.0");
    let new = install(&dir.join("Cellar/nils-cli/second/bin"), "0.2.0");
    let link = dir.join("bin");
    symlink(old.parent().unwrap(), &link).unwrap();
    start(dir, &link.join(nils_common::session_binary::NAME));
    assert_eq!(list(dir)["version"], "0.1.0");
    fs::remove_file(&link).unwrap();
    symlink(new.parent().unwrap(), &link).unwrap();
    assert_eq!(list(dir), Value::Null);
}
