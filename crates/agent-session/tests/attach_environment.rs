//! `agent-session attach` must reach the session from a shell that already runs
//! inside tmux.
//!
//! tmux refuses a nested client while `TMUX` is set, so the tmux process the CLI
//! spawns must not inherit that variable from the calling shell.

use nils_test_support::cmd::{CmdOptions, run_resolved};
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Records the child environment and argv the CLI handed to tmux.
const FAKE_TMUX: &str = r#"#!/bin/sh
: "${ATTACH_TEST_ENV_LOG:?}"
: "${ATTACH_TEST_ARGV_LOG:?}"
if [ -n "${TMUX+x}" ]; then
    printf 'TMUX_SET %s\n' "$TMUX" >"$ATTACH_TEST_ENV_LOG"
else
    printf 'TMUX_UNSET\n' >"$ATTACH_TEST_ENV_LOG"
fi
printf '%s\n' "$@" >"$ATTACH_TEST_ARGV_LOG"
exit 0
"#;

fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write fake tmux");
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("fake tmux mode");
}

fn write_private(path: &Path, body: &str) {
    fs::write(path, body).expect("write fixture");
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("fixture mode");
}

/// A non-`agy` record, so the attach path skips the bridge peer check.
fn seed_session(state_dir: &Path, id: &str) {
    let sessions = state_dir.join("sessions");
    let session = sessions.join(id);
    fs::create_dir_all(&session).expect("create session fixture");
    for directory in [state_dir, sessions.as_path(), session.as_path()] {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
            .expect("private directory mode");
    }
    let tmux_session = format!("hs-codex-{id}");
    write_private(
        &session.join("session.json"),
        &serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "agent-session.session.v1",
            "id": id,
            "agent": "codex",
            "mode": "interactive",
            "cwd": "/tmp",
            "tmux_session": tmux_session,
            "created_at": "2030-01-01T00:00:00Z",
            "updated_at": "2030-01-01T00:00:00Z",
            "runtime": {
                "kind": "tmux",
                "tmux_session": tmux_session,
                "generation": 1,
                "started_at": "2030-01-01T00:00:00Z",
                "launch_id": "fixture-launch"
            }
        }))
        .expect("session JSON"),
    );
}

#[test]
fn attach_drops_tmux_from_the_spawned_client_environment() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state_dir = tmp.path().join("state");
    fs::create_dir_all(&state_dir).expect("state dir");
    seed_session(&state_dir, "attach-env");

    let tmux_bin = tmp.path().join("tmux");
    write_executable(&tmux_bin, FAKE_TMUX);
    let env_log = tmp.path().join("tmux-env.log");
    let argv_log = tmp.path().join("tmux-argv.log");

    let state_arg = state_dir.to_str().expect("UTF-8 state dir");
    let tmux_arg = tmux_bin.to_str().expect("UTF-8 tmux path");
    let output = run_resolved(
        "agent-session",
        &[
            "--state-dir",
            state_arg,
            "attach",
            "attach-env",
            "--tmux-bin",
            tmux_arg,
        ],
        &CmdOptions::new()
            // The shell the command is pasted into already runs inside tmux.
            .with_env("TMUX", "/tmp/nested-probe,1730000000,0")
            .with_env(
                "ATTACH_TEST_ENV_LOG",
                env_log.to_str().expect("UTF-8 env log"),
            )
            .with_env(
                "ATTACH_TEST_ARGV_LOG",
                argv_log.to_str().expect("UTF-8 argv log"),
            ),
    );
    assert_eq!(output.code, 0, "stderr={}", output.stderr_text());

    assert_eq!(
        fs::read_to_string(&env_log).expect("tmux environment record"),
        "TMUX_UNSET\n",
        "attach must not hand TMUX to the tmux client"
    );

    let argv = fs::read_to_string(&argv_log).expect("tmux argv record");
    let argv: Vec<&str> = argv.lines().collect();
    assert_eq!(argv.first().copied(), Some("attach-session"));
    assert!(
        argv.contains(&"-t"),
        "attach must still target the session: {argv:?}"
    );
    assert!(
        argv.contains(&"hs-codex-attach-env"),
        "attach must still name the session: {argv:?}"
    );
}
