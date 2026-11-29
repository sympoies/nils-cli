//! Idle retirement of a managed Claude session that already completed turns,
//! driven through the real provider hook ingress rather than hand-written
//! activity state.
use super::{
    Fixture, ID, assert_refused, claude_fixture, delete_reaping_pane, incarnation, unread,
    write_activity,
};
use crate::coordination::capability;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};

const PROVIDER_SESSION: &str = "resume-session-id";

fn hook(fixture: &Fixture, payload: Value) {
    let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
    nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
    let mut child = command
        .args(["activity", "hook", "--agent", "claude"])
        .current_dir(fixture._tmp.path())
        .env("AGENT_SESSION_STATE_DIR", &fixture.state)
        .env("AGENT_SESSION_ID", ID)
        .env("AGENT_SESSION_RUNTIME_ID", incarnation(fixture))
        .env(
            "AGENT_SESSION_CAPABILITY_FILE",
            capability(&fixture.state, ID),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{payload}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn event(name: &str, prompt: &str, extra: Value) -> Value {
    let mut payload = json!({
        "hook_event_name": name,
        "session_id": PROVIDER_SESSION,
        "prompt_id": prompt,
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    payload
}

fn stop(prompt: &str) -> Value {
    event(
        "Stop",
        prompt,
        json!({"stop_hook_active": false, "background_tasks": []}),
    )
}

/// What the status view needs to treat the Stop as completed: a native idle
/// observation taken after it, bound to the accepted activity revision.
fn observe_native_idle_after_stop(fixture: &Fixture) {
    let activity: Value =
        serde_json::from_slice(&fs::read(fixture.session.join("activity.json")).unwrap()).unwrap();
    fs::write(
        fixture.session.join("activity.shadow.json"),
        json!({
            "schema_version": "agent-session.activity-shadow.v1",
            "runtime_id": incarnation(fixture),
            "runtime_generation": 1,
            "activity_revision": activity["state"]["revision"],
            "observation": {
                "observer_version": "claude-agents.v1",
                "rule_id": "claude_agents_idle",
                "observed_at": jiff::Timestamp::now().to_string(),
                "projection": "waiting",
                "disagrees": false,
            },
        })
        .to_string(),
    )
    .unwrap();
}

fn settled_fixture() -> Fixture {
    let fixture = claude_fixture();
    let runtime = incarnation(&fixture).to_owned();
    unread::seed_mailbox(&fixture, &runtime);
    write_activity(&fixture, "waiting", json!([]));
    fixture
}

/// One provider turn, optionally running a tool the way a mailbox wake does.
fn turn(fixture: &Fixture, prompt: &str, tool: Option<&str>) {
    hook(fixture, event("UserPromptSubmit", prompt, json!({})));
    if let Some(call) = tool {
        let tool_event = json!({"tool_name": "Bash", "tool_use_id": call,
                                "tool_input": {"command": "agent-session message read"}});
        hook(fixture, event("PreToolUse", prompt, tool_event.clone()));
        hook(fixture, event("PostToolUse", prompt, tool_event));
    }
    hook(fixture, stop(prompt));
}

fn guard(fixture: &Fixture) -> [String; 3] {
    [
        "--if-idle".into(),
        "--expected-incarnation".into(),
        incarnation(fixture).into(),
    ]
}

#[test]
fn idle_delete_retires_claude_after_completed_turns_and_a_processed_wake() {
    for (label, turns) in [
        ("one turn", vec![("p1", None)]),
        ("a wake that read mail", vec![("p1", Some("t1"))]),
        (
            "turn, wake, turn",
            vec![("p1", None), ("p2", Some("t1")), ("p3", None)],
        ),
    ] {
        let mut fixture = settled_fixture();
        for (prompt, tool) in turns {
            turn(&fixture, prompt, tool);
        }
        observe_native_idle_after_stop(&fixture);
        let guard = guard(&fixture);
        let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
        let output = delete_reaping_pane(&mut fixture, &guard);
        assert_eq!(
            output.code,
            0,
            "{label}: {} {}",
            output.stdout_text(),
            output.stderr_text()
        );
        assert_eq!(output.stdout_json()["data"]["deleted"], true, "{label}");
        assert!(!fixture.session.exists(), "{label}");
    }
}

#[test]
fn idle_delete_names_a_stop_whose_idle_proof_is_missing() {
    let mut fixture = settled_fixture();
    turn(&fixture, "p1", Some("t1"));
    let guard = guard(&fixture);
    let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
    let error = assert_refused(&mut fixture, &guard, "session-state-mismatch");
    assert_eq!(error["details"]["state"], "completion-evidence-pending");
    assert_eq!(
        error["message"],
        "session is not idle: its last turn has no native idle proof yet"
    );
}

#[test]
fn idle_delete_refuses_unread_mail_after_a_processed_wake() {
    let mut fixture = settled_fixture();
    turn(&fixture, "p1", Some("t1"));
    observe_native_idle_after_stop(&fixture);
    let sent = unread::deliver(&fixture);
    assert_eq!(sent.code, 0, "{}", sent.stdout_text());
    let mut guard = guard(&fixture).to_vec();
    guard.push("--if-unread-empty".into());
    let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
    let error = assert_refused(&mut fixture, &guard, "session-mailbox-not-empty");
    assert_eq!(error["details"]["predicate"], "unread-empty");
    assert_eq!(error["details"]["unread_message_count"], 1);
}
