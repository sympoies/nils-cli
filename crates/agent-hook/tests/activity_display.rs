mod support;

use pretty_assertions::{assert_eq, assert_ne};
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt};
use support::Fixture;

const POLICY: &str = r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"
[[rules]]
id = "session.activity"
products = ["claude"]
events = ["PostToolUse"]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "agent-session.activity.v1", reason_code = "activity-recorded" }
"#;

const HELPER: &str = r#"#!/usr/bin/env python3
import json, os, socket, sys, time
def capture(item):
    with open("calls", "a") as log:
        print(json.dumps(item), file=log)
payload = json.load(sys.stdin)
capture([sys.argv[2], payload, sys.argv])
if sys.argv[2] == "hook":
    sys.exit(0)
mode = os.environ["FIXTURE_MODE"]
if mode == "reject":
    sys.exit(1)
if os.getenv("AGENT_HOOK_CLAUDE_DISPLAY") == "1":
    channel = socket.socket(fileno=2)
    channel.settimeout(0.25)
    if mode == "malformed":
        channel.send(b"unexpected")
        sys.exit(0)
    channel.send(b"claude-event-admitted\n")
    capture(["display", json.loads(channel.recv(512))])
    if mode == "stall":
        time.sleep(30)
    if mode == "lost":
        sys.exit(1)
"#;

fn dispatch(mode: &str) -> (String, Vec<Value>) {
    let fixture = Fixture::new(POLICY);
    let helper = fixture.root.join("agent-session");
    fs::write(&helper, HELPER).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let result = fixture.run_with_env(
        &["dispatch", "--product", "claude", "--format", "json"],
        Some(r#"{"hook_event_name":"PostToolUse","session_id":"private-conversation","tool_name":"Bash","tool_input":{"command":"private-command"},"model":"fixture-model","effort":"high","prompt":"private-prompt","transcript_path":"private-path"}"#),
        &[
            ("AGENT_SESSION_ID", "fixture"),
            ("AGENT_SESSION_RUNTIME_ID", "fixture-runtime"),
            ("AGENT_SESSION_BIN", helper.to_str().unwrap()),
            ("FIXTURE_MODE", mode),
        ],
    );
    let calls = fs::read_to_string(fixture.root.join("calls")).unwrap();
    for data in [&calls, &result.stdout_text(), &result.stderr_text()] {
        for secret in [
            "private-conversation",
            "private-command",
            "private-prompt",
            "private-path",
        ] {
            assert!(!data.contains(secret));
        }
    }
    (
        result.stdout_json()["data"]["reasons"][0]["code"]
            .as_str()
            .unwrap()
            .to_owned(),
        calls
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect(),
    )
}

#[test]
fn admitted_event_stays_successful_when_display_stalls_or_exits_unsuccessfully() {
    for mode in ["stall", "lost"] {
        let (reason, calls) = dispatch(mode);
        assert_eq!(reason, "activity-recorded");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][0], "event");
        assert_eq!(calls[1][0], "display");
        assert_eq!(
            calls[1][1]["session_id"],
            calls[0][1]["provider_session_id"]
        );
        assert_eq!(calls[1][1]["model"], "fixture-model");
        assert_eq!(calls[1][1]["reasoning_effort"], "high");
    }
}

#[test]
fn malformed_offer_leaves_display_unsent_and_rejection_suppresses_it() {
    let (reason, calls) = dispatch("malformed");
    assert_eq!(reason, "activity-recorded");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1][0], "hook");
    assert_eq!(calls[1][1]["model"], "fixture-model");

    let (reason, calls) = dispatch("reject");
    assert_ne!(reason, "activity-recorded");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][0], "event");
}
