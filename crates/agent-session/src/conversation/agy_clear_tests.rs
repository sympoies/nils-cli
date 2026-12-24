//! End-to-end coverage for the in-place agy clear (#4934): the live bridge
//! starts a fresh conversation on the same managed runtime, and the record,
//! usage capture and history source follow it.
//!
//! The scripted provider answers one `session/new` per connection: the
//! handshake gets `SID`, the clear's second `session/new` gets `SID2` and
//! marks `clear-seen`. Prompts are only accepted for the conversation the
//! provider last handed out (`current-sid`), so a prompt that reaches the
//! old conversation fails the script instead of passing silently.

use std::fs;
use std::time::Duration;

use pretty_assertions::assert_eq;

use super::*;
use crate::agy::turn_tests::{Harness, harness_with};

/// The fixture conversation UUID shared with the ACP bridge fixtures.
const SID: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";
/// The fresh conversation a clear switches the bridge to.
const SID2: &str = "1d1add9f-bb28-4eca-8400-77337751c5f1";
/// The capability the current runtime publishes for the in-place clear.
const CAPABILITY: &str = "agy_clear_v1";

const CLEAR_PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
[ "$*" = "acp --stdio" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
SID2=1d1add9f-bb28-4eca-8400-77337751c5f1
printf '%s\n' "$SID" > current-sid
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"session/new"'*)
      touch clear-seen
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s\n' "$SID2" > current-sid
      printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"sessionId":"'$SID2'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      ;;
    *'"method":"session/set_mode"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      sid=$(printf '%s' "$line" | sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p')
      printf '%s\n' '{"jsonrpc":"2.0","id":'$rid',"result":{}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$sid'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
      ;;
    *'"method":"session/prompt"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      sid=$(printf '%s' "$line" | sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p')
      [ "$sid" = "$(cat current-sid)" ] || exit 30
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$sid'","update":{"sessionUpdate":"usage_update","used":5,"size":100}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$sid'","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"synthetic answer"}}}}'
      (
        while [ ! -f finish ]; do sleep 0.05; done
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'
      ) &
      ;;
  esac
done
"#;

/// The same fixture with the first `session/new` answer delayed by
/// `seconds`, so the review's timeout scenarios reproduce against the real
/// bounds; later attempts answer immediately.
fn slow_provider(seconds: &str) -> String {
    CLEAR_PROVIDER.replace(
        "      touch clear-seen\n",
        &format!("      [ -f clear-seen ] || sleep {seconds}\n      touch clear-seen\n"),
    )
}

/// Review F2's Case A probe: the first `session/new` answers after 6 s —
/// past the attempt's bound — and right after that answer pushes a
/// `usage_update` for the conversation the attempt handed out. Both frames
/// arrive after the refusal. Prompts are accepted for any conversation,
/// because the probe sends one to the recorded conversation while the
/// bridge still serves it.
fn late_update_provider() -> String {
    slow_provider("6")
        .replace(
            "      ;;\n    *'\"method\":\"session/set_mode\"'*)",
            "      [ -f late-update-sent ] || {\n        touch late-update-sent\n        printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"'$SID2'\",\"update\":{\"sessionUpdate\":\"usage_update\",\"used\":7,\"size\":100}}}'\n      }\n      ;;\n    *'\"method\":\"session/set_mode\"'*)",
        )
        .replace("      [ \"$sid\" = \"$(cat current-sid)\" ] || exit 30\n", "")
}

/// Review F2's Case B probe: `session/new` answers immediately, but the
/// clear attempt's first `session/set_mode` answers after 1 s — past the
/// exchange's 500 ms bound — so the attempt fails while it already knows
/// the conversation it created. Its late ACK and mode update must not fail
/// the mode checks or close the tracker. Prompts are accepted for any
/// conversation, as in [`late_update_provider`].
fn late_mode_provider() -> String {
    CLEAR_PROVIDER
        .replace(
            "      printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":'$rid',\"result\":{}}'\n",
            "      [ \"$sid\" != \"$SID2\" ] || [ -f clear-mode-seen ] || { touch clear-mode-seen; sleep 1; }\n      printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":'$rid',\"result\":{}}'\n",
        )
        .replace("      [ \"$sid\" = \"$(cat current-sid)\" ] || exit 30\n", "")
}

