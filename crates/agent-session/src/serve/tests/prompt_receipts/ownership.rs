use super::*;
use pretty_assertions::assert_eq;

async fn lookup_second(attempt: &Attempt) -> Value {
    let uri = format!(
        "{URI}/receipts/attempt-2?expected_session_incarnation={}",
        attempt.launch
    );
    let (status, body) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["receipt"].clone()
}

#[tokio::test]
async fn same_text_queued_turn_cannot_confirm_a_lost_second_request() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&enqueue_ok());
    let first = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(first["delivery_proof"], "queue_sighting");

    let turn = attempt.row("queued", CONVERSATION, json!("ok"));
    let (status, body) = submit_second_with_row(&attempt, "ok", turn).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(lookup_second(&attempt).await["outcome"], "unknown");
    assert_eq!(attempt.lookup(attempt.state.clone()).await, first);
    let mut fresh = enqueue_ok();
    fresh["timestamp"] = json!("2099-01-01T00:00:03Z");
    attempt.append(&fresh);
    let second = lookup_second(&attempt).await;
    assert_eq!(second["outcome"], "submitted");
    assert_eq!(second["delivery_proof"], "queue_sighting");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn same_text_unkeyed_resend_keeps_its_turn_after_a_different_paste() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let resend = post_json(
        URI,
        Some(TOKEN),
        json!({"text":"ok", "expected_session_incarnation":attempt.launch}),
    );
    let (status, body) = call(router(attempt.state.clone()), resend).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    attempt.append(&attempt.row("unkeyed", CONVERSATION, json!("ok")));
    let mut different = enqueue_ok();
    different["content"] = json!("different");
    let (status, body) = submit_second_with_row(&attempt, "different", different).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let restarted = state(
        attempt.root.path(),
        Some(TOKEN),
        attempt.state.tmux_bin.clone(),
    );
    assert_eq!(attempt.lookup(restarted).await["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (3, 3));
}

#[tokio::test]
async fn single_queued_delivery_survives_restart_before_publication() {
    let attempt = Attempt::new();
    attempt.send_without_ack(true).await;
    let restarted = attempt.restart_without_result();
    attempt.append(&enqueue_ok());
    let receipt = attempt.lookup(restarted.clone()).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "queue_sighting");
    assert_eq!(attempt.lookup(restarted).await, receipt);
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn single_direct_delivery_after_an_unrelated_old_enqueue() {
    let attempt = Attempt::new();
    attempt.append(&enqueue_ok());
    attempt.send_without_ack(false).await;
    attempt.append(&attempt.row("direct", CONVERSATION, json!("ok")));
    let receipt = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), (1, 1));
    assert_history_binding(attempt);
}

#[tokio::test]
async fn direct_turn_already_in_a_later_unkeyed_attempts_baseline_still_binds() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&attempt.row("direct", CONVERSATION, json!("ok")));
    let later = post_json(
        URI,
        Some(TOKEN),
        json!({"text":"ok", "expected_session_incarnation":attempt.launch, "require_idle":true}),
    );
    let (status, body) = call(router(attempt.state.clone()), later).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    let receipt = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), (2, 2));
    assert_history_binding(attempt);
}

#[tokio::test]
async fn unkeyed_queue_confirmation_cannot_lend_its_turn_to_a_lost_request() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("old", CONVERSATION, json!("old")));
    let first = post_json(
        URI,
        Some(TOKEN),
        json!({"text":"ok", "expected_session_incarnation":attempt.launch}),
    );
    let ((), (status, body)) = tokio::join!(
        async {
            wait_for_file(&attempt.root.path().join("submitted")).await;
            attempt.append(&enqueue_ok());
        },
        call(router(attempt.state.clone()), first)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["delivery_proof"], "queue_sighting");
    let turn = attempt.row("queued", CONVERSATION, json!("ok"));
    let (status, body) = submit_second_with_row(&attempt, "ok", turn).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(lookup_second(&attempt).await["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn a_drained_queue_does_not_block_a_new_direct_delivery() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("old", CONVERSATION, json!("old")));
    let ((), (status, body)) = tokio::join!(
        async {
            wait_for_file(&attempt.root.path().join("submitted")).await;
            attempt.append(&enqueue_ok());
        },
        attempt.submit(attempt.state.clone(), false)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["delivery_proof"], "queue_sighting");
    attempt.append(&attempt.row("queued", CONVERSATION, json!("ok")));
    let turn = attempt.row("direct", CONVERSATION, json!("ok"));
    let (status, body) = submit_second_with_row(&attempt, "ok", turn).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let receipt = lookup_second(&attempt).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), (2, 2));
}

