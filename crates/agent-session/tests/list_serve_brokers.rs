//! Session views must report the same account state from an environment without the
//! broker variables as from serve's own environment (sympoies/nils-cli#5120).
//!
//! A systemd user service runs `agent-session list` without the broker
//! variables a login shell inherits. serve records the effective broker argv
//! in the owner-private state dir, so `list` adopts that record instead of
//! reporting every bound session as `unsupported`. Reading the projection must
//! never execute the broker command.
use std::path::{Path, PathBuf};
use std::{fs, os::unix::fs::PermissionsExt};

use nils_test_support::cmd::{CmdOptions, CmdOutput, run_resolved};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const CODEX_BROKER_ENV: &str = "AGENT_SESSION_CODEX_ACCOUNT_BROKER";
const CLAUDE_BROKER_ENV: &str = "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER";

struct Fixture {
    temp: tempfile::TempDir,
    state: PathBuf,
    tmux: PathBuf,
    calls: PathBuf,
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let tmux = temp.path().join("tmux");
        let calls = temp.path().join("broker.calls");
        fs::create_dir_all(&state).unwrap();
        executable(
            &tmux,
            r#"#!/bin/sh
[ "$1" = prewarm ] && exit 0
exit 0
"#,
        );
        fs::write(&calls, "").unwrap();
        Self {
            temp,
            state,
            tmux,
            calls,
        }
    }

    fn session(&self, id: &str, agent: &str, binding: Value) {
        let dir = self.state.join("sessions").join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let mut record = json!({
            "schema_version": "agent-session.session.v1", "id": id, "agent": agent,
            "mode": "interactive", "cwd": self.temp.path(), "tmux_session": id,
            "created_at": "2030-01-01T00:00:00Z", "updated_at": "2030-01-01T00:00:00Z"
        });
        if agent == "codex" {
            // `view_for_record` reports a Codex binding only for a runtime the
            // Codex app-server protocol actually supports.
            record["runtime"] = json!({
                "kind": "codex_app_server", "tmux_session": id, "generation": 1,
                "started_at": "2030-01-01T00:00:00Z", "launch_id": format!("{id}-runtime"),
                "codex_app_server_protocol": "v2",
                "codex_app_server_socket": self.temp.path().join("control.sock"),
                "codex_app_server_proxy": self.temp.path().join("proxy.sock"),
                "codex_app_server_thread_handoff": self.temp.path().join("thread"),
                "codex_app_server_thread_attached": self.temp.path().join("attached")
            });
        }
        record
            .as_object_mut()
            .unwrap()
            .extend(binding.as_object().unwrap().clone());
        fs::write(
            dir.join("session.json"),
            serde_json::to_vec_pretty(&record).unwrap(),
        )
        .unwrap();
    }

    fn bound_sessions(&self) {
        self.session(
            "codex-bound",
            "codex",
            json!({"codex_account_binding": {
                "schema_version": "agent-session.codex-account-binding.v1",
                "selected_account": "alpha", "revision": 7, "state": "bound",
                "applied_runtime_id": "codex-bound-runtime",
                "updated_at": "2030-01-01T00:00:00Z"
            }}),
        );
        self.session(
            "claude-bound",
            "claude",
            json!({"claude_account_binding": {
                "schema_version": "agent-session.claude-account-binding.v1",
                "selected_account": "beta", "revision": 3, "state": "bound",
                "updated_at": "2030-01-01T00:00:00Z"
            }}),
        );
    }

    /// A broker that records every invocation, so tests can prove the CLI only
    /// read durable state and never ran the recorded command.
    fn recording_brokers(&self) {
        for name in ["codex-broker", "claude-broker"] {
            executable(
                &self.temp.path().join(name),
                &format!(
                    r#"#!/bin/sh
printf '%s\n' '{name}' >> "{calls}"
exit 2
"#,
                    name = name,
                    calls = self.calls.display()
                ),
            );
        }
    }

    fn record_serve_brokers(&self) {
        let record = self.state.join("serve/account-brokers.json");
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        fs::write(
            &record,
            serde_json::to_vec(&json!({
                "schema_version": "agent-session.serve-account-brokers.v1",
                "brokers": {
                    CODEX_BROKER_ENV: [self.temp.path().join("codex-broker")],
                    CLAUDE_BROKER_ENV: [self.temp.path().join("claude-broker")]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// The broker variables are absent, exactly as in a systemd user service.
    fn run(&self, command: &[&str]) -> CmdOutput {
        let options = CmdOptions::new()
            .with_cwd(self.temp.path())
            .without_ambient_managed_session_env()
            .with_env("HOME", &self.temp.path().to_string_lossy())
            .with_env_remove("CLAUDE_CONFIG_DIR")
            .with_env_remove("CODEX_HOME")
            .with_env(
                "AGENT_HOME",
                &self.temp.path().join("agent-home").to_string_lossy(),
            )
            .with_env("AGENT_SESSION_TMUX_BIN", &self.tmux.to_string_lossy());
        let mut args = vec!["--state-dir", self.state.to_str().unwrap()];
        args.extend_from_slice(command);
        args.extend(["--format", "json"]);
        let output = run_resolved("agent-session", &args, &options);
        assert_eq!(
            output.code,
            0,
            "{} {}",
            output.stdout_text(),
            output.stderr_text()
        );
        output
    }

    fn broker_calls(&self) -> Vec<String> {
        fs::read_to_string(&self.calls)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

fn view<'a>(body: &'a Value, id: &str) -> &'a Value {
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("no session {id} in {body}"))
}

#[test]
fn list_adopts_the_serve_recorded_brokers_without_running_them() {
    let fixture = Fixture::new();
    fixture.bound_sessions();
    fixture.recording_brokers();
    fixture.record_serve_brokers();

    let body = fixture.run(&["list"]).stdout_json();
    for (id, key, expected) in [
        ("codex-bound", "codex_account", "alpha"),
        ("claude-bound", "claude_account", "beta"),
    ] {
        let projected = view(&body, id)[key].clone();
        assert_eq!(
            projected["state"], "bound",
            "{id} reports {projected} with the brokers serve recorded and no broker variable"
        );
        assert_eq!(projected["supported"], true, "{projected}");
        assert_eq!(projected["selected_account"], expected, "{projected}");
    }
    assert_eq!(fixture.broker_calls(), Vec::<String>::new());
}

#[test]
fn list_reports_unsupported_when_serve_recorded_no_broker() {
    let fixture = Fixture::new();
    fixture.bound_sessions();
    fixture.recording_brokers();

    let body = fixture.run(&["list"]).stdout_json();
    for (id, key) in [
        ("codex-bound", "codex_account"),
        ("claude-bound", "claude_account"),
    ] {
        let account = view(&body, id)[key].clone();
        assert_eq!(
            account["state"], "unsupported",
            "{id} must stay unsupported with no broker recorded and no variable"
        );
        assert_eq!(account["supported"], false, "{account}");
    }
    assert_eq!(fixture.broker_calls(), Vec::<String>::new());
}

#[test]
fn command_and_refresh_read_bound_accounts_without_running_the_brokers() {
    let fixture = Fixture::new();
    fixture.bound_sessions();
    fixture.recording_brokers();
    fixture.record_serve_brokers();

    for (id, key, account) in [
        ("codex-bound", "codex_account", "alpha"),
        ("claude-bound", "claude_account", "beta"),
    ] {
        let shown = fixture.run(&["command", id]).stdout_json();
        let refreshed = fixture.run(&["refresh", id]).stdout_json();
        for session in [&shown["data"], &refreshed["data"]["session"]] {
            assert_eq!(session[key]["state"], "bound", "{id}");
            assert_eq!(session[key]["supported"], true);
            assert_eq!(session[key]["selected_account"], account);
        }
    }
    assert_eq!(fixture.broker_calls(), Vec::<String>::new());
}

#[test]
fn command_reports_unsupported_without_recorded_brokers() {
    let fixture = Fixture::new();
    fixture.bound_sessions();
    for (id, key) in [
        ("codex-bound", "codex_account"),
        ("claude-bound", "claude_account"),
    ] {
        let shown = fixture.run(&["command", id]).stdout_json();
        assert_eq!(shown["data"][key]["state"], "unsupported");
        assert_eq!(shown["data"][key]["supported"], false);
    }
}

#[test]
fn local_board_reads_the_recorded_codex_binding_without_running_the_broker() {
    let fixture = Fixture::new();
    fixture.bound_sessions();
    fixture.recording_brokers();
    fixture.record_serve_brokers();

    let board = fixture.run(&["board"]).stdout_json();
    let codex = board["data"]["board"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session_id"] == "codex-bound")
        .unwrap();
    assert_eq!(codex["codex_account"]["state"], "bound");
    assert_eq!(fixture.broker_calls(), Vec::<String>::new());
}
