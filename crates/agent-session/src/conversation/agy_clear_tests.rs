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
/// The conversation a retry takes over when the fixture hands a refused
/// attempt's late answer its own conversation.
const SID3: &str = "3e2f7a41-9c05-4d68-b2a1-8f04c6d92e13";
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
    *'"method":"session/close"'*)
      printf '%s\n' "$line" >> closes
      [ ! -f ignore-close ] || continue
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"synthetic"}}\n' "$id"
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

/// Review F2's round-3 (a) probe, mode variant: the first `session/new`
/// answers after 4.7 s — inside the attempt's 5 s bound but past the
/// exchange's own reach — and the first `session/set_mode` answers 1 s
/// later. The attempt bound drops the exchange mid-wait, before its inner
/// bound can fire, so the written-but-unanswered mode request is recorded
/// only from state the exchange outlives.
fn outer_timeout_mode_provider() -> String {
    slow_provider("4.7").replace(
        "      printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":'$rid',\"result\":{}}'\n",
        "      [ \"$sid\" != \"$SID2\" ] || [ -f clear-mode-seen ] || { touch clear-mode-seen; sleep 1; }\n      printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":'$rid',\"result\":{}}'\n",
    )
}

/// Review F2's round-3 (a) probe, model variant: a model is configured, so
/// the attempt writes `session/set_config_option` — a request with no
/// inner bound of its own — and the fixture answers it after 6 s, past the
/// attempt's 5 s bound. The retry answers immediately. The handshake
/// advertises the configured model, so only the clear's exchange sets it.
fn configured_model_provider() -> String {
    CLEAR_PROVIDER
        .replace(
            "[ \"$*\" = \"acp --stdio\" ] || exit 10\n",
            "if [ \"$*\" = \"models\" ]; then printf 'probe-model\\tProbe model\\n'; exit 0; fi\n[ \"$*\" = \"acp --stdio\" ] || exit 10\n",
        )
        .replace(
            r#"printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'"#,
            r#"printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]},"configOptions":[{"id":"model","type":"select","currentValue":"probe-model","options":[{"value":"probe-model"},{"value":"other-family"}]}]}}'"#,
        )
        .replace(
            r#"printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"sessionId":"'$SID2'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'"#,
            r#"printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"sessionId":"'$SID2'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]},"configOptions":[{"id":"model","type":"select","currentValue":"other-family","options":[{"value":"probe-model"},{"value":"other-family"}]}]}}'"#,
        )
        .replace(
            "    *'\"method\":\"session/set_mode\"'*)\n",
            "    *'\"method\":\"session/set_config_option\"'*)\n      rid=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9][0-9]*\\).*/\\1/p')\n      [ -f late-model-set-seen ] || { touch late-model-set-seen; sleep 6; }\n      printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":'$rid',\"result\":{\"configOptions\":[{\"id\":\"model\",\"type\":\"select\",\"currentValue\":\"probe-model\",\"options\":[{\"value\":\"probe-model\"},{\"value\":\"other-family\"}]}]}}'\n      ;;\n    *'\"method\":\"session/set_mode\"'*)\n",
        )
}

/// Review F2's round-3 (b) probe: the first `session/new` answers after the
/// attempt's bound, and before that answer the provider pushes a
/// `usage_update` for the conversation the answer will name. The update
/// arrives while the conversation is still unknown to the bridge, so only
/// the outstanding-answer rule can drop it. Prompts are accepted for any
/// conversation, because the probe sends one to the recorded conversation
/// while the bridge still serves it.
fn update_before_late_answer_provider() -> String {
    CLEAR_PROVIDER
        .replace(
            "      touch clear-seen\n",
            "      touch clear-seen\n      [ -f late-answer-pending ] || { touch late-answer-pending; sleep 5.4; printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"'$SID2'\",\"update\":{\"sessionUpdate\":\"usage_update\",\"used\":7,\"size\":100}}}'; sleep 0.8; }\n",
        )
        .replace("      [ \"$sid\" = \"$(cat current-sid)\" ] || exit 30\n", "")
}

