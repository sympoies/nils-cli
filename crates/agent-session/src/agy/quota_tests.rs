//! Quota errors against a scripted stdio provider. The frame order and the
//! banner shape are those of agy 1.6.4; the text is synthetic.

use std::fs;

use jiff::Timestamp;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::send_tests::{refused, send};
use super::turn_tests::{Harness, harness_with};
use super::wake::Outcome;
use super::wake_tests::{prompts, queue_wake, receipt, wake};

const ID: &str = "agy-quota";
const BANNER: &str =
    "\n⚠ RESOURCE_EXHAUSTED (code 429): Synthetic quota reached. Resets in 2h24m56s.\n";
const RESETS_IN: i64 = 2 * 3600 + 24 * 60 + 56;

/// Switches are files in the working directory. `banner` holds the frame of
/// the quota error that ends a turn, `open-tool` first starts a command that
/// stays in the background, `after` holds frames that follow the response,
/// and `hold` never ends the turn.
const PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.6.4'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
[ "$*" = "acp --stdio" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s\n' "$line" >> prompts
      if [ -f open-tool ]; then
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"tool_call","toolCallId":"c1","status":"in_progress","kind":"execute"}}}'
      fi
      if [ -f banner ]; then
        cat banner
      else
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}'
      fi
      [ -f hold ] && continue
      printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
      [ -f after ] && cat after
      ;;
  esac
done
"#;