fn clear(h: &Harness, id: &str, options: ClearOptions) -> Result<ResultView, CliError> {
    operation(
        &h.context,
        ConversationArgs {
            id: id.into(),
            expect_idle: true,
            timeout: 5,
            tmux_bin: Some(h.tmux.0.to_path_buf()),
            format: crate::OutputFormat::Json,
        },
        Operation::Clear(options),
    )
}

#[test]
fn clear_rebinds_the_live_bridge_and_the_record() {
    let h = harness_with(CLEAR_PROVIDER);
    h.start_idle("agy-clear-e2e");
    let result = clear(&h, "agy-clear-e2e", ClearOptions::default()).unwrap();

    let view = serde_json::to_value(&result).unwrap();
    assert_eq!(view["provider"], json!("agy"));
    assert_eq!(view["support"], json!("acp-bridge"));
    assert_eq!(view["changed"], json!(true));
    assert_eq!(view["old_provider_session_id"], json!(SID));
    assert_eq!(view["new_provider_session_id"], json!(SID2));
    assert_eq!(view["receipt"]["provider"], json!("agy"));
    assert_eq!(view["receipt"]["outcome"], json!("completed"));
    assert_eq!(view["receipt"]["prompt_sent"], json!(false));
    assert!(h.root.join("clear-seen").exists());

    let record = crate::load_session_record(&h.context, "agy-clear-e2e").unwrap();
    let resume = record.provider_resume.as_ref().expect("binding");
    assert_eq!(resume.session_id, SID2);
    assert_eq!(resume.capture_method, "agy-acp-session-new");
    assert!(resume.resume_args.is_empty());
    assert_eq!(
        crate::provider_history::agy::binding(&record).map(|(id, _)| id),
        Some(SID2),
    );

    // The bridge serves the fresh conversation: a prompt lands on it and the
    // usage capture re-binds to it.
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
    )
    .expect("the fresh conversation serves the prompt");
    assert_eq!(confirmation.as_str(), "provider_work");
    let snapshot =
        crate::agy::usage::read_snapshot(&h.context, "agy-clear-e2e").expect("captured usage");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size),
        (SID2, 5, 100),
    );
}