/// Review F2's round-3 (c) probe: the first clear is refused while its
/// `session/new` is unanswered; the immediate retry takes the next id
/// block and receives the late answer mid-wait. The answer names the first
/// attempt's conversation and frees its block; the retry then succeeds with
/// a conversation of its own, and the fixture pushes a `usage_update` for
/// the first conversation right after the retry's mode exchange. Before the
/// late answer, the fixture also pushes a `usage_update` for the
/// conversation the retry is about to receive: an update naming a
/// conversation whose answer has not arrived must not close the bridge.
fn retry_receives_late_answer_provider() -> String {
    CLEAR_PROVIDER
        .replace(
            "SID2=1d1add9f-bb28-4eca-8400-77337751c5f1\n",
            "SID2=1d1add9f-bb28-4eca-8400-77337751c5f1\nSID3=3e2f7a41-9c05-4d68-b2a1-8f04c6d92e13\n",
        )
        .replace(
            r#"      touch clear-seen
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '%s\n' "$SID2" > current-sid
      printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"sessionId":"'$SID2'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'"#,
            r#"      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      if [ ! -f clear-seen ]; then
        touch clear-seen
        sleep 5.6
        printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID3'","update":{"sessionUpdate":"usage_update","used":7,"size":100}}}'
        printf '%s\n' "$SID2" > current-sid
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"sessionId":"'$SID2'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      else
        printf '%s\n' "$SID3" > current-sid
        printf '%s\n' '{"jsonrpc":"2.0","id":'$id',"result":{"sessionId":"'$SID3'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
      fi"#,
        )
        .replace(
            r#"      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$sid'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
      ;;"#,
            r#"      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$sid'","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
      [ "$sid" != "$SID3" ] || printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$SID2'","update":{"sessionUpdate":"usage_update","used":7,"size":100}}}'
      ;;"#,
        )
}

fn close_targets(h: &Harness) -> Vec<String> {
    fs::read_to_string(h.root.join("closes"))
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let close: serde_json::Value = serde_json::from_str(line).unwrap();
            close["params"]["sessionId"].as_str().unwrap().to_owned()
        })
        .collect()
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
    let old = crate::load_session_record(&h.context, "agy-clear-e2e").unwrap();
    let logs = crate::provider_history::agy::conversations_root(h.home())
        .join(SID)
        .join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    let row = json!({"type":"USER_INPUT","source":"USER_EXPLICIT","status":"DONE",
        "step_index":0,"content":"<USER_REQUEST>before clear</USER_REQUEST>"});
    fs::write(logs.join("transcript_full.jsonl"), format!("{row}\n")).unwrap();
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
        None,
    )
    .expect("the fresh conversation serves the prompt");
    assert_eq!(confirmation.as_str(), "provider_work");
    // The provider refused the close, but served the new prompt. Its log
    // now includes every request preceding that prompt.
    let closes = fs::read_to_string(h.root.join("closes")).unwrap_or_default();
    assert_eq!(closes.lines().count(), 1);
    let close: serde_json::Value = serde_json::from_str(&closes).unwrap();
    assert_eq!(close["params"]["sessionId"], SID);
    assert_eq!(
        crate::provider_history::agy::matching_user_turns(&old, |text| text == "before clear"),
        Some((SID.into(), 1))
    );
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
        None,
    )
    .expect("the bridge serves the prompt after the late answer");
    assert_eq!(confirmation.as_str(), "provider_work");
    // The retry took over the very conversation the late answer named.
    assert_eq!(close_targets(&h), [SID]);
}

#[test]
fn a_late_error_or_live_conversation_does_not_trigger_a_close() {
    // Hold the first answer until the retry is selecting its mode. Both
    // the served conversation and the retry's new one are live then.
    for (field, answer) in [
        ("error", json!({"code":-32603,"message":"synthetic"})),
        ("result", json!({"sessionId":SID})),
        ("result", json!({"sessionId":SID2})),
    ] {
        let provider = CLEAR_PROVIDER
            .replace(
                r#"      printf '%s\n' "$SID2" > current-sid"#,
                r#"      if [ -z "$held" ]; then held=$id; continue; fi
      printf '%s\n' "$SID2" > current-sid"#,
            )
            .replace(
                r#"    *'"method":"session/set_mode"'*)"#,
                &format!(
                    r#"    *'"method":"session/set_mode"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"{field}":{answer}}}\n' "$held""#
                ),
            );
        let h = harness_with(&provider);
        let id = "agy-late-live";
        h.start_idle(id);
        let refused = clear(&h, id, ClearOptions::default()).unwrap_err();
        assert_eq!(refused.code(), "agy-clear-unavailable");
        assert!(!h.root.join("closes").exists());
        h.touch("finish");
        let prompt = h.root.join("initial-prompt.txt");
        fs::write(&prompt, "synthetic prompt\n").unwrap();
        let result = clear(
            &h,
            id,
            ClearOptions {
                initial_prompt_file: Some(prompt),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(result.new_provider_session_id, SID2);
        // The only close is the ordinary one after switching away from SID.
        assert_eq!(close_targets(&h), [SID], "{answer}");
    }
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
        None,
    )
    .expect("the recorded conversation still serves the prompt");
    assert_eq!(confirmation.as_str(), "provider_work");
    // Only the late conversation was closed. The provider refused it.
    assert_eq!(close_targets(&h), [SID2]);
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
        None,
    )
    .expect("the recorded conversation still serves the prompt");
    assert_eq!(confirmation.as_str(), "provider_work");
    // As in the Case A probe: the retried clear waits out the turn's
    // projection instead of racing it.
    assert!(!h.root.join("closes").exists());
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
    h.touch("ignore-close");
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
    assert!(h.root.join("closes").exists());
    let record = crate::load_session_record(&h.context, "agy-clear-prompt").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
}

