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
