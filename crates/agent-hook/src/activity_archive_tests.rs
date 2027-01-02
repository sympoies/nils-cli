//! Run the CLI entry point in the library test build. The installed binary and
//! Cargo's integration-test binary both use the prompt's 250 ms archive budget.
#[path = "../tests/support/mod.rs"]
mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use nils_test_support::cmd::run_in_dir;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use support::{ACTIVITY_POLICY, Fixture};

enum Failure {
    Archive,
    Activity,
    None,
}

fn archive_dispatch(raw: &Value, failure: Failure) -> Value {
    // Re-enter this test in a child so stdin, output and managed identity are
    // private to this dispatch, even when libtest runs the cases in parallel.
    if std::env::var_os("CAPTURE_STDIN").is_some_and(|path| {
        std::path::Path::new(&path) == std::env::current_dir().unwrap().join("archive.json")
    }) {
        std::process::exit(crate::run_with_args([
            "agent-hook",
            "dispatch",
            "--product",
            "claude",
            "--format",
            "json",
        ]));
    }
    let event = raw["hook_event_name"].as_str().unwrap();
    let fixture = Fixture::new(&ACTIVITY_POLICY.replace("UserPromptSubmit", event));
    let path = fixture.root.join("archive.json");
    let fake = fixture.root.join("agent-session-fake");
    let fail_activity = matches!(failure, Failure::Activity);
    let fail_archive = matches!(failure, Failure::Archive);
    fs::write(
        &fake,
        format!(
            r#"#!/bin/sh
set -eu
case "$*" in
  "activity hook --agent claude --event ConversationArchive")
    cat > "$CAPTURE_STDIN"
    exit {} ;;
  "activity event --format json --stdin managed-session")
    cat > event.json
    exit {} ;;
esac
cat >/dev/null
"#,
            u8::from(fail_archive),
            u8::from(fail_activity)
        ),
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let result = run_in_dir(
        &fixture.root,
        &std::env::current_exe().unwrap(),
        &[
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ],
        &[
            ("XDG_CONFIG_HOME", fixture.config_home.to_str().unwrap()),
            ("AGENT_SESSION_BIN", fake.to_str().unwrap()),
            ("AGENT_SESSION_ID", "managed-session"),
            ("AGENT_SESSION_RUNTIME_ID", "managed-runtime"),
            (
                "AGENT_SESSION_STATE_DIR",
                fixture.session_state.to_str().unwrap(),
            ),
            ("CAPTURE_STDIN", path.to_str().unwrap()),
        ],
        Some(raw.to_string().as_bytes()),
    );
    assert_eq!(result.code, 0);
    let prompt = raw["prompt"].as_str().unwrap();
    assert!(!result.stdout_text().contains(prompt));
    assert!(!result.stderr_text().contains(prompt));
    assert_eq!(
        result.stdout_text().contains("session-activity-failed"),
        fail_activity
    );
    let activity = fs::read_to_string(fixture.root.join("event.json")).expect("activity call");
    assert!(!activity.contains(prompt));
    let activity: Value = serde_json::from_str(&activity).unwrap();
    let kind = if event == "Interrupt" {
        "stop_observed"
    } else {
        "turn_started"
    };
    assert!(activity["kind"] == kind);
    assert!(path.exists(), "archive skipped on {event}");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn archive_projection_is_separate_from_activity_and_contains_only_turn_fields() {
    let raw = json!({"hook_event_name":"UserPromptSubmit","session_id":"thread","prompt_id":"turn",
        "prompt":"synthetic text","tool_input":{"command":"excluded"},"transcript_path":"excluded","thinking":"excluded"});
    let payload = archive_dispatch(&raw, Failure::Archive);
    assert!(
        payload
            == json!({"hook_event_name":"UserPromptSubmit","session_id":"thread","prompt_id":"turn","prompt":"synthetic text"}),
        "unexpected private projection"
    );
}

#[test]
fn archive_still_runs_when_activity_recording_fails() {
    let raw = json!({"hook_event_name":"UserPromptSubmit","session_id":"thread","prompt_id":"turn","prompt":"fixture"});
    let payload = archive_dispatch(&raw, Failure::Activity);
    assert!(
        payload == raw,
        "unexpected private projection after activity failure"
    );
}

#[test]
fn archive_claude_interrupt_reaches_private_capture_without_inventing_an_answer() {
    let raw = json!({"hook_event_name":"Interrupt","session_id":"thread","prompt_id":"turn","prompt":"fixture"});
    let payload = archive_dispatch(&raw, Failure::None);
    assert!(
        payload == json!({"hook_event_name":"Interrupt","session_id":"thread","prompt_id":"turn"}),
        "unexpected private interrupt projection"
    );
}
