//! `agent-session attach` must reach the session from a shell that already runs
//! inside tmux.
//!
//! tmux refuses a nested client while `TMUX` is set, so the tmux process the CLI
//! spawns must not inherit that variable from the calling shell.

use nils_test_support::cmd::{CmdOptions, run_resolved};
use pretty_assertions::{assert_eq, assert_ne};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[path = "common/cache.rs"]
mod cache;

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

fn with_private_servers(check: impl FnOnce(&Path, &Path, &dyn Fn() -> Command)) {
    let (dir, socket) = nils_test_support::short_socket_path("caller.sock");
    let root = dir.path();
    let tmux = nils_common::process::find_in_path("tmux").expect("tmux required");
    let client = root.join("client");
    // Pin both routes to private sockets. Control mode makes attach work without a tty.
    write_executable(
        &client,
        r#"#!/bin/sh
root=${0%/*}
case "$TMUX" in
    "$root/caller.sock,"*) touch "$root/probed-caller"; socket="$root/caller.sock" ;;
    "") socket="$root/session.sock" ;;
    *) exit 1 ;;
esac
if [ "$START_ON_CALLER" = 1 ]; then socket="$root/caller.sock"; fi
if [ "$1" = attach-session ]; then set -- -C "$@"; fi
exec "$REAL_TMUX" -S "$socket" -f /dev/null "$@"
"#,
    );
    struct Servers<'a>(&'a Path, &'a Path);
    impl Drop for Servers<'_> {
        fn drop(&mut self) {
            for socket in ["caller.sock", "session.sock"] {
                let _ = Command::new(self.0)
                    .arg("-S")
                    .arg(self.1.join(socket))
                    .arg("kill-server")
                    .output();
            }
        }
    }
    let _servers = Servers(&tmux, root);
    let keepalive = |path: &Path| {
        let caller = Command::new(&tmux)
            .env_clear()
            .env("HOME", root)
            .arg("-S")
            .arg(path)
            .args([
                "-f",
                "/dev/null",
                "new-session",
                "-dP",
                "-F",
                "#{pid}",
                "-s",
                "caller",
                // Separate arguments bypass the account shell, which may reject commands in CI.
                "/bin/sleep",
                "60",
            ])
            .output()
            .unwrap();
        assert!(caller.status.success(), "{caller:?}");
        String::from_utf8(caller.stdout).unwrap()
    };
    keepalive(&root.join("session.sock"));
    let pid = keepalive(&socket);
    let nested = format!("{},{},0", socket.display(), pid.trim());
    let provider = root.join("provider");
    write_executable(
        &provider,
        "#!/bin/sh\n[ \"$1\" = --help ] && exit 0\nexec cat\n",
    );
    let command = || {
        let mut cmd = Command::new(nils_test_support::bin::resolve("agent-session"));
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("AGENT_HOME", root.join("agent-home"))
            .env("AGENT_SESSION_STATE_DIR", root.join("state"))
            .env("AGENT_SESSION_TMUX_BIN", &client)
            .env("REAL_TMUX", &tmux)
            .env("TMUX_TMPDIR", root)
            .env("TMUX", &nested)
            .current_dir(root);
        cache::isolate(&mut cmd);
        cmd
    };
    check(root, &tmux, &command);
}

#[test]
fn nested_start_is_reachable_from_plain_attach_and_nested_commands() {
    with_private_servers(|root, tmux, command| {
        let provider = root.join("provider");
        let run = |args: &[&str]| {
            let mut cmd = command();
            if args[0] == "attach" {
                cmd.env_remove("TMUX");
            }
            let output = cmd.args(args).output().unwrap();
            assert!(
                output.status.success(),
                "command failed: {args:?} {output:?}"
            );
            String::from_utf8(output.stdout).unwrap()
        };

        run(&[
            "start",
            "--id",
            "routing",
            "--agent",
            "codex",
            "--agent-bin",
            provider.to_str().unwrap(),
        ]);
        assert!(run(&["attach", "routing"]).contains("%session-changed"));
        run(&["send", "routing", "--text", "socket-probe"]);
        assert!(run(&["logs", "routing"]).contains("socket-probe"));
        // Stop just the tmux target, independent of host process inventory permissions.
        run(&["delete", "routing", "--leave-processes"]);
        let sessions = Command::new(tmux)
            .arg("-S")
            .arg(root.join("session.sock"))
            .args(["list-sessions", "-F", "#{session_name}"])
            .output()
            .unwrap();
        assert!(sessions.status.success(), "{sessions:?}");
        assert_eq!(sessions.stdout, b"caller\n");
        assert!(!root.join("state/sessions/routing/session.json").exists());
    });
}

#[test]
fn send_refuses_a_same_named_runtime_on_another_server() {
    with_private_servers(|root, tmux, command| {
        let start = |state: &str, on_caller: bool| {
            let state = root.join(state);
            let mut cmd = command();
            if on_caller {
                // Model a record created before the CLI stopped inheriting TMUX.
                cmd.env("START_ON_CALLER", "1");
            }
            let output = cmd
                .env("AGENT_SESSION_STATE_DIR", &state)
                .args([
                    "start",
                    "--id",
                    "routing",
                    "--agent",
                    "codex",
                    "--agent-bin",
                ])
                .arg(root.join("provider"))
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let record = fs::read(state.join("sessions/routing/session.json")).unwrap();
            serde_json::from_slice::<serde_json::Value>(&record).unwrap()
        };
        let old = start("state", true);
        // Exercise a symlinked temporary root like the one used on macOS.
        fs::create_dir(root.join("physical")).unwrap();
        std::os::unix::fs::symlink("physical", root.join("alias")).unwrap();
        let other_state = "alias/other";
        let other = start(other_state, false);
        assert_eq!(old["tmux_session"], other["tmux_session"]);
        assert_ne!(old["runtime"]["launch_id"], other["runtime"]["launch_id"]);

        let pane = || {
            let output = Command::new(tmux)
                .arg("-S")
                .arg(root.join("session.sock"))
                .args([
                    "capture-pane",
                    "-p",
                    "-t",
                    "hs-codex-routing:0.0",
                    ";",
                    "display-message",
                    "-p",
                    "-t",
                    "hs-codex-routing:0.0",
                    "#{cursor_x},#{cursor_y}",
                ])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let refused = |state: &str, input: [&str; 2], code: &str| {
            let before = pane();
            let result = command()
                .env("AGENT_SESSION_STATE_DIR", root.join(state))
                .args(["send", "routing", "--format", "json"])
                .args(input)
                .output()
                .unwrap();
            assert_eq!(pane(), before);
            assert!(!result.status.success(), "{result:?}");
            let response: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(response["error"]["code"], code);
            assert_eq!(response["error"]["details"]["pasted"], false);
        };
        for input in [["--text", "collision-probe"], ["--key", "enter"]] {
            refused("state", input, "send-identity-mismatch");
        }

        // A matching launch is sufficient without a saved teardown snapshot.
        let path = root.join("physical/other/sessions/routing/session.json");
        let mut record = other;
        record
            .as_object_mut()
            .unwrap()
            .remove("delete_tmux_identity");
        write_private(&path, &record.to_string());
        let matching = command()
            .env("AGENT_SESSION_STATE_DIR", root.join(other_state))
            .args(["send", "routing", "--text", "matching-launch"])
            .output()
            .unwrap();
        assert!(matching.status.success(), "{matching:?}");
        assert!(pane().contains("matching-launch"));

        record["runtime"]
            .as_object_mut()
            .unwrap()
            .remove("launch_id");
        write_private(&path, &record.to_string());
        refused(
            other_state,
            ["--key", "enter"],
            "send-identity-unobservable",
        );
        assert!(!root.join("probed-caller").exists());
    });
}