async fn intervening_resend(hook: bool) {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let submitted = attempt.root.path().join("submitted");
    fs::rename(&submitted, attempt.root.path().join("first-submission")).unwrap();
    let second = post_json(
        URI,
        Some(TOKEN),
        json!({"text":"ok","expected_session_incarnation":attempt.launch,"request_id":"attempt-2"}),
    );
    let ((), (status, body)) = tokio::join!(
        async {
            wait_for_file(&submitted).await;
            attempt.append(&attempt.row("second", CONVERSATION, json!("ok")));
            if hook {
                let mut event =
                    claude_turn_started_event(&attempt.launch, "second-start", "second");
                event.provider_session_id = Some(CONVERSATION.into());
                crate::activity::ingest_event(&attempt.state.context, ID, event).unwrap();
            }
        },
        call(router(attempt.state.clone()), second)
    );
    if hook {
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["receipt"]["delivery_proof"], "hook_turn");
    } else {
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    }
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    fs::rename(&submitted, attempt.root.path().join("second-submission")).unwrap();
    let third = post_json(
        URI,
        Some(TOKEN),
        json!({"text":"different text","expected_session_incarnation":attempt.launch,"request_id":"attempt-3"}),
    );
    let ((), (status, body)) = tokio::join!(
        async {
            wait_for_file(&submitted).await;
            let mut row = enqueue_ok();
            row["content"] = json!("different text");
            attempt.append(&row);
        },
        call(router(attempt.state.clone()), third)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let restarted = state(
        attempt.root.path(),
        Some(TOKEN),
        attempt.state.tmux_bin.clone(),
    );
    assert_eq!(attempt.lookup(restarted).await["outcome"], "unknown");
    let second = lookup_second(&attempt).await;
    assert_eq!(second["outcome"], "submitted");
    assert_eq!(
        second["delivery_proof"],
        if hook {
            "hook_turn"
        } else {
            "transcript_match"
        }
    );
    assert_eq!(attempt.input_calls(), (3, 3));
}

#[tokio::test]
async fn different_third_paste_preserves_the_hook_confirmed_resends_turn() {
    intervening_resend(true).await;
}

#[tokio::test]
async fn different_third_paste_keeps_the_unconfirmed_resends_turn_available_to_it() {
    intervening_resend(false).await;
}

