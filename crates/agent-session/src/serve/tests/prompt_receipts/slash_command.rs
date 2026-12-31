use super::*;
use pretty_assertions::assert_eq;

const COMMAND: &str = "/model example";

fn command(attempt: &Attempt, id: &str, name: &str, args: &str) -> Value {
    attempt.row(id, CONVERSATION, json!(format!(
        "<command-name>/{name}</command-name>\n<command-message>{name}</command-message>\n<command-args>{args}</command-args>"
    )))
}

fn unreadable() -> Attempt {
    let attempt = Attempt::new();
    fs::write(
        attempt.root.path().join("pane-after-submit"),
        "Updating display",
    )
    .unwrap();
    attempt
}

async fn post(attempt: &Attempt, key: &str) -> (StatusCode, Value) {
    call(
        router(attempt.state.clone()),
        post_json(
            URI,
            Some(TOKEN),
            json!({
                "text":COMMAND, "expected_session_incarnation":attempt.launch,
                "request_id":key, "require_idle":false
            }),
        ),
    )
    .await
}

async fn unknown(attempt: &Attempt) {
    let (status, body) = post(attempt, "attempt-1").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
}

#[tokio::test]
async fn lookup_confirms_late_model_command() {
    let attempt = unreadable();
    attempt.append(&attempt.row("baseline", CONVERSATION, json!("previous turn")));
    unknown(&attempt).await;
    attempt.append(&command(&attempt, "command", "model", "example"));
    attempt.append(&attempt.row(
        "result",
        CONVERSATION,
        json!("<local-command-stdout>Set model to example</local-command-stdout>"),
    ));
    let receipt = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(attempt.input_calls(), (1, 1));
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
}

#[tokio::test]
async fn first_switch_confirms_during_post_without_a_prior_file() {
    let attempt = unreadable();
    assert!(!attempt.transcript.exists());
    let ((), (status, body)) = tokio::join!(
        async {
            wait_for_file(&attempt.root.path().join("submitted")).await;
            attempt.append(&command(&attempt, "first", "model", "example"));
        },
        post(&attempt, "attempt-1")
    );
    assert_eq!(attempt.input_calls(), (1, 1));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(
        body["data"]["receipt"]["delivery_proof"],
        "transcript_match"
    );
}

async fn settle_command(attempt: &Attempt) -> (StatusCode, Value) {
    let uri = format!(
        "{URI}/attempt-1/settle?expected_session_incarnation={}",
        attempt.launch
    );
    call(
        router(attempt.state.clone()),
        post_json(&uri, Some(TOKEN), json!({})),
    )
    .await
}

