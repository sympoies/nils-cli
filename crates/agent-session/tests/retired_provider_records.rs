use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use agent_session::cli::Cli;
use clap::Parser;
use nils_test_support::cmd::{CmdOptions, CmdOutput, run_resolved};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

struct Store(tempfile::TempDir);

impl Store {
    fn new() -> Self {
        let store = Self(tempfile::tempdir().unwrap());
        let tmux = store.0.path().join("tmux");
        fs::write(
            &tmux,
            r#"#!/bin/sh
echo "$@" >> tmux.log
echo "can't find session: fixture" >&2
exit 1
"#,
        )
        .unwrap();
        fs::set_permissions(tmux, fs::Permissions::from_mode(0o755)).unwrap();
        for (id, agent) in [("first", "codex"), ("old", "dsh"), ("last", "claude")] {
            let path = store.record(id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let record = json!({
                "schema_version": "agent-session.session.v1", "id": id, "agent": agent,
                "mode":"interactive", "cwd":store.0.path(), "tmux_session":format!("fixture-{id}"),
                "created_at":"2000-01-01T00:00:00Z", "updated_at":"2000-01-01T00:00:00Z",
                "runtime":{"kind":"tmux", "tmux_session": format!("fixture-{id}"),
                    "generation":1, "started_at":"2000-01-01T00:00:00Z","launch_id":format!("launch-{id}")}
            });
            fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
        }
        store
    }

    fn record(&self, id: &str) -> PathBuf {
        self.0
            .path()
            .join("state/sessions")
            .join(id)
            .join("session.json")
    }

    fn run(&self, args: &[&str]) -> CmdOutput {
        let mut argv = vec!["--state-dir", "state"];
        argv.extend_from_slice(args);
        argv.extend(["--format", "json"]);
        run_resolved(
            "agent-session",
            &argv,
            &CmdOptions::new()
                .without_ambient_managed_session_env()
                .with_cwd(self.0.path())
                .with_env(
                    "AGENT_SESSION_TMUX_BIN",
                    self.0.path().join("tmux").to_str().unwrap(),
                ),
        )
    }

    fn refuse_launch(&self) {
        let before = fs::read(self.record("old")).unwrap();
        for args in [
            &["resume", "old"][..],
            &["start", "--agent", "codex", "--id", "old"],
        ] {
            let output = self.run(args);
            assert_eq!(output.code, 1, "{}", output.stdout_text());
            let refusal = output.stdout_json();
            assert_eq!(refusal["ok"], false);
            assert_eq!(refusal["error"]["code"], "unsupported-agent-profile");
            assert_eq!(
                refusal["error"]["message"],
                "this session uses an unsupported agent or runtime. Create a new session with a supported agent"
            );
            assert_eq!(fs::read(self.record("old")).unwrap(), before);
            assert!(!self.0.path().join("tmux.log").exists());
        }
    }
}

#[test]
fn resume_refuses_unsupported_agent_before_launch() {
    Store::new().refuse_launch();
}

#[test]
fn retired_activity_values_are_rejected() {
    for command in [
        vec!["activity", "hook", "--agent", "dsh"],
        vec!["activity", "notify", "--agent", "dsh", "{}"],
    ] {
        assert!(Cli::try_parse_from(std::iter::once("agent-session").chain(command)).is_err());
    }
}

#[test]
fn delete_unknown_runtime_preserves_existing_state() {
    let store = Store::new();
    let path = store.record("first");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["runtime"]["kind"] = json!("external-worker");
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let sidecar = path.with_file_name("retired-sidecar.json");
    fs::write(&sidecar, b"{\"opaque_receipt\":\"retain\"}\n").unwrap();
    let before = [path, sidecar].map(|path| (fs::read(&path).unwrap(), path));
    let output = store.run(&["delete", "first"]);
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    let error = &output.stdout_json()["error"];
    assert_eq!(error["code"], "session-termination-failed");
    assert_eq!(error["details"]["reason"], "runtime-identity-unavailable");
    for (bytes, path) in before {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    assert!(!store.0.path().join("tmux.log").exists());
}
