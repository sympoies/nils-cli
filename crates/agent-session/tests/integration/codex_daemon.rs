use super::cli::{run, write_executable, write_resumable_session_record_with_agent_bin};
use pretty_assertions::assert_eq;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

fn fixture(dir: &Path) -> nils_test_support::tempdir::ScopedTempDir {
    let home = dir.join("codex-home");
    fs::create_dir(&home).unwrap();
    let (socket_dir, socket) = nils_test_support::short_socket_path("tmux.sock");
    let tmux = dir.join("private-tmux");
    write_executable(
        &tmux,
        &format!(
            "#!/bin/sh\nexec tmux -f /dev/null -S {} \"$@\"\n",
            shell_words::quote(&socket.to_string_lossy())
        ),
    );
    let codex = dir.join("codex");
    write_executable(
        &codex,
        r#"#!/bin/sh
set -eu
daemon="$CODEX_HOME/daemon-owner"
case "$1" in
  --version) echo 'codex-cli 0.177.3'; exit ;;
  --help) cat "$CODEX_HOME/options"; exit ;;
  app-server) exit 1 ;;
esac
result="$CODEX_HOME/$AGENT_SESSION_ID"
case " $* " in
  *" --no-daemon "*) ;;
  *)
    # A shared server retains the identity of its first launcher.
    if [ ! -f "$daemon" ]; then printf %s "$AGENT_SESSION_ID" > "$daemon"; fi
    export AGENT_SESSION_ID="$(cat "$daemon")"
    ;;
esac
if [ -f "$AGENT_SESSION_STATE_DIR/sessions/$AGENT_SESSION_ID/session.json" ]; then
    sh -c 'printf %s "$AGENT_SESSION_ID"' > "$result.tmp"
else
    printf %s refused > "$result.tmp"
fi
case " $* " in
  *" resume "*)
    printf '%s\n' '{"hook_event_name":"UserPromptSubmit","session_id":"resume-session-id","turn_id":"fixture-turn"}' |
      "$AGENT_SESSION_BIN" activity hook --agent codex
    "$AGENT_SESSION_BIN" activity notify --agent codex \
      '{"type":"agent-turn-complete","thread-id":"resume-session-id","turn-id":"fixture-turn"}'
    ;;
esac
mv "$result.tmp" "$result"
# Restart observes the resumed Codex prompt in the pane.
printf '› \033[2mAsk Codex to do anything\033[0m\n\n  100%% left\n'
exec sleep 30
"#,
    );
    socket_dir
}

fn invoke(dir: &Path, args: &[&str]) -> nils_test_support::cmd::CmdOutput {
    let state = dir.join("state");
    let tmux = dir.join("private-tmux");
    let codex = dir.join("codex");
    let home = dir.join("codex-home");
    let mut argv = vec!["--state-dir", state.to_str().unwrap()];
    argv.extend_from_slice(args);
    argv.extend(["--format", "json"]);
    let output = run(
        dir,
        &argv,
        &[
            ("AGENT_SESSION_TMUX_BIN", tmux.to_str().unwrap()),
            ("AGENT_SESSION_CODEX_BIN", codex.to_str().unwrap()),
            ("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "10"),
            ("CODEX_HOME", home.to_str().unwrap()),
        ],
    );
    assert_eq!(
        output.code,
        0,
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    output
}

fn shell_result(home: &Path, id: &str) -> String {
    let path = home.join(id);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::read_to_string(path).unwrap()
}

#[test]
fn deleted_daemon_owner_does_not_block_the_next_shell_command() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _socket = fixture(dir);
    let home = dir.join("codex-home");
    let state = dir.join("state");
    let start = |id: &str| {
        let output = invoke(dir, &["start", "--agent", "codex", "--id", id]);
        let result = shell_result(&home, id);
        invoke(dir, &["delete", id]);
        (result, output)
    };

    // Seed the shared daemon with a CLI that lacks the opt-out.
    fs::write(home.join("options"), "  --no-daemon-mode\n").unwrap();
    let (first, output) = start("first");
    assert_eq!(first, "first");
    assert!(!state.join("sessions/first/session.json").exists());
    let owner = home.join("daemon-owner");
    assert_eq!(fs::read_to_string(&owner).unwrap(), "first");

    fs::write(home.join("options"), "  --no-daemon\n").unwrap();
    assert_eq!(start("second").0, "second");
    assert_eq!(fs::read_to_string(owner).unwrap(), "first");
    assert!(
        output
            .stderr_text()
            .contains("did not advertise --no-daemon")
    );
    assert!(output.stderr_text().contains("may share a daemon"));
}

#[test]
fn resume_and_restart_isolate_a_stored_launch_from_the_daemon() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _socket = fixture(dir);
    let home = dir.join("codex-home");
    fs::write(home.join("options"), "  --no-daemon\n").unwrap();
    fs::write(home.join("daemon-owner"), "deleted").unwrap();
    write_resumable_session_record_with_agent_bin(
        &dir.join("state"),
        "stored",
        "codex",
        "as-stored",
        dir,
        &[
            "resume",
            "resume-session-id",
            "--cd",
            dir.to_str().unwrap(),
            "--no-alt-screen",
        ],
        Some(&dir.join("codex")),
    );
    invoke(dir, &["resume", "stored"]);
    let resumed = shell_result(&home, "stored");
    fs::remove_file(home.join("stored")).unwrap();
    invoke(
        dir,
        &[
            "restart",
            "stored",
            "--force",
            "--stop-timeout",
            "1",
            "--ready-timeout",
            "5",
        ],
    );
    let restarted = shell_result(&home, "stored");
    invoke(dir, &["delete", "stored"]);
    assert_eq!(resumed, "stored");
    assert_eq!(restarted, "stored");
}
