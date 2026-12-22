use super::*;
use pretty_assertions::assert_eq;

async fn settle(
    state: Arc<ServeState>,
    key: &str,
    launch: &str,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let uri = format!("{URI}/{key}/settle?expected_session_incarnation={launch}");
    call(router(state), post_json(&uri, token, json!({}))).await
}

fn model_fenced_enter(attempt: &Attempt) {
    let tmux = &attempt.state.tmux_bin;
    let transport = tmux.with_extension("fenced-fixture");
    fs::rename(tmux, &transport).unwrap();
    let path = shell_words::quote(transport.to_str().unwrap());
    executable(
        tmux,
        &format!(
            r#"#!/bin/sh
case "$1:$*" in
    capture-pane:*)
        {path} "$@" | awk '/^❯ / {{ editing=1; print; next }} /^─/ {{ editing=0 }} {{ print (editing ? "  " : "") $0 }}'
        case " $* " in (*" -J "*) exit 0;; esac
        if [ -f {dialog} ]; then
            printf '%s\n' 'Do you want to proceed?' 'Esc to cancel'
        fi
        exit 0
        ;;
    display-message:*'#{{session_attached}}|'*) printf '%s\n' '0||$1|%1|99|0|0'; exit 0 ;;
    if-shell:*)
        [ "$2" = "-F" ] && [ "$3" = "-t" ] && [ "$4" = "%1" ] &&
        [ "$6" = "send-keys -t %1 Enter" ] || exit 2
        exec {path} send-keys -t %1 Enter
        ;;
esac
exec {path} "$@"
"#,
            dialog =
                shell_words::quote(attempt.root.path().join("settle-dialog").to_str().unwrap()),
        ),
    );
}

fn acknowledge_recovery(attempt: &Attempt) -> tokio::task::JoinHandle<()> {
    let submitted = attempt.root.path().join("submitted");
    let context = attempt.state.context.clone();
    let mut event =
        claude_turn_started_event(&attempt.launch, "recovered-prompt", "recovered-turn");
    event.provider_session_id = Some(CONVERSATION.into());
    tokio::spawn(async move {
        wait_for_file(&submitted).await;
        tokio::task::spawn_blocking(move || activity::ingest_event(&context, ID, event).unwrap())
            .await
            .unwrap();
    })
}

async fn retained_paste(attempt: &Attempt) {
    let stuck = attempt.root.path().join("stuck");
    fs::write(&stuck, "").unwrap();
    attempt.append(&attempt.row("baseline", CONVERSATION, json!("a previous turn")));
    let (_, receipt) = attempt.submit(attempt.state.clone(), false).await;
    assert_eq!(
        receipt["error"]["details"]["receipt"]["outcome"], "unknown",
        "{receipt}"
    );
    assert_eq!(attempt.input_calls().1, 1);
    fs::remove_file(stuck).unwrap();
    assert_eq!(
        fs::read_to_string(attempt.root.path().join("composer")).unwrap(),
        "ok"
    );
}

#[tokio::test]
async fn settle_owned_paste_after_restart_enters_once_without_pasting() {
    let attempt = Attempt::new();
    retained_paste(&attempt).await;
    let (enters, pastes) = attempt.input_calls();
    model_fenced_enter(&attempt);
    let restarted = attempt.restart_without_result();
    let hook = acknowledge_recovery(&attempt);
    let (left, right) = tokio::join!(
        settle(restarted.clone(), "attempt-1", &attempt.launch, Some(TOKEN)),
        settle(restarted.clone(), "attempt-1", &attempt.launch, Some(TOKEN))
    );
    assert!(
        left.0 == StatusCode::OK || right.0 == StatusCode::OK,
        "{left:?} {right:?}"
    );
    let (_, first) = if left.0 == StatusCode::OK {
        left
    } else {
        right
    };
    hook.await.unwrap();
    assert_eq!(first["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(attempt.input_calls(), (enters + 1, pastes));
    let (_, replay) = settle(restarted, "attempt-1", &attempt.launch, Some(TOKEN)).await;
    assert_eq!(replay, first);
    assert_eq!(attempt.input_calls(), (enters + 1, pastes));
}

#[tokio::test]
async fn settle_preserves_foreign_draft_and_reports_unknown() {
    let attempt = Attempt::new();
    retained_paste(&attempt).await;
    let calls = attempt.input_calls();
    let composer = attempt.root.path().join("composer");
    fs::write(&composer, "foreign draft  ").unwrap();
    let (status, body) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(body["error"]["code"], "composer-not-empty");
    assert_eq!(fs::read_to_string(composer).unwrap(), "foreign draft  ");
    assert_eq!(attempt.input_calls(), calls);
}

#[tokio::test]
async fn settle_rejects_stale_incarnation_without_input() {
    let attempt = Attempt::new();
    let (status, body) = settle(attempt.state.clone(), "attempt-1", "stale", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "session-incarnation-conflict");
    assert!(!attempt.root.path().join("transport-calls").exists());
}

#[tokio::test]
async fn settle_requires_bearer_and_valid_key() {
    let attempt = Attempt::new();
    let (status, _) = settle(attempt.state.clone(), "attempt-1", &attempt.launch, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = settle(attempt.state.clone(), "bad!", &attempt.launch, Some(TOKEN)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid-receipt-key");
    assert!(!attempt.root.path().join("transport-calls").exists());
}

#[tokio::test]
async fn settle_reserved_path_names_replay_terminal_receipts() {
    let attempt = Attempt::new();
    for key in ["receipts", "settle"] {
        let (_, prior) = call(
            router(attempt.state.clone()),
            post_json(
                URI,
                Some(TOKEN),
                json!({
                    "text":"", "request_id":key, "expected_session_incarnation":attempt.launch
                }),
            ),
        )
        .await;
        assert_eq!(
            prior["error"]["details"]["receipt"]["outcome"], "refused",
            "{prior}"
        );
        let (_, settled) = settle(attempt.state.clone(), key, &attempt.launch, Some(TOKEN)).await;
        assert_eq!(settled, prior);
        let uri = format!(
            "{URI}/receipts/{key}?expected_session_incarnation={}",
            attempt.launch
        );
        let (status, historical) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
        assert_eq!(status, StatusCode::OK, "{historical}");
        assert_eq!(
            historical["data"]["receipt"],
            prior["error"]["details"]["receipt"]
        );
    }
}

#[tokio::test]
async fn settle_empty_claude_requires_observed_idle() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let calls = attempt.input_calls();
    let (_, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );

    let dir = session_dir(&attempt.state.context, ID);
    let activity_path = dir.join("activity.json");
    let mut activity: Value = serde_json::from_slice(&fs::read(&activity_path).unwrap()).unwrap();
    activity["state"]["phase_changed_at"] = json!("2000-01-01T00:00:00Z");
    fs::write(activity_path, activity.to_string()).unwrap();
    let evidence_path = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "claude"))
        .unwrap();
    let mut evidence: Value = serde_json::from_slice(&fs::read(&evidence_path).unwrap()).unwrap();
    evidence["dispatched_at"] = json!(946684800);
    fs::write(&evidence_path, evidence.to_string()).unwrap();
    fs::File::open(evidence_path)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(946684800))
        .unwrap();

    let (status, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"]["code"], "prompt-not-delivered");
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "refused"
    );
    assert_eq!(attempt.input_calls(), calls);
}

