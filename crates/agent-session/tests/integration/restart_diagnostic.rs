//! A real held launcher and broker, with only the provider replaced.
use super::cli::{write_executable, write_resumable_session_record_with_agent_bin};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const HEALTHY: &str = r#"#!/bin/sh
case "$1" in
--version) echo '9.9.9'; exit 0;;
--help) echo ' --no-daemon'; exit 0;;
--resume)
printf '%s\n' '{"hook_event_name":"SessionStart","source":"resume","session_id":"resume-session-id"}' | "$AGENT_SESSION_BIN" activity hook --agent claude
printf '─────────────────────────────────────────\n❯ \n─────────────────────────────────────────\n  [fake] │ scratch\n  ⏵⏵ bypass permissions on (shift+tab to cycle)\n'
;;
*)
printf '%s\n' '{"hook_event_name":"UserPromptSubmit","session_id":"resume-session-id","turn_id":"fixture-turn"}' | "$AGENT_SESSION_BIN" activity hook --agent codex
"$AGENT_SESSION_BIN" activity notify --agent codex '{"type":"agent-turn-complete","thread-id":"resume-session-id","turn-id":"fixture-turn"}'
printf '› \033[2mAsk Codex to do anything\033[0m\n\n  100%% left\n'
;;
esac
while IFS= read -r line; do case "$line" in *exit*|*quit*) exit 0;; esac; done
"#;

struct Pane<'a>(&'a Path);

impl Drop for Pane<'_> {
    fn drop(&mut self) {
        let _ = Command::new(self.0)
            .args(["kill-session", "-t", "=hs-recover"])
            .output();
    }
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Missing,
    Interpreter,
    Exit(u8),
}

fn check(agent: &str, failure: Failure) {
    let (dir, socket) = nils_test_support::short_socket_path("restart.sock");
    let root = dir.path();
    let tmux = root.join("tmux");
    write_executable(
        &tmux,
        &format!(
            "#!/bin/sh\nexec {} -f /dev/null -S {} \"$@\"\n",
            shell_words::quote(&crate::real_tmux_path().to_string_lossy()),
            shell_words::quote(&socket.to_string_lossy()),
        ),
    );
    let _pane = Pane(&tmux);
    let state = root.join("state");
    let provider = root.join("provider");
    let args = if agent == "claude" {
        vec!["--resume", "resume-session-id"]
    } else {
        vec![
            "resume",
            "resume-session-id",
            "--cd",
            root.to_str().unwrap(),
            "--no-alt-screen",
        ]
    };
    write_resumable_session_record_with_agent_bin(
        &state,
        "recover",
        agent,
        "hs-recover",
        root,
        &args,
        Some(&provider),
    );
    let cli = |args: &[&str]| {
        let output = Command::new(nils_test_support::bin::resolve("agent-session"))
            .current_dir(root)
            .env_clear()
            .env("HOME", root)
            .env("CODEX_HOME", root)
            .env("AGENT_HOME", root.join("home"))
            .env("XDG_STATE_HOME", root.join("xdg"))
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("AGENT_SESSION_TMUX_BIN", &tmux)
            .arg("--state-dir")
            .arg(&state)
            .args(args)
            .args(["--format", "json"])
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let resume = || {
        write_executable(&provider, HEALTHY);
        let result = cli(&["resume", "recover"]);
        assert_eq!(result["ok"], true, "{result}");
        let record: Value =
            serde_json::from_slice(&fs::read(state.join("sessions/recover/session.json")).unwrap())
                .unwrap();
        record["runtime"]["generation"].clone()
    };
    assert_eq!(resume(), 2);
    let (stage, code) = match failure {
        Failure::Missing => {
            fs::remove_file(&provider).unwrap();
            ("runtime", "agent-binary-unavailable")
        }
        Failure::Interpreter => {
            write_executable(
                &provider,
                &format!("#!{}/absent\nexit 42\n", root.display()),
            );
            ("runtime", "startup-exited")
        }
        Failure::Exit(status) => {
            write_executable(
                &provider,
                &format!(
                    "#!/bin/sh\ncase \"$1\" in --version|--help) exit 0;; esac\nprintf 'private-fixture' >&2\nexit {status}\n"
                ),
            );
            ("provider_client", "provider-client-exited")
        }
    };
    let failed = cli(&[
        "restart",
        "recover",
        "--force",
        "--stop-timeout",
        "1",
        "--ready-timeout",
        "5",
    ]);
    assert_eq!(failed["error"]["code"], "restart-not-ready", "{failed}");
    let details = &failed["error"]["details"];
    assert_eq!(details["receipt"]["outcome"], "relaunch-exited");
    assert_eq!(details["cause"], "provider-exited");
    let launch = &details["receipt"]["new"]["session_incarnation"];
    let journal = || {
        cli(&["logs", "--lifecycle", "recover"])["data"]["records"]
            .as_array()
            .unwrap()
            .clone()
    };
    let before = journal();
    assert_eq!(resume(), 4);
    for rows in [before, journal()] {
        let row = |op: &str| {
            rows.iter().find(|row| {
                row["operation"] == op
                    && row["session_generation"] == 3
                    && row["session_incarnation"] == *launch
            })
        };
        let exit = &row("exit-observed").unwrap()["exit"]["code"];
        if let Failure::Exit(status) = failure {
            assert_eq!(exit, status);
        } else {
            assert!(matches!(exit.as_u64(), Some(126 | 127)));
        }
        let cause = row("startup-cause").map(|r| &r["result"]["cause"]);
        assert_eq!(
            cause,
            Some(&json!({"operation":"restart","stage":stage,"code":code})),
            "{agent} {failure:?}"
        );
    }
}

#[test]
fn claude_missing() {
    check("claude", Failure::Missing);
}

#[test]
fn claude_interpreter() {
    check("claude", Failure::Interpreter);
}

#[test]
fn claude_exit_127() {
    check("claude", Failure::Exit(127));
}

#[test]
fn claude_exit_23() {
    check("claude", Failure::Exit(23));
}

#[test]
fn codex_missing() {
    check("codex", Failure::Missing);
}

#[test]
fn codex_interpreter() {
    check("codex", Failure::Interpreter);
}

#[test]
fn codex_exit_127() {
    check("codex", Failure::Exit(127));
}

#[test]
fn codex_exit_23() {
    check("codex", Failure::Exit(23));
}
