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

    fn snapshot(&self) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut dirs = vec![self.0.path().join("state")];
        let mut files = std::collections::BTreeMap::new();
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    files.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
        files
    }

    fn refuse_launch(&self) {
        let before = self.snapshot();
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
            assert_eq!(self.snapshot(), before);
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

#[test]
fn start_rejects_the_retired_agent_value() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store(tmp);
    let output = store.run(&["start", "--agent", "dsh"]);
    assert_eq!(output.code, 64);
    assert_eq!(output.stdout_json()["error"]["code"], "parse-error");
    assert!(!store.0.path().join("state/sessions").exists());
    use clap::CommandFactory;
    assert!(!Cli::command().render_help().to_string().contains("dsh"));
    let completion = run_resolved(
        "agent-session",
        &["completion", "zsh"],
        &CmdOptions::new().without_ambient_managed_session_env(),
    );
    assert_eq!(completion.code, 0);
    assert!(!completion.stdout_text().contains("dsh"));
}

fn resume_data(provider: &str) -> Value {
    json!({"provider":provider,"session_id":"12345678-1234-4123-8123-123456789abc",
        "captured_at":"2000-01-01T00:00:00Z","capture_method":"fixture","resume_args":["--resume","conversation"]})
}

#[test]
fn unsupported_resume_or_runtime_alone_prevents_launch() {
    for agent in ["hermes", "codex"] {
        for field in ["provider", "capture_method", "history_root", "runtime"] {
            let store = Store::new();
            let path = store.record("old");
            let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            record["agent"] = json!(agent);
            record["provider_resume"] = resume_data("codex");
            match field {
                "provider" => record["provider_resume"]["provider"] = json!("dsh"),
                "capture_method" => {
                    record["provider_resume"]["capture_method"] = json!("dsh-history-exact-id")
                }
                "history_root" => {
                    record["provider_resume"]["dsh_history_root"] = json!(store.0.path())
                }
                _ => record["runtime"]["kind"] = json!("dsh_external"),
            }
            record["runtime"]["agent_profile"] = json!("fixture");
            fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
            store.refuse_launch();
            if agent == "codex" {
                let before = store.snapshot();
                let result = store.run(&[
                    "start",
                    "--agent",
                    "codex",
                    "--resume",
                    record["provider_resume"]["session_id"].as_str().unwrap(),
                ]);
                assert_eq!(
                    result.stdout_json()["error"]["code"],
                    "unsupported-agent-profile",
                    "{field}"
                );
                assert_eq!(store.snapshot(), before);
                assert!(!store.0.path().join("tmux.log").exists());
            }
        }
    }
}

#[test]
fn matching_resume_sidecar_restores_unknown_runtime_before_delete() {
    let store = Store::new();
    let path = store.record("old");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["agent"] = json!("codex");
    record["provider_resume"] = resume_data("codex");
    let mut runtime = record["runtime"].take();
    runtime["kind"] = json!("dsh_external");
    let sidecar = json!({"schema_version":"agent-session.resume.v1",
        "runtime":runtime, "provider_resume":record["provider_resume"]});
    let sidecar_path = path.with_file_name("resume.json");
    let bytes = serde_json::to_vec(&sidecar).unwrap();
    fs::write(&sidecar_path, &bytes).unwrap();
    let original = serde_json::to_vec(&record).unwrap();
    fs::write(&path, &original).unwrap();
    store.refuse_launch();
    let result = store.run(&["delete", "old"]);
    assert_eq!(
        result.stdout_json()["error"]["details"]["reason"],
        "runtime-identity-unavailable"
    );
    assert_eq!(fs::read(path).unwrap(), original);
    assert_eq!(fs::read(sidecar_path).unwrap(), bytes);
    assert!(!store.0.path().join("tmux.log").exists());
}