#[test]
fn wait_idle_leaves_the_full_confirmation_bound_for_the_bridge() {
    // Review F1 regression: --wait-idle bounds admission only. A session/new
    // that outlives the remaining idle wait must still be confirmed, never
    // abandoned into an unconfirmed clear.
    let provider = slow_provider("3");
    let h = harness_with(&provider);
    h.start_idle("agy-clear-slow-admit");
    let result = clear(
        &h,
        "agy-clear-slow-admit",
        ClearOptions {
            wait_idle: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-slow-admit").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
}

#[test]
fn a_late_clear_answer_cannot_break_the_next_attempt() {
    // Review F2 regression: the refused attempt's session/new answer arrives
    // after the refusal. It must be dropped instead of closing the tracker or
    // answering the next attempt, so the retry confirms the fresh binding.
    let provider = slow_provider("6");
    let h = harness_with(&provider);
    h.start_idle("agy-clear-late");
    let err = clear(&h, "agy-clear-late", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    let result = clear(&h, "agy-clear-late", ClearOptions::default()).unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-late").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
    // The bridge stayed usable through the late answer: the next prompt is
    // served by the fresh conversation.
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
    )
    .expect("the bridge serves the prompt after the late answer");
    assert_eq!(confirmation.as_str(), "provider_work");
}

#[test]
fn a_refused_clears_late_usage_update_leaves_the_session_usable() {
    // Review F2's Case A: the refused attempt answers its session/new after
    // the refusal and pushes a usage_update for the conversation it created.
    // Both late frames are dropped before the mode checks and the tracker,
    // so — with no immediate retry — the recorded conversation still serves
    // the next prompt and the retried clear confirms the fresh binding.
    let provider = late_update_provider();
    let h = harness_with(&provider);
    h.start_idle("agy-clear-late-update");
    let err = clear(&h, "agy-clear-late-update", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    // The late answer and its usage_update reach the bridge after the
    // refusal; let them arrive before the next interaction.
    std::thread::sleep(Duration::from_secs(3));
    let record = crate::load_session_record(&h.context, "agy-clear-late-update").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID,
    );
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
    )
    .expect("the recorded conversation still serves the prompt");
    assert_eq!(confirmation.as_str(), "provider_work");
    // The confirmation lands on the first provider work, while the turn's
    // completion is still settling in the activity projection. The retried
    // clear waits out that projection instead of racing it.
    let result = clear(
        &h,
        "agy-clear-late-update",
        ClearOptions {
            wait_idle: Some(5),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-late-update").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
}

#[test]
fn a_refused_clears_late_mode_frames_leave_the_session_usable() {
    // Review F2's Case B: the refused attempt's set_mode answers after its
    // bound, so the attempt fails while it already knows the conversation it
    // created. Its late ACK and mode update must not fail the mode checks or
    // close the tracker — without an immediate retry, the next prompt is
    // served and the retried clear is not refused session-not-running.
    let provider = late_mode_provider();
    let h = harness_with(&provider);
    h.start_idle("agy-clear-late-mode");
    let err = clear(&h, "agy-clear-late-mode", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    // The late ACK and mode update reach the bridge about a second after
    // the refusal; let them arrive before the next interaction.
    std::thread::sleep(Duration::from_secs(3));
    let record = crate::load_session_record(&h.context, "agy-clear-late-mode").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID,
    );
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
    )
    .expect("the recorded conversation still serves the prompt");
    assert_eq!(confirmation.as_str(), "provider_work");
    // As in the Case A probe: the retried clear waits out the turn's
    // projection instead of racing it.
    let result = clear(
        &h,
        "agy-clear-late-mode",
        ClearOptions {
            wait_idle: Some(5),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-late-mode").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
}

#[test]
fn clear_is_busy_while_a_turn_is_working() {
    let h = harness_with(CLEAR_PROVIDER);
    h.start_with("agy-clear-busy", &[]);
    h.wait_phase("agy-clear-busy", "working");
    let err = clear(&h, "agy-clear-busy", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "conversation-session-not-idle");
    let record = crate::load_session_record(&h.context, "agy-clear-busy").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID,
    );
    assert!(!h.root.join("clear-seen").exists());
}

#[test]
fn clear_refuses_a_runtime_without_the_clear_capability() {
    let h = harness_with(CLEAR_PROVIDER);
    h.start_idle("agy-clear-legacy");
    let mut record = crate::load_session_record(&h.context, "agy-clear-legacy").unwrap();
    record
        .runtime
        .as_mut()
        .expect("runtime")
        .extra
        .remove(CAPABILITY);
    crate::write_session_record(&h.context, &record).unwrap();
    let err = clear(&h, "agy-clear-legacy", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unsupported");
    assert!(!h.root.join("clear-seen").exists());
}

#[test]
fn clear_submits_its_initial_prompt_through_the_bridge() {
    let h = harness_with(CLEAR_PROVIDER);
    h.start_idle("agy-clear-prompt");
    // The scripted turn completes as soon as the bridge writes the prompt.
    h.touch("finish");
    let prompt = h.root.join("initial-prompt.txt");
    fs::write(&prompt, "synthetic prompt\n").unwrap();
    let result = clear(
        &h,
        "agy-clear-prompt",
        ClearOptions {
            initial_prompt_file: Some(prompt),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let receipt = serde_json::to_value(&result.receipt).unwrap();
    assert_eq!(receipt["outcome"], json!("completed"));
    assert_eq!(receipt["prompt_sent"], json!(true));
    let record = crate::load_session_record(&h.context, "agy-clear-prompt").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
}