#[tokio::test]
async fn stale_attachment_does_not_hide_a_fresh_enqueue_and_turn() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let mut earlier = enqueue_ok();
    earlier["timestamp"] = json!(jiff::Timestamp::now().to_string());
    attempt.append(&earlier);
    let stale = json!({"type":"attachment","sessionId":CONVERSATION,
        "attachment":{"type":"queued_command","timestamp":earlier["timestamp"],"prompt":"ok"}});
    let (status, body) = submit_second_with_row(&attempt, "ok", stale).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    attempt.append(&enqueue_ok());
    attempt.append(&attempt.row("second", CONVERSATION, json!("ok")));
    let second = lookup_second(&attempt).await;
    assert_eq!(second["outcome"], "submitted");
    assert_eq!(second["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn an_identical_resend_cannot_compete_for_a_turn_already_in_its_baseline() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&attempt.row("first", CONVERSATION, json!("ok")));
    let unrelated = attempt.row("other", CONVERSATION, json!("another prompt"));
    let (status, body) = submit_second_with_row(&attempt, "ok", unrelated).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let first = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(first["delivery_proof"], "transcript_match");
    assert_eq!(lookup_second(&attempt).await["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
    assert_history_binding(attempt);
}

async fn assert_late_enqueue_competes(attempt: &Attempt) {
    attempt.append(&enqueue_ok());
    let turn = attempt.row("queued", CONVERSATION, json!("ok"));
    let (status, body) = submit_second_with_row(attempt, "ok", turn).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(lookup_second(attempt).await["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn late_enqueue_competes_without_a_first_lookup() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    assert_late_enqueue_competes(&attempt).await;
}

#[tokio::test]
async fn late_enqueue_competes_without_a_first_request_id() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("old", CONVERSATION, json!("old")));
    let first = post_json(
        URI,
        Some(TOKEN),
        json!({"text":"ok", "expected_session_incarnation":attempt.launch}),
    );
    let (status, body) = call(router(attempt.state.clone()), first).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    assert_late_enqueue_competes(&attempt).await;
}

async fn confirmed_enqueue() -> Attempt {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&enqueue_ok());
    let first = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(first["delivery_proof"], "queue_sighting");
    attempt
}

async fn assert_direct_delivery(attempt: &Attempt) {
    let turn = attempt.row("direct", CONVERSATION, json!("ok"));
    let (status, body) = submit_second_with_row(attempt, "ok", turn).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    let receipt = lookup_second(attempt).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn direct_after_a_queued_command_attachment() {
    let attempt = confirmed_enqueue().await;
    attempt.append(&json!({"type":"attachment", "sessionId":CONVERSATION,
        "attachment":{"type":"queued_command", "timestamp":QUEUED_AT, "prompt":"ok"}}));
    assert_direct_delivery(&attempt).await;
}

#[tokio::test]
async fn direct_after_a_queued_turn_and_more_than_one_mib_of_output() {
    let attempt = confirmed_enqueue().await;
    attempt.append(&attempt.row("queued", CONVERSATION, json!("ok")));
    let output = json!({"type":"assistant", "sessionId":CONVERSATION,
        "message":{"role":"assistant", "content":"x".repeat(100 * 1024)}});
    for _ in 0..12 {
        attempt.append(&output);
    }
    assert_direct_delivery(&attempt).await;
}

#[tokio::test]
async fn direct_after_first_send_without_a_transcript() {
    let attempt = Attempt::new();
    let (status, body) = attempt.submit(attempt.state.clone(), false).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    attempt.append(&attempt.row("old", CONVERSATION, json!("old")));
    assert_direct_delivery(&attempt).await;
}

#[tokio::test]
async fn direct_after_unkeyed_first_send_without_a_transcript() {
    let attempt = Attempt::new();
    let first = post_json(
        URI,
        Some(TOKEN),
        json!({"text":"ok", "expected_session_incarnation":attempt.launch}),
    );
    let (status, body) = call(router(attempt.state.clone()), first).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    attempt.append(&attempt.row("old", CONVERSATION, json!("old")));
    assert_direct_delivery(&attempt).await;
}

#[tokio::test]
async fn direct_after_hook_confirmed_first_send_without_a_transcript() {
    let attempt = Attempt::new();
    let ((), (status, body)) = tokio::join!(
        async {
            wait_for_file(&attempt.root.path().join("submitted")).await;
            attempt.append(&attempt.row("first", CONVERSATION, json!("ok")));
            let mut event = claude_turn_started_event(&attempt.launch, "first-start", "first");
            event.provider_session_id = Some(CONVERSATION.into());
            crate::activity::ingest_event(&attempt.state.context, ID, event).unwrap();
        },
        attempt.submit(attempt.state.clone(), false)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["delivery_proof"], "hook_turn");
    assert_direct_delivery(&attempt).await;
}

#[tokio::test]
async fn direct_after_compaction_without_an_enqueue() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&json!({"type":"system","subtype":"compact_boundary","sessionId":CONVERSATION}));
    assert_direct_delivery(&attempt).await;
}

#[tokio::test]
async fn direct_after_oversized_row_without_an_enqueue() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&json!({"type":"assistant","sessionId":CONVERSATION,
        "message":{"role":"assistant","content":"x".repeat(256 * 1024)}}));
    assert_direct_delivery(&attempt).await;
}

#[tokio::test]
async fn late_enqueue_still_competes_when_compaction_interrupts_the_scan() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&enqueue_ok());
    attempt.append(&json!({"type":"system","subtype":"compact_boundary","sessionId":CONVERSATION}));
    let turn = attempt.row("queued", CONVERSATION, json!("ok"));
    let (status, body) = submit_second_with_row(&attempt, "ok", turn).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(lookup_second(&attempt).await["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
}