#[tokio::test]
async fn settle_consumption_survives_restart_even_when_the_enter_is_lost() {
    let attempt = Attempt::new();
    retained_paste(&attempt).await;
    model_fenced_enter(&attempt);
    let stuck = attempt.root.path().join("stuck");
    fs::write(&stuck, "").unwrap();
    let (enters, pastes) = attempt.input_calls();
    let (_, first) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(first["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (enters + 1, pastes));

    fs::remove_file(stuck).unwrap();
    let restarted = attempt.restart_without_result();
    let (_, second) = settle(restarted, "attempt-1", &attempt.launch, Some(TOKEN)).await;
    assert_eq!(second["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (enters + 1, pastes));
}

#[tokio::test]
async fn settle_owned_multiline_paste_uses_exact_logical_rows() {
    const TEXT: &str = "first line\n  second line\nthird line";
    let attempt = Attempt::new();
    attempt.append(&attempt.row("baseline", CONVERSATION, json!("a previous turn")));
    let stuck = attempt.root.path().join("stuck");
    fs::write(&stuck, "").unwrap();
    let (_, first) = call(
        router(attempt.state.clone()),
        post_json(
            URI,
            Some(TOKEN),
            json!({
                "text":TEXT, "expected_session_incarnation":attempt.launch, "request_id":"attempt-1"
            }),
        ),
    )
    .await;
    assert_eq!(
        first["error"]["details"]["receipt"]["outcome"], "unknown",
        "{first}"
    );
    assert_eq!(
        fs::read_to_string(attempt.root.path().join("composer")).unwrap(),
        TEXT
    );
    fs::remove_file(stuck).unwrap();
    model_fenced_enter(&attempt);
    let (enters, pastes) = attempt.input_calls();
    let hook = acknowledge_recovery(&attempt);
    let (status, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    hook.await.unwrap();
    assert_eq!(attempt.input_calls(), (enters + 1, pastes));
}

#[tokio::test]
async fn settle_does_not_enter_after_the_draft_gains_trailing_space() {
    let attempt = Attempt::new();
    retained_paste(&attempt).await;
    model_fenced_enter(&attempt);
    let composer = attempt.root.path().join("composer");
    fs::write(&composer, "ok ").unwrap();
    let calls = attempt.input_calls();
    let (status, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"]["code"], "composer-not-empty");
    assert_eq!(attempt.input_calls(), calls);
    assert_eq!(fs::read_to_string(composer).unwrap(), "ok ");
}

#[tokio::test]
async fn settle_keeps_recovery_available_until_confirmation_clears() {
    let attempt = Attempt::new();
    retained_paste(&attempt).await;
    model_fenced_enter(&attempt);
    let calls = attempt.input_calls();
    let dialog = attempt.root.path().join("settle-dialog");
    fs::write(&dialog, "").unwrap();
    let (_, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), calls);

    fs::remove_file(dialog).unwrap();
    let hook = acknowledge_recovery(&attempt);
    let (status, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    hook.await.unwrap();
    assert_eq!(attempt.input_calls(), (calls.0 + 1, calls.1));
}
