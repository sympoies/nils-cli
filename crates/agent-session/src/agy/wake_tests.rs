//! Mailbox wake against a scripted stdio provider, synthetic mailbox rows and
//! isolated state.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::Digest;

use super::turn_tests::{Harness, harness_with};
use super::wake::{Outcome, attempt};
use crate::coordination::NotificationCandidate;

#[path = "wake_late_tests.rs"]
mod late_evidence;

const BODY: &str = "synthetic-private-mailbox-body";

/// Every prompt is recorded in `prompts`. A turn emits provider work, asks
/// the permission in `permission-request` if present, and ends when `finish`
/// appears. Permission turns stay open after recording the reply unless
/// finish was set before the wake. Silent turns withhold all provider evidence.
pub(super) const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
[ "$*" = "acp --stdio" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      # Keep parser processes out of the guarded send's evidence window.
      id=${line#*\"id\":}
      id=${id%%[!0-9]*}
      printf '%s\n' "$line" >> prompts
      [ -f silent ] && continue
      if [ -f no-work ]; then
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"echo"}}}}'
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
        continue
      fi
      if [ -f permission-request ]; then
        IFS= read -r request < permission-request || [ -n "$request" ] || exit 31
        printf '%s\n' "$request"
        IFS= read -r reply || exit 32
        printf '%s\n' "$reply" >> replies
        # Approval tests inspect the active turn. Publish only a complete
        # reply and leave no polling worker racing the harness cleanup.
        : > reply-ready
        [ -f finish ] || continue
      fi
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}'
      owner=$$
      (
        while [ ! -f finish ]; do kill -0 $owner 2>/dev/null || exit; sleep 0.05; done
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
      ) &
      ;;
  esac
done
"#;

fn harness() -> Harness {
    harness_with(PROVIDER)
}