#[test]
fn a_quota_error_on_the_initial_prompt_is_reported_as_submitted_with_its_reset() {
    let provider = CLEAR_PROVIDER.replace(
        "synthetic answer",
        r"\n⚠ RESOURCE_EXHAUSTED (code 429): Synthetic. Resets in 3h.\n",
    );
    let h = harness_with(&provider);
    h.start_idle("agy-clear-quota");
    h.touch("finish");
    let prompt = h.root.join("initial-prompt.txt");
    fs::write(&prompt, "synthetic prompt\n").unwrap();
    let err = clear(
        &h,
        "agy-clear-quota",
        ClearOptions {
            initial_prompt_file: Some(prompt),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code(), "agy-quota-exhausted");
    let details = err.details().expect("details");
    let resets_at: Timestamp = details["resets_at"].as_str().unwrap().parse().unwrap();
    let left = resets_at.as_second() - Timestamp::now().as_second();
    assert!((3 * 3600 - 60..=3 * 3600).contains(&left), "{resets_at}");
    // The clear is done and the prompt reached the provider.
    let receipt = &details["receipt"];
    assert_eq!(receipt["new_provider_session_id"], json!(SID2));
    assert_eq!(receipt["prompt_sent"], json!(true));
    assert_eq!(receipt["outcome"], json!("prompt-submitted"));
    assert_eq!(receipt["error_code"], json!("agy-quota-exhausted"));
    let card = format!("clear-cards/{SID2}.json");
    assert!(
        session_dir(&h.context, "agy-clear-quota")
            .join(card)
            .exists()
    );
}

#[test]
fn an_outer_timeout_records_the_option_request_it_dropped() {
    // Review F2's round-3 (a) probe, mode variant: the attempt bound drops
    // the exchange mid-wait, before its inner bound can fire. The mode
    // request the exchange wrote must still be recorded as outstanding, so
    // its late ACK is dropped instead of closing the tracker: the retry
    // confirms the fresh binding and the prompt after the late frames is
    // served by the fresh conversation.
    let provider = outer_timeout_mode_provider();
    let h = harness_with(&provider);
    h.start_idle("agy-clear-outer-timeout");
    let err = clear(&h, "agy-clear-outer-timeout", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    // The late ACK and mode update reach the bridge about a second after
    // the refusal; let them arrive before the next interaction.
    std::thread::sleep(Duration::from_secs(3));
    let record = crate::load_session_record(&h.context, "agy-clear-outer-timeout").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID,
    );
    let result = clear(&h, "agy-clear-outer-timeout", ClearOptions::default()).unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-outer-timeout").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
        None,
    )
    .expect("the bridge serves the prompt after the late frames");
    assert_eq!(confirmation.as_str(), "provider_work");
    let snapshot = crate::agy::usage::read_snapshot(&h.context, "agy-clear-outer-timeout")
        .expect("captured usage");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size),
        (SID2, 5, 100),
    );
}

#[test]
fn a_configured_model_timeout_records_the_request_it_dropped() {
    // Review F2's round-3 (a) probe, model variant: the configured model
    // makes the attempt write `session/set_config_option`, which has no
    // inner bound of its own; the fixture answers it after the attempt's
    // 5 s bound. The written-but-unanswered request must still be recorded,
    // so its late answer is dropped instead of closing the tracker, and the
    // prompt after the late frames is served with the fresh usage captured.
    let provider = configured_model_provider();
    let h = harness_with(&provider);
    let _model = nils_test_support::EnvGuard::set(&h.lock, crate::agy::MODEL_ENV, "probe-model");
    h.start_idle("agy-clear-model-timeout");
    let err = clear(&h, "agy-clear-model-timeout", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    // The retry starts while the late answer is still outstanding, so it
    // takes the next id block and its own model set answers immediately.
    let result = clear(&h, "agy-clear-model-timeout", ClearOptions::default()).unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-model-timeout").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
    // The first attempt's late model answer reaches the bridge about a
    // second after the retry confirmed; let it arrive before the prompt so
    // an unrecorded request would close the tracker first.
    std::thread::sleep(Duration::from_secs(2));
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
        None,
    )
    .expect("the bridge serves the prompt after the late frames");
    assert_eq!(confirmation.as_str(), "provider_work");
    let snapshot = crate::agy::usage::read_snapshot(&h.context, "agy-clear-model-timeout")
        .expect("captured usage");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size),
        (SID2, 5, 100),
    );
}

