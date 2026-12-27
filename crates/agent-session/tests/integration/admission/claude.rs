use super::*;
use pretty_assertions::assert_eq;

fn require(f: &Fixture, value: Value) {
    fs::write(
        f.dir.path().join("state/admission.json"),
        json!({"require_claude_account":value,"max_active_sessions":2}).to_string(),
    )
    .unwrap();
}

fn refused_account(value: &Value) {
    let error = &value["error"];
    assert_eq!(error["code"], "claude-account-required", "{value}");
    let message = error["message"].as_str().unwrap();
    for text in ["Claude account", "--via-console", "--account"] {
        assert!(message.contains(text), "{message}");
    }
    assert_eq!(error["details"]["session_created"], false);
    assert_eq!(error["details"]["safe_to_retry"], false);
}

fn unbound_start(command: &str) {
    let f = Fixture::new(None);
    require(&f, json!(true));
    let marker = f.dir.path().join("provider-called");
    fs::write(
        &f.provider,
        format!(
            "#!/bin/sh\ntouch {}\n",
            shell_words::quote(&marker.to_string_lossy())
        ),
    )
    .unwrap();
    let output = f
        .command()
        .args([
            command, "--agent", "claude", "--id", "unbound", "--prompt", "hello", "--format",
            "json",
        ])
        .output()
        .unwrap();
    refused_account(&envelope(&output));
    assert_eq!(output.status.code(), Some(65));
    assert!(!f.dir.path().join("state/sessions/unbound").exists());
    assert!(!marker.exists());
    assert_eq!(f.starts(), 0);
}

#[test]
fn claude_policy_direct_start() {
    unbound_start("start");
}

#[test]
fn claude_policy_one_shot() {
    unbound_start("run");
}

#[test]
fn claude_policy_serve_reloads_and_preserves_other_providers() {
    let f = Fixture::new(None);
    let (_daemon, url) = f.serve();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let create = |agent: &str, id: &str| {
        client
            .post(&url)
            .bearer_auth("fixture-token")
            .json(&json!({"agent":agent,"id":id,"cwd":f.dir.path()}))
            .send()
            .unwrap()
    };
    require(&f, json!(true));
    let response = create("claude", "blocked");
    let status = response.status();
    refused_account(&response.json().unwrap());
    assert_eq!(status, 422);
    assert!(!f.dir.path().join("state/sessions/blocked").exists());
    assert_eq!(f.starts(), 0);
    assert!(create("codex", "other").status().is_success());
    require(&f, json!(false));
    assert!(create("claude", "unrestricted").status().is_success());
    assert_eq!(f.starts(), 2);
}

#[test]
fn claude_policy_invalid_boolean_is_a_config_error() {
    let f = Fixture::new(None);
    for value in [json!("false"), json!(1), Value::Null] {
        require(&f, value);
        let output = f.start_for("invalid", "claude").output().unwrap();
        assert_eq!(
            envelope(&output)["error"]["code"],
            "session-admission-config-invalid"
        );
        assert_eq!(output.status.code(), Some(65));
    }
    assert_eq!(f.starts(), 0);
}

#[test]
fn claude_policy_stopped_resume_preserves_record() {
    stopped_resume(false);
}

#[test]
fn claude_policy_http_resume_preserves_record() {
    stopped_resume(true);
}

fn stopped_resume(http: bool) {
    let f = Fixture::new(None);
    write_resumable_session_record_with_agent_bin(
        &f.dir.path().join("state"),
        "stopped",
        "claude",
        "hs-claude-stopped",
        f.dir.path(),
        &["--resume", "resume-session-id"],
        Some(&f.provider),
    );
    let record = f.dir.path().join("state/sessions/stopped/session.json");
    let before = fs::read(&record).unwrap();
    require(&f, json!(true));
    if http {
        let (_daemon, url) = f.serve();
        let response = reqwest::blocking::Client::new()
            .post(format!("{url}/stopped/resume"))
            .bearer_auth("fixture-token")
            .json(&json!({}))
            .send()
            .unwrap();
        assert_eq!(response.status(), 422);
        refused_account(&response.json().unwrap());
    } else {
        let output = f
            .command()
            .args(["resume", "stopped", "--format", "json"])
            .output()
            .unwrap();
        refused_account(&envelope(&output));
        assert_eq!(output.status.code(), Some(65));
    }
    assert_eq!(fs::read(record).unwrap(), before);
    assert_eq!(f.starts(), 0);
}

#[test]
fn claude_policy_live_resume_is_a_noop_and_restart_refuses_before_stop() {
    let f = Fixture::new(None);
    let output = f.start_for("live", "claude").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    require(&f, json!(true));
    let resumed = f
        .command()
        .args(["resume", "live", "--format", "json"])
        .output()
        .unwrap();
    assert!(resumed.status.success(), "{resumed:?}");
    let record = f.dir.path().join("state/sessions/live/session.json");
    let before = fs::read(&record).unwrap();
    let calls = tmux_calls(&f.log).len();
    let output = f
        .command()
        .args(["restart", "live", "--format", "json"])
        .output()
        .unwrap();
    refused_account(&envelope(&output));
    assert_eq!(fs::read(record).unwrap(), before);
    assert_eq!(f.starts(), 1);
    assert!(!tmux_calls(&f.log)[calls..].iter().any(|args| matches!(
        args[0].as_str(),
        "kill-session" | "send-keys" | "paste-buffer"
    )));
}