#[tokio::test]
async fn settlement_requires_one_exact_new_command_and_never_sends_input() {
    let attempt = unreadable();
    attempt.append(&command(&attempt, "stale", "model", "example"));
    unknown(&attempt).await;
    let (status, body) = settle_command(&attempt).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");

    let mut foreign = command(&attempt, "foreign", "model", "example");
    foreign["sessionId"] = json!("other");
    let mut typed = command(&attempt, "typed", "model", "example");
    typed["promptSource"] = json!("typed");
    let mut queue = enqueue_ok();
    queue["content"] = json!(COMMAND);
    for row in [
        command(&attempt, "name", "effort", "example"),
        command(&attempt, "args", "model", "example-extra"),
        attempt.row(
            "output",
            CONVERSATION,
            json!("<local-command-stdout>Set model to example</local-command-stdout>"),
        ),
        attempt.row("literal", CONVERSATION, json!(COMMAND)),
        foreign,
        typed,
        queue,
    ] {
        attempt.append(&row);
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            "unknown",
            "{row}"
        );
    }
    attempt.append(&command(&attempt, "fresh", "model", "example"));
    let (status, body) = settle_command(&attempt).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(
        body["data"]["receipt"]["delivery_proof"],
        "transcript_match"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn unresolved_transcript_cannot_make_old_input_fresh() {
    let attempt = unreadable();
    attempt.append(&command(&attempt, "old", "model", "example"));
    let duplicate = attempt
        .transcript
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("duplicate");
    fs::create_dir(&duplicate).unwrap();
    let other = duplicate.join(attempt.transcript.file_name().unwrap());
    fs::copy(&attempt.transcript, &other).unwrap();
    unknown(&attempt).await;
    fs::remove_file(other).unwrap();
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn several_matches_or_a_replaced_runtime_do_not_prove_delivery() {
    let attempt = unreadable();
    unknown(&attempt).await;
    attempt.append(&command(&attempt, "one", "model", "example"));
    attempt.append(&command(&attempt, "two", "model", "example"));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );

    let attempt = unreadable();
    unknown(&attempt).await;
    let mut record = load_session_record(&attempt.state.context, ID).unwrap();
    record.runtime.as_mut().unwrap().launch_id = "replacement".into();
    crate::write_session_record(&attempt.state.context, &record).unwrap();
    attempt.append(&command(&attempt, "other", "model", "example"));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
}

#[tokio::test]
async fn cleared_composer_needs_no_transcript_proof() {
    let attempt = Attempt::new();
    let (status, body) = post(&attempt, "attempt-1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert!(body["data"]["receipt"]["delivery_proof"].is_null());
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn consecutive_switches_need_distinct_rows() {
    for resolved in [false, true] {
        let attempt = unreadable();
        unknown(&attempt).await;
        if resolved {
            attempt.append(&command(&attempt, "first", "model", "example"));
            assert_eq!(
                attempt.lookup(attempt.state.clone()).await["outcome"],
                "submitted"
            );
        }
        fs::rename(
            attempt.root.path().join("submitted"),
            attempt.root.path().join("previous"),
        )
        .unwrap();
        let (_, body) = post(&attempt, "attempt-2").await;
        assert_eq!(
            body["error"]["details"]["receipt"]["outcome"], "unknown",
            "{body}"
        );
        attempt.append(&command(&attempt, "second", "model", "example"));
        let uri = format!(
            "{URI}/receipts/attempt-2?expected_session_incarnation={}",
            attempt.launch
        );
        let (_, body) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
        let expected = if resolved { "submitted" } else { "unknown" };
        assert_eq!(body["data"]["receipt"]["outcome"], expected);
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            expected
        );
        assert_eq!(attempt.input_calls(), (2, 2));
    }
}

#[tokio::test]
async fn first_file_with_an_old_command_does_not_prove_delivery() {
    let attempt = unreadable();
    unknown(&attempt).await;
    let mut old = command(&attempt, "old", "model", "example");
    old["timestamp"] = json!("2000-01-01T00:00:00Z");
    attempt.append(&old);
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
}

fn claim_file(attempt: &Attempt) -> PathBuf {
    let mut claims: Vec<PathBuf> = fs::read_dir(session_dir(&attempt.state.context, ID))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("prompt-receipt-"))
                && path.extension().is_some_and(|ext| ext == "json")
        })
        .collect();
    assert_eq!(claims.len(), 1, "{claims:?}");
    claims.remove(0)
}

#[tokio::test]
async fn a_claim_stored_before_the_command_field_replays_without_conflict() {
    let attempt = Attempt::new();
    let (status, body) = post(&attempt, "attempt-1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let receipt = body["data"]["receipt"].clone();
    assert_eq!(receipt["outcome"], "submitted");
    // Reshape the persisted claim to the pre-upgrade format without the
    // command field. Replaying the same keyed request must return the
    // stored receipt instead of a conflict, and never rewrite the claim.
    let claim = claim_file(&attempt);
    let mut stored: Value = serde_json::from_slice(&fs::read(&claim).unwrap()).unwrap();
    assert!(stored.get("claude_command").is_some(), "{stored}");
    stored.as_object_mut().unwrap().remove("claude_command");
    fs::write(&claim, stored.to_string()).unwrap();
    let (status, body) = post(&attempt, "attempt-1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"], receipt);
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn other_commands_match_the_typed_text_but_replay_requires_the_original_request() {
    let attempt = unreadable();
    attempt.append(&json!({"type":"system", "cwd":attempt.root.path(), "sessionId":CONVERSATION}));
    let send = |text: &str| {
        call(
            router(attempt.state.clone()),
            post_json(
                URI,
                Some(TOKEN),
                json!({
                    "text":text, "expected_session_incarnation":attempt.launch,
                    "request_id":"attempt-1", "require_idle":true
                }),
            ),
        )
    };
    let (_, body) = send("  /effort high").await;
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    attempt.append(&command(&attempt, "effort", "effort", "high"));
    let (status, body) = send("  /effort high").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    let (_, conflict) = send("/effort high").await;
    assert_eq!(conflict["error"]["code"], "request-id-conflict");
    assert_eq!(attempt.input_calls(), (1, 1));
}