#[test]
fn an_update_before_the_late_answer_is_dropped_while_it_is_outstanding() {
    // Review F2's round-3 (b) probe: the refused attempt's session/new
    // answer arrives after the refusal, and before it the provider pushes a
    // usage_update for the conversation that answer will name. While the
    // answer is outstanding the conversation is unknown, so only the
    // outstanding-answer rule can drop the update; the recorded
    // conversation still serves the next prompt and the retried clear
    // confirms the fresh binding.
    let provider = update_before_late_answer_provider();
    let h = harness_with(&provider);
    h.touch("ignore-close");
    h.start_idle("agy-clear-update-first");
    let err = clear(&h, "agy-clear-update-first", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    // The update and the late answer reach the bridge after the refusal;
    // let them arrive before the next interaction.
    std::thread::sleep(Duration::from_secs(3));
    let record = crate::load_session_record(&h.context, "agy-clear-update-first").unwrap();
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
        None,
    )
    .expect("the recorded conversation still serves the prompt");
    assert_eq!(confirmation.as_str(), "provider_work");
    assert_eq!(close_targets(&h), [SID2]);
    let snapshot = crate::agy::usage::read_snapshot(&h.context, "agy-clear-update-first")
        .expect("captured usage");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size),
        (SID, 5, 100),
    );
    // As in the earlier late-frame probes: the retried clear waits out the
    // turn's projection instead of racing it.
    let result = clear(
        &h,
        "agy-clear-update-first",
        ClearOptions {
            wait_idle: Some(5),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-update-first").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
}

#[test]
fn a_retry_records_the_conversation_of_the_late_answer_it_receives() {
    // Review F2's round-3 (c) probe: the first clear is refused while its
    // session/new is unanswered; the immediate retry takes the next id
    // block and receives the late answer mid-wait. The retry must record
    // the conversation that answer names — so its later updates are dropped
    // — and free the answer's request block, then serve its own conversation
    // and the prompt after the late frames.
    let provider = retry_receives_late_answer_provider();
    let h = harness_with(&provider);
    h.start_idle("agy-clear-retry-late");
    let err = clear(&h, "agy-clear-retry-late", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    // The retry starts before the late answer arrives: the fixture answers
    // the first attempt's request during the retry's wait, then the retry's
    // own request with a conversation of its own.
    let result = clear(&h, "agy-clear-retry-late", ClearOptions::default()).unwrap();
    assert_eq!(result.new_provider_session_id, SID3);
    let record = crate::load_session_record(&h.context, "agy-clear-retry-late").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID3,
    );
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
        None,
    )
    .expect("the bridge serves the prompt after the late frames");
    assert_eq!(confirmation.as_str(), "provider_work");
    let mut targets = close_targets(&h);
    targets.sort();
    assert_eq!(targets, [SID2, SID]);
    let snapshot = crate::agy::usage::read_snapshot(&h.context, "agy-clear-retry-late")
        .expect("captured usage");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size),
        (SID3, 5, 100),
    );
}

#[test]
fn a_late_mode_answer_after_a_successful_retry_is_dropped() {
    // Review F2's round-3 table, set_mode timeout with the late frames
    // arriving after a successful retry: the retry takes the next id block
    // and consumes the late ACK inside its own mode loop through the shared
    // handler; the frames that follow the switch never reach the tracker.
    // The prompt after the late frames is served by the fresh conversation.
    let provider = outer_timeout_mode_provider();
    let h = harness_with(&provider);
    h.start_idle("agy-clear-mode-after-retry");
    let err = clear(&h, "agy-clear-mode-after-retry", ClearOptions::default()).unwrap_err();
    assert_eq!(err.code(), "agy-clear-unavailable");
    // The retry starts while the late ACK is still outstanding: the first
    // attempt's set_mode answers a second later, mid-exchange of the retry.
    let result = clear(&h, "agy-clear-mode-after-retry", ClearOptions::default()).unwrap();
    assert_eq!(result.new_provider_session_id, SID2);
    let record = crate::load_session_record(&h.context, "agy-clear-mode-after-retry").unwrap();
    assert_eq!(
        record.provider_resume.as_ref().expect("binding").session_id,
        SID2,
    );
    // Whatever of the late frames remains reaches the bridge around the
    // switch; let it arrive before the prompt.
    std::thread::sleep(Duration::from_secs(2));
    h.touch("finish");
    let confirmation = crate::agy::dispatch_prompt(
        &h.context,
        &record,
        "synthetic prompt",
        Duration::from_secs(10),
        None,
    )
    .expect("the bridge serves the prompt after the late frames");
    assert_eq!(confirmation.as_str(), "provider_work");
    let snapshot = crate::agy::usage::read_snapshot(&h.context, "agy-clear-mode-after-retry")
        .expect("captured usage");
    assert_eq!(
        (snapshot.conversation.as_str(), snapshot.used, snapshot.size),
        (SID2, 5, 100),
    );
}