pub(super) fn prompts(h: &Harness) -> Vec<String> {
    fs::read_to_string(h.root.join("prompts"))
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn registry_path(h: &Harness) -> std::path::PathBuf {
    h.context.state_dir.join("coordination/registry.json")
}

/// One unread message for the recipient's current incarnation, with a live
/// broker, so the mailbox queues exactly one generation.
pub(super) fn queue_wake(h: &Harness, id: &str) -> NotificationCandidate {
    let record = crate::load_session_record(&h.context, id).unwrap();
    let launch = record.runtime.as_ref().unwrap().launch_id.clone();
    crate::coordination::provision(&h.context, &record).expect("provision coordination");
    let now = crate::coordination::now_epoch();
    let heartbeat = crate::coordination::heartbeat_path(&h.context.state_dir, id);
    fs::write(&heartbeat, format!("{launch}:{now}\n")).unwrap();
    fs::set_permissions(&heartbeat, fs::Permissions::from_mode(0o600)).unwrap();
    let path = registry_path(h);
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    registry["brokers"][id]["state"] = json!("ready");
    registry["brokers"][id]["heartbeat_epoch"] = json!(now);
    registry["messages"] = json!([{
        "schema_version": "agent-session.message.v1", "message_id": "synthetic-message",
        "sender_session_id": "remote:synthetic-sender", "sender_incarnation": "remote-incarnation",
        "recipient_session_id": id, "recipient_incarnation": launch,
        "state": "unread", "revision": 1, "reply_to": null, "reply_depth": 0,
        "created_at": "2030-01-01T00:00:00Z",
        "created_at_epoch": crate::coordination::now_epoch(),
        "remote_created_at_epoch": 9000000000_i64,
        "expires_at": "2100-01-01T00:00:00Z", "expires_at_epoch": 4102444800_i64,
        "body_bytes": BODY.len(), "body": BODY
    }]);
    let mut hasher = sha2::Sha256::new();
    hasher.update(id.as_bytes());
    hasher.update([0]);
    hasher.update(launch.as_bytes());
    let key = format!(
        "recipient-{}",
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    registry["notifications"] = json!({ key: {
        "schema_version": "agent-session.notification-generation.v1",
        "target_session_id": id, "target_incarnation": launch,
        "state": "queued", "generation": 1, "attempted_generation": 0,
        "notified_generation": 0, "queued_at_epoch": now - 120,
        "attempted_queued_at_epoch": 0, "attempted_at_epoch": 0,
        "updated_at_epoch": now - 120, "next_attempt_at_epoch": 0,
        "last_reason": "notification-pending"
    }});
    fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
    crate::coordination::pending_notifications(&h.context)
        .unwrap()
        .pop()
        .expect("one queued generation")
}

pub(super) fn receipt(h: &Harness) -> Value {
    let registry: Value = serde_json::from_slice(&fs::read(registry_path(h)).unwrap()).unwrap();
    registry["notifications"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .expect("receipt")
        .clone()
}

pub(super) fn wake(h: &Harness, id: &str, candidate: &NotificationCandidate) -> Outcome {
    let record = crate::load_session_record(&h.context, id).unwrap();
    attempt(&h.context, &h.tmux.0, &record, candidate, 1)
}

#[test]
fn an_eligible_generation_wakes_the_idle_recipient_once_without_the_body() {
    let h = harness();
    h.start_idle("agy-wake");
    let candidate = queue_wake(&h, "agy-wake");
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Submitted);
    assert_eq!(receipt(&h)["state"], "prompt_submitted");
    let sent = prompts(&h);
    assert_eq!(sent.len(), 1);
    let expected = candidate.agy_wake_prompt().expect("trusted helper");
    assert!(sent[0].contains(&serde_json::to_string(&expected).unwrap()));
    assert!(!sent[0].contains(BODY));
    h.wait_phase("agy-wake", "working");
    // The same generation never wakes twice, not even once the turn is over.
    h.touch("finish");
    h.wait_phase("agy-wake", "waiting");
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Deferred);
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn expired_executor_message_retains_the_mailbox_generation() {
    let h = harness_with(super::send_tests::PROVIDER);
    let id = "agy-wake";
    h.start_with(id, &["finish"]);
    h.wait_file("prompts");
    h.wait_phase(id, "waiting");
    h.touch("executor-error");
    let candidate = queue_wake(&h, id);
    assert_eq!(wake(&h, id, &candidate), Outcome::Retained);
    assert_eq!(receipt(&h)["last_reason"], "agy-no-provider-work");
    assert_eq!(receipt(&h)["state"], "attempt_unknown");
    assert_eq!(prompts(&h).len(), 2);
}

#[test]
fn an_empty_end_turn_after_launch_is_not_a_successful_mail_wake() {
    let h = harness();
    let id = "agy-wake";
    h.start_with(id, &["finish"]);
    h.wait_file("prompts");
    h.wait_phase(id, "waiting");
    h.touch("no-work");
    let candidate = queue_wake(&h, id);
    let outcome = wake(&h, id, &candidate);
    let frames: Vec<Value> = prompts(&h)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 2);
    assert_ne!(frames[0]["id"], frames[1]["id"]);
    assert_eq!(
        frames[0]["params"]["sessionId"],
        frames[1]["params"]["sessionId"]
    );
    let text = frames[1]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(text.contains(" message inbox --session agy-wake "));
    assert!(!text.contains(BODY));
    assert_eq!(outcome, Outcome::Retained);
    assert_eq!(receipt(&h)["state"], "attempt_unknown");
    assert_eq!(receipt(&h)["last_reason"], "agy-no-provider-work");
    assert!(
        crate::coordination::pending_notifications(&h.context)
            .unwrap()
            .is_empty()
    );
    assert_eq!(prompts(&h).len(), 2);
}

#[test]
fn a_post_claim_bridge_refusal_keeps_the_reason_and_releases_the_generation() {
    let h = harness();
    h.start_with("agy-wake", &["finish"]);
    h.wait_file("prompts");
    h.wait_phase("agy-wake", "waiting");
    let candidate = queue_wake(&h, "agy-wake");
    let path = h.home().join(".gemini/antigravity-cli/settings.json");
    fs::write(path, br#"{"useG1Credits":true}"#).unwrap();
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Deferred);
    assert_eq!(prompts(&h).len(), 1);
    let status = receipt(&h);
    assert_eq!(status["state"], "queued");
    assert_eq!(status["attempted_generation"], 1);
    assert_eq!(status["last_reason_detail"], "agy-bridge-unavailable");
    assert_eq!(
        status["attempt_history"][0]["reason_detail"],
        "agy-bridge-unavailable"
    );
}

#[test]
fn an_active_operation_defers_before_claim_with_the_blocking_condition() {
    let h = harness();
    h.start_idle("agy-wake");
    let candidate = queue_wake(&h, "agy-wake");
    let path = registry_path(&h);
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    registry["operations"] = json!([{
        "schema_version":"agent-session.operation-lease.v1", "lease_id":"fixture",
        "session_id":"agy-wake", "session_incarnation":candidate.target_incarnation,
        "claim_id":"claim", "claim_revision":1, "operation":"edit", "targets":[],
        "state":"active", "revision":1, "started_at":"2030-01-01T00:00:00Z",
        "expires_at":"2100-01-01T00:00:00Z", "expires_at_epoch":4102444800_i64,
        "execution_token_digest":"synthetic"
    }]);
    fs::write(path, serde_json::to_vec(&registry).unwrap()).unwrap();
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Deferred);
    assert!(prompts(&h).is_empty());
    let status = receipt(&h);
    assert_eq!(status["attempted_generation"], 0);
    assert_eq!(
        status["last_reason"],
        "recipient-coordination-not-quiescent"
    );
    assert_eq!(status["last_reason_detail"], "active-operation");
}