fn frame(update: Value) -> String {
    let message = json!({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": "f9bff36a-8b35-4a34-8be3-706623580c78", "update": update}});
    format!("{message}\n")
}

fn banner() -> String {
    frame(
        json!({"sessionUpdate": "agent_message_chunk", "messageId": "step-1",
        "content": {"type": "text", "text": BANNER}}),
    )
}

/// An idle session whose next turns end with the quota error.
fn exhausted() -> Harness {
    let h = harness_with(PROVIDER);
    h.start_idle(ID);
    fs::write(h.root.join("banner"), banner()).unwrap();
    h
}

fn assert_quota_failure(state: &Value) -> String {
    assert_eq!(state["phase"], "waiting");
    assert!(state["current_turn"].is_null());
    let last = &state["last_turn"];
    assert_eq!(last["outcome"], "failed");
    assert_eq!(last["stop_reason"], "end_turn");
    assert_eq!(last["provider_failure_kind"], "usage_exhausted");
    let resets_at = last["usage_resets_at"].as_str().expect("a reset time");
    let left = resets_at.parse::<Timestamp>().unwrap().as_second() - Timestamp::now().as_second();
    assert!((RESETS_IN - 60..=RESETS_IN).contains(&left), "{resets_at}");
    resets_at.to_string()
}

#[test]
fn a_quota_only_turn_fails_the_send_with_its_reset_time_and_is_not_replayed() {
    let h = exhausted();
    let key = ["--idempotency-key", "quota-turn"];
    let (code, details) = refused(send(&h, ID, "synthetic body", &key));
    assert_eq!(code, "agy-quota-exhausted");
    assert_eq!(details["dispatched"], true);
    let resets_at = assert_quota_failure(&h.wait_next_result(ID, &Value::Null));
    assert_eq!(details["resets_at"], json!(resets_at));

    // The fixed reason and the time are all that is kept of the error.
    let dir = crate::session_dir(&h.context, ID);
    for file in ["activity.json", "activity.journal.jsonl"] {
        let kept = fs::read_to_string(dir.join(file)).unwrap();
        assert!(!kept.contains("Synthetic quota"), "{file}");
    }
    // The consumed key never dispatches again. New input is still admitted.
    assert!(send(&h, ID, "synthetic body", &key).is_err());
    assert_eq!(prompts(&h).len(), 1);
    fs::remove_file(h.root.join("banner")).unwrap();
    send(&h, ID, "later body", &["--idempotency-key", "after-reset"]).unwrap();
    assert_eq!(prompts(&h).len(), 2);
}

#[test]
fn a_quota_error_with_a_background_command_leaves_working() {
    let h = exhausted();
    h.touch("open-tool");
    // agy reports the end of the command and a second error after the turn.
    let done = frame(
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1",
        "status": "completed", "kind": "execute", "rawOutput": {"exit_code": 0}}),
    );
    fs::write(h.root.join("after"), done + &banner()).unwrap();
    // The started command is work, so the prompt itself was accepted.
    send(&h, ID, "synthetic body", &[]).unwrap();
    // The idle bridge's settled readiness can show `waiting` before the
    // turn is projected: wait for the recorded turn, not the phase alone.
    assert_quota_failure(&h.wait_next_result(ID, &Value::Null));
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn a_quota_only_mailbox_wake_is_not_submitted_and_names_the_reset() {
    let h = exhausted();
    let candidate = queue_wake(&h, ID);
    assert_eq!(wake(&h, ID, &candidate), Outcome::Retained);
    let resets_at = assert_quota_failure(&h.wait_next_result(ID, &Value::Null));
    let receipt = receipt(&h);
    assert_eq!(receipt["state"], "attempt_unknown");
    assert_eq!(receipt["last_reason"], "agy-quota-exhausted");
    assert_eq!(receipt["last_reason_detail"], json!(resets_at));
    assert!(
        crate::coordination::pending_notifications(&h.context)
            .unwrap()
            .is_empty()
    );
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn an_open_turn_is_settled_as_failed_once_its_runtime_exit_is_observed() {
    let h = harness_with(PROVIDER);
    h.touch("hold");
    h.start_idle(ID);
    send(&h, ID, "synthetic body", &[]).unwrap();
    let working = h.wait_phase(ID, "working");
    let record = crate::load_session_record(&h.context, ID).unwrap();
    crate::lifecycle::record(
        &h.context,
        Some(&record),
        ID,
        "exit-observed",
        "controller",
        Ok(()),
        None,
    );
    let stopped = h.turn_state(ID);
    assert_eq!(stopped["phase"], "unknown");
    assert_eq!(stopped["diagnostic"]["reason"], "agy_runtime_stopped");
    assert!(stopped["current_turn"].is_null());
    assert_eq!(stopped["last_turn"]["outcome"], "failed");
    assert_eq!(
        stopped["last_turn"]["provider_turn_id"],
        working["current_turn"]["provider_turn_id"]
    );
}

#[test]
fn live_turn_recovers_from_false_disappearance_before_a_real_exit() {
    // Hold the turn on stdin without forking short-lived child processes
    // while the managed stop verifies the process boundary.
    let h = harness_with(PROVIDER);
    h.touch("hold");
    let id = "agy-recover";
    h.start_idle(id);
    send(&h, id, "synthetic body", &[]).unwrap();
    let working = h.wait_phase(id, "working");
    let mut record = crate::load_session_record(&h.context, id).unwrap();
    crate::lifecycle::record(
        &h.context,
        Some(&record),
        id,
        "exit-observed",
        "controller",
        Ok(()),
        Some(json!({"reason":"runtime-disappeared"})),
    );
    let marker = h
        .context
        .state_dir
        .join("lifecycle")
        .join(id)
        .join("exit-observed.json");
    assert!(marker.is_file());
    let mut different = record.clone();
    different.runtime.as_mut().unwrap().generation += 1;
    assert_eq!(
        crate::lifecycle::stopped_observed_at(&h.context, &different),
        None
    );
    assert!(marker.is_file());
    assert_eq!(h.turn_state(id), working);
    assert!(!marker.exists());

    let _lock = crate::acquire_session_record_lock(&h.context, id).unwrap();
    crate::stop_session_runtime_locked(&h.context, &mut record, &h.tmux.0).unwrap();
    drop(_lock);
    let views = crate::session_views::list_sessions(&h.context, Some(&h.tmux.0)).unwrap();
    assert_eq!(views[0].status, "stopped");
    assert!(views[0].runtime_exit.is_some());
    assert!(marker.is_file());
    let stopped = h.turn_state(id);
    assert_eq!(stopped["diagnostic"]["reason"], "agy_runtime_stopped");
    assert_eq!(stopped["last_turn"]["outcome"], "failed");
    assert_eq!(
        stopped["last_turn"]["provider_turn_id"],
        working["current_turn"]["provider_turn_id"]
    );
}