#[test]
fn mixed_store_lists_activity_and_deletes_only_the_stopped_record() {
    let store = Store::new();
    let path = store.record("old");
    let conversation = store.0.path().join("conversation.jsonl");
    fs::write(&conversation, b"retained conversation\n").unwrap();
    let before = [store.record("first"), store.record("last"), conversation]
        .map(|path| (fs::read(&path).unwrap(), path));
    let entry = old_entry();
    let journal = format!("{entry}\n");
    fs::write(path.with_file_name("activity.journal.jsonl"), &journal).unwrap();
    let mut state: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/activity/turn-states.json")).unwrap();
    state[2]["source"]["provider"] = json!("dsh");
    let activity = json!({"schema_version":"agent-session.activity.v1","runtime_id":"launch-old",
        "runtime_generation":1,"state":state[2],"pending_completion":entry});
    fs::write(
        path.with_file_name("activity.json"),
        serde_json::to_vec(&activity).unwrap(),
    )
    .unwrap();
    let registry = store.0.path().join("state/coordination/registry.json");
    fs::create_dir(registry.parent().unwrap()).unwrap();
    fs::set_permissions(
        registry.parent().unwrap(),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    // Registry key for the old recipient and its incarnation.
    let key = "recipient-215cb9fafb524f134a87888f35835c02d15b968748ad1a31f66cb87ea19c6d41";
    let receipt = json!({"schema_version":"agent-session.notification-generation.v1","state":"undeliverable",
        "target_session_id":"old","target_incarnation":"launch-old","generation":1,"last_reason":"hook-delivered"});
    fs::write(&registry,serde_json::to_vec(&json!({
        "schema_version":"agent-session.coordination-registry.v1","notifications":{(key):receipt}
    })).unwrap()).unwrap();
    fs::set_permissions(&registry, fs::Permissions::from_mode(0o600)).unwrap();
    let activity = store.run(&["activity", "status", "old"]);
    assert_eq!(
        activity.stdout_json()["data"]["turn_state"]["source"]["provider"],
        "dsh"
    );
    let output = store.run(&["list"]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    let listed = output.stdout_json();
    let rows = listed["data"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (id, agent) in [("first", "codex"), ("old", "dsh"), ("last", "claude")] {
        let row = rows.iter().find(|row| row["id"] == id).unwrap();
        assert_eq!(row["agent"], agent);
        assert_eq!(row["cwd"], json!(store.0.path()));
        assert_eq!(row["tmux_session"], format!("fixture-{id}"));
    }
    assert_eq!(
        fs::read_to_string(path.with_file_name("activity.journal.jsonl")).unwrap(),
        journal
    );
    // An absent pane alone is insufficient. Only a proof for this launch
    // permits deletion, exactly as for a supported session.
    let unproven = store.run(&["delete", "old"]);
    assert_eq!(
        unproven.stdout_json()["error"]["details"]["reason"],
        "runtime-identity-unavailable"
    );
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["runtime"]["generation"] = json!(2);
    record["runtime"]["launch_id"] = json!("never-launched");
    record["tmux_runtime_never_launched"] = record["runtime"]["launch_id"].clone();
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let result = store.run(&["delete", "old"]);
    assert_eq!(result.code, 0, "{}", result.stdout_text());
    assert!(!path.parent().unwrap().exists());
    for (bytes, path) in before {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

fn old_entry() -> Value {
    json!({"received_at":"2000-01-01T00:00:00Z", "applied":true,
        "event":{"schema_version":"agent-session.turn-event.v1","event_id":"prior",
        "runtime_id":"launch-old","provider":"dsh","kind":"turn_completed","confidence":"authoritative"}})
}

#[test]
fn appending_activity_retains_an_old_journal_entry() {
    let store = Store::new();
    let journal = format!("{}\n", old_entry());
    let state: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/activity/turn-states.json")).unwrap();
    let current = store.record("first");
    let current_journal = current.with_file_name("activity.journal.jsonl");
    fs::write(&current_journal, &journal).unwrap();
    fs::write(
        current.with_file_name("activity.json"),
        serde_json::to_vec(&json!({
            "schema_version":"agent-session.activity.v1","runtime_id":"launch-first",
            "runtime_generation":1,"state":state[0]
        }))
        .unwrap(),
    )
    .unwrap();
    let event = json!({"schema_version":"agent-session.turn-event.v1","event_id":"current",
        "runtime_id":"launch-first","provider":"codex","kind":"turn_started","confidence":"observed"});
    let output = run_resolved(
        "agent-session",
        &[
            "--state-dir",
            "state",
            "activity",
            "event",
            "first",
            "--stdin",
            "--format",
            "json",
        ],
        &CmdOptions::new()
            .without_ambient_managed_session_env()
            .with_cwd(store.0.path())
            .with_stdin_str(&event.to_string()),
    );
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    let retained: Vec<Value> = fs::read_to_string(&current_journal)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(retained.len(), 2);
    assert_eq!(retained[0]["event"]["provider"], "dsh");
    assert_eq!(retained[1]["event"]["provider"], "codex");
}
