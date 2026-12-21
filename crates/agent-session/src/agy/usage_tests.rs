//! Capture and snapshot tests for the bridge-side agy usage facts (#4928).

use std::fs;

use nils_test_support::tempdir::ScopedTempDir;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};

use super::turn_tests::{PROVIDER, harness_with};
use super::usage::{Capture, read_snapshot};
use crate::{CliContext, session_dir};

/// The fixture conversation UUID shared with the ACP bridge fixtures.
const CONVERSATION: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";

/// Captured live from `agy acp --stdio` (agy 1.6.1; the issue cites 1.6.0 as
/// the first version emitting `usage_update` after `session/new`). Only the
/// conversation UUID is sanitized to this repository's fixture id; the
/// `used`/`size` payload is verbatim.
const CAPTURED_FRAME: &str =
    include_str!("../../tests/fixtures/context-usage/agy-usage-update.json");

fn context_with(directory: &ScopedTempDir) -> CliContext {
    CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    }
}

fn usage_frame(session_id: &str, used: u64, size: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "usage_update", "size": size, "used": used}
        }
    })
}

#[test]
fn the_captured_usage_update_frame_becomes_a_bound_snapshot() {
    let directory = ScopedTempDir::new();
    let context = context_with(&directory);
    let capture = Capture::new(&context, "fixture");
    capture.arm(CONVERSATION);
    let message: Value = serde_json::from_str(CAPTURED_FRAME).unwrap();
    capture.observe(&message);
    let snapshot = read_snapshot(&context, "fixture").expect("captured frame");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size,),
        (CONVERSATION, 0, 1048576)
    );
    assert!(
        snapshot.observed_at.parse::<jiff::Timestamp>().is_ok(),
        "the bridge stamps receipt time: {}",
        snapshot.observed_at
    );
}

#[test]
fn unarmed_foreign_and_unbounded_frames_are_not_captured() {
    let directory = ScopedTempDir::new();
    let context = context_with(&directory);
    // Unarmed: the conversation is unknown, so no frame is this session's.
    let capture = Capture::new(&context, "unarmed");
    capture.observe(&usage_frame(CONVERSATION, 5, 100));
    assert_eq!(read_snapshot(&context, "unarmed"), None);
    // A frame for another conversation is not this session's usage.
    let capture = Capture::new(&context, "foreign");
    capture.arm("11111111-2222-3333-4444-555555555555");
    capture.observe(&usage_frame(CONVERSATION, 5, 100));
    assert_eq!(read_snapshot(&context, "foreign"), None);
    // Unbounded provider facts stay the explicit unknown, never a sentinel.
    for (name, frame) in [
        ("zero-window", usage_frame(CONVERSATION, 5, 0)),
        ("overflow-used", usage_frame(CONVERSATION, u64::MAX, 100)),
        (
            "missing-facts",
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": CONVERSATION,
                "update": {"sessionUpdate": "usage_update"}
            }}),
        ),
        (
            "other-update",
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": CONVERSATION,
                "update": {"sessionUpdate": "agent_message_chunk"}
            }}),
        ),
    ] {
        let capture = Capture::new(&context, name);
        capture.arm(CONVERSATION);
        capture.observe(&frame);
        assert_eq!(read_snapshot(&context, name), None, "{name}");
    }
}

#[test]
fn the_latest_bounded_frame_replaces_the_snapshot() {
    let directory = ScopedTempDir::new();
    let context = context_with(&directory);
    let capture = Capture::new(&context, "fixture");
    capture.arm(CONVERSATION);
    capture.observe(&usage_frame(CONVERSATION, 5, 100));
    capture.observe(&usage_frame(CONVERSATION, 7, 100));
    let snapshot = read_snapshot(&context, "fixture").expect("captured frame");
    assert_eq!(snapshot.used, 7);
    // A corrupt, foreign-schema or unbounded persisted snapshot reads as
    // unknown: the writer's own output is the only accepted document.
    let path = session_dir(&context, "fixture").join("agy-usage.json");
    for body in [
        "{\"conversation\":".to_string(),
        r#"{"conversation":"x","used":1,"size":2,"observed_at":"t","extra":true}"#.to_string(),
        r#"{"conversation":"x","used":1,"size":0,"observed_at":"t"}"#.to_string(),
    ] {
        fs::write(&path, &body).unwrap();
        assert_eq!(read_snapshot(&context, "fixture"), None, "{body}");
    }
}

/// The scripted provider pushes the captured `usage_update` right after its
/// `session/new` response — inside the bridge's own handshake window — so the
/// protocol handlers must capture it, not only the steady-state drain loop.
#[test]
fn the_bridge_captures_a_usage_update_from_the_handshake_window() {
    let provider = PROVIDER.replace(
        "IFS= read -r line || exit 13",
        &format!(
            "printf '%s\\n' '{}'\nIFS= read -r line || exit 13",
            CAPTURED_FRAME.trim()
        ),
    );
    assert_ne!(provider, PROVIDER);
    let harness = harness_with(&provider);
    harness.start_idle("usage-e2e");
    let record = crate::load_session_record(&harness.context, "usage-e2e").unwrap();
    let snapshot = read_snapshot(&harness.context, "usage-e2e").expect("captured snapshot");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size,),
        (CONVERSATION, 0, 1048576)
    );
    let usage = crate::context_usage::projection(&harness.context, &record);
    assert_eq!(
        usage.as_ref().map(|usage| (
            usage.used_tokens,
            usage.window_tokens,
            usage.source.as_deref(),
        )),
        Some((Some(0), Some(1048576), Some("agy-usage-update")))
    );
}