#[test]
fn provider_mismatch_precedes_unavailable_generation_evidence() {
    let h = harness();
    let id = "agy-wake";
    h.start_idle(id);
    let mut record = crate::load_session_record(&h.context, id).unwrap();
    let candidate = queue_wake(&h, id);
    record.provider_resume.as_mut().unwrap().session_id =
        "00000000-0000-4000-8000-000000000000".into();
    let path = registry_path(&h);
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    registry["brokers"][id]["state"] = json!("stopped");
    fs::write(path, serde_json::to_vec(&registry).unwrap()).unwrap();
    assert_eq!(
        attempt(&h.context, &h.tmux.0, &record, &candidate, 1),
        Outcome::Deferred
    );
    assert_eq!(receipt(&h)["last_reason_detail"], "send-identity-mismatch");
    assert_eq!(receipt(&h)["attempted_generation"], 0);
    assert!(prompts(&h).is_empty());
}

#[test]
fn a_busy_recipient_defers_the_wake_before_any_write() {
    let h = harness();
    h.start_with("agy-wake", &[]);
    h.wait_file("prompts");
    h.wait_phase("agy-wake", "working");
    let candidate = queue_wake(&h, "agy-wake");
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Deferred);
    assert_eq!(prompts(&h).len(), 1, "only the launch prompt");
    assert_eq!(receipt(&h)["state"], "queued");

    h.touch("finish");
    h.wait_phase("agy-wake", "waiting");
    std::thread::sleep(Duration::from_millis(1100));
    let candidate = crate::coordination::pending_notifications(&h.context)
        .unwrap()
        .pop()
        .expect("the deferred generation is retried");
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Submitted);
    assert_eq!(prompts(&h).len(), 2);
}

#[test]
fn an_unconfirmed_write_retains_the_claim_and_is_never_replayed() {
    let h = harness();
    h.start_idle("agy-wake");
    let candidate = queue_wake(&h, "agy-wake");
    h.touch("silent");
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_millis(900));
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Retained);
    assert_eq!(receipt(&h)["state"], "attempt_unknown");
    assert_eq!(prompts(&h).len(), 1);
    // The retained claim is never retried or replayed.
    assert_eq!(
        crate::coordination::pending_notifications(&h.context).unwrap(),
        vec![]
    );
    assert_ne!(wake(&h, "agy-wake", &candidate), Outcome::Submitted);
    assert_eq!(prompts(&h).len(), 1);
    assert_eq!(receipt(&h)["state"], "attempt_unknown");
}

pub(super) fn permission_request(command: &str) -> String {
    json!({
        "jsonrpc": "2.0", "method": "session/request_permission", "id": 900,
        "params": {
            "sessionId": "f9bff36a-8b35-4a34-8be3-706623580c78",
            "toolCall": {"toolCallId": "t1", "kind": "execute", "rawInput": {"CommandLine": command}},
            "options": [
                {"kind": "allow_once", "optionId": "allow"},
                {"kind": "reject_once", "optionId": "reject"}
            ]
        }
    })
    .to_string()
}

pub(super) fn replies(h: &Harness) -> Vec<Value> {
    fs::read_to_string(h.root.join("replies"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
