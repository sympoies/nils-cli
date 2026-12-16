//! Mailbox wake and the restricted inbox read against a scripted stdio
//! provider, synthetic mailbox rows and isolated state.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::Digest;

use super::turn_tests::{Harness, harness_with};
use super::wake::{Outcome, attempt};
use crate::coordination::NotificationCandidate;

const BODY: &str = "synthetic-private-mailbox-body";

/// Every prompt is recorded in `prompts`. A turn emits provider work, asks
/// the permission in `permission-request` if present, and ends when `finish`
/// appears. Each permission reply is recorded in `replies`. `silent` leaves a
/// prompt without any provider evidence.
pub(super) const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.30'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --sandbox  Run in a sandbox'; exit 0; fi
[ "$*" = "acp --sandbox" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"plan"}}}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s\n' "$line" >> prompts
      [ -f silent ] && continue
      if [ -f permission-request ]; then
        printf '%s\n' "$(cat permission-request)"
        IFS= read -r reply || exit 32
        printf '%s\n' "$reply" >> replies
      fi
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"agent_message_chunk"}}}'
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

fn receipt(h: &Harness) -> Value {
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
    let expected = candidate.text_wake_prompt().expect("trusted helper");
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

/// Runs one wake whose turn asks permission for the command `ask` builds from
/// the recipient's own inbox read, and returns the reply the bridge sent.
fn reply_after_request(ask: impl FnOnce(&str) -> String, denials: u64) -> Value {
    let h = harness();
    h.start_idle("agy-wake");
    let own = crate::coordination::mailbox_read_command("agy-wake").expect("trusted helper");
    let command = ask(&own);
    fs::write(
        h.root.join("permission-request"),
        permission_request(&command),
    )
    .unwrap();
    let candidate = queue_wake(&h, "agy-wake");
    assert_eq!(wake(&h, "agy-wake", &candidate), Outcome::Submitted);
    h.wait_file("replies");
    let replies = replies(&h);
    assert_eq!(replies.len(), 1);
    if denials > 0 {
        h.wait_denials("agy-wake", denials);
    } else {
        // Projection is asynchronous: give a wrongly counted denial time to land.
        std::thread::sleep(Duration::from_millis(400));
    }
    assert_eq!(
        h.turn_state("agy-wake")["current_turn"]["restricted_denial_count"],
        json!(denials),
        "{command}"
    );
    replies[0]["result"]["outcome"].clone()
}

#[test]
fn the_recipients_own_inbox_read_is_allowed_without_a_denial() {
    let outcome = reply_after_request(|own| own.to_string(), 0);
    assert_eq!(outcome, json!({"outcome": "selected", "optionId": "allow"}));
}

#[test]
fn any_other_command_stays_rejected_and_counted() {
    type Ask = fn(&str) -> String;
    let asks: [Ask; 9] = [
        |own| own.replace("message inbox", "message ack"),
        |own| format!("env X=1 {own}"),
        |own| format!("{own} | cat"),
        |own| format!("sh -c '{own}'"),
        |_| crate::coordination::mailbox_read_command("another-session").unwrap(),
        |own| format!("{own}; echo extra"),
        |own| format!("{own} --all"),
        |_| "agent-session message inbox --session agy-wake --format json".to_string(),
        |_| "ls".to_string(),
    ];
    for ask in asks {
        let outcome = reply_after_request(ask, 1);
        assert_eq!(
            outcome,
            json!({"outcome": "selected", "optionId": "reject"})
        );
    }
}

#[test]
fn each_request_guard_rejects_what_the_command_alone_would_allow() {
    const COMMAND: &str = "/bin/agent-session message inbox --session s --format json";
    const SESSION: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";
    let request = || serde_json::from_str::<Value>(&permission_request(COMMAND)).unwrap();
    fn option(message: &Value) -> Option<&str> {
        super::permission::inbox_read_option(message, SESSION, Some(COMMAND))
    }
    assert_eq!(option(&request()), Some("allow"));

    let mut other_conversation = request();
    other_conversation["params"]["sessionId"] = json!("another-conversation");
    assert_eq!(option(&other_conversation), None);

    let mut other_kind = request();
    other_kind["params"]["toolCall"]["kind"] = json!("edit");
    assert_eq!(option(&other_kind), None);

    let mut two_allows = request();
    two_allows["params"]["options"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "allow_once", "optionId": "allow-again"}));
    assert_eq!(option(&two_allows), None);

    let mut no_allow = request();
    no_allow["params"]["options"] = json!([{"kind": "reject_once", "optionId": "reject"}]);
    assert_eq!(option(&no_allow), None);

    let mut always = request();
    always["params"]["options"] = json!([{"kind": "allow_always", "optionId": "always"}]);
    assert_eq!(option(&always), None);

    assert_eq!(
        super::permission::inbox_read_option(&request(), SESSION, None),
        None
    );
}
