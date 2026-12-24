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
        case " $* " in (*" -J "*) joined=1;; (*) joined=0;; esac
        {path} "$@" | awk -v joined="$joined" '
            /^❯ / {{ editing=1; row=$0; next }}
            /^─/ && editing {{
                if (row == "❯ ") row = row "\033[2mTry a suggestion\033[22m"
                # Claude draws this break even in the joined capture.
                if (sub(/^❯ Inspect the pending changes and /, "  ", row)) {{
                    print "❯ Inspect the pending changes and    "
                }}
                if (!joined && row == "  third line") {{
                    print "  third"
                    row = "  line"
                }}
                print row "                                "
                editing=0
            }}
            editing {{ print row; row="  " $0; next }}
            {{ print }}
        '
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
async fn settle_padded_dim_hint_requires_observed_idle() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    model_fenced_enter(&attempt);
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

    age_idle_dispatch(&attempt.state, ID, "claude");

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
async fn settle_unknown_slash_command_stays_unknown_after_long_idle() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("baseline", CONVERSATION, json!("a previous turn")));
    let stuck = attempt.root.path().join("stuck");
    fs::write(&stuck, "").unwrap();
    fs::write(attempt.root.path().join("retain-paste"), "").unwrap();
    let (_, first) = call(
        router(attempt.state.clone()),
        post_json(
            URI,
            Some(TOKEN),
            json!({
                "text":"/status", "expected_session_incarnation":attempt.launch,
                "request_id":"attempt-1", "require_idle":true
            }),
        ),
    )
    .await;
    assert_eq!(
        first["error"]["details"]["receipt"]["outcome"], "unknown",
        "{first}"
    );
    let composer = attempt.root.path().join("composer");
    assert_eq!(fs::read_to_string(&composer).unwrap(), "/status");
    fs::remove_file(stuck).unwrap();
    model_fenced_enter(&attempt);
    age_idle(&attempt.state, ID);
    let calls = attempt.input_calls();

    // The retained command, then the empty composer where a literal prompt
    // would be recorded as not delivered.
    for input in ["/status", ""] {
        fs::write(&composer, input).unwrap();
        let (_, response) = settle(
            attempt.state.clone(),
            "attempt-1",
            &attempt.launch,
            Some(TOKEN),
        )
        .await;
        assert_eq!(
            response["error"]["details"]["receipt"]["outcome"], "unknown",
            "{input:?}: {response}"
        );
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            "unknown"
        );
        assert_eq!(attempt.input_calls(), calls, "{input:?}");
        assert_eq!(fs::read_to_string(&composer).unwrap(), input);
    }
}

#[tokio::test]
async fn settle_shell_escape_transcript_keeps_delivery_unknown() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("baseline", CONVERSATION, json!("a previous turn")));
    let (_, original) = call(
        router(attempt.state.clone()),
        post_json(
            URI,
            Some(TOKEN),
            json!({
                "text":"!ls", "expected_session_incarnation":attempt.launch, "request_id":"attempt-1"
            }),
        ),
    )
    .await;
    assert_eq!(
        original["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
    assert_eq!(
        fs::read_to_string(attempt.root.path().join("submitted")).unwrap(),
        "!ls"
    );
    attempt.append(&attempt.row(
        "shell-input",
        CONVERSATION,
        json!("<bash-input>ls</bash-input>"),
    ));
    attempt.append(&attempt.row(
        "shell-output",
        CONVERSATION,
        json!("<bash-stdout>fixture.txt\n</bash-stdout><bash-stderr></bash-stderr>"),
    ));
    age_idle_dispatch(&attempt.state, ID, "claude");

    let (_, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"], "unknown",
        "{response}"
    );
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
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

async fn stranded_composer(text: &str) -> Attempt {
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
                "text":text, "expected_session_incarnation":attempt.launch, "request_id":"attempt-1"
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
        text
    );
    fs::remove_file(stuck).unwrap();
    model_fenced_enter(&attempt);
    attempt
}

async fn assert_recovers_once(attempt: Attempt) {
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
    assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
}

#[tokio::test]
async fn settle_owned_multiline_paste_uses_exact_logical_rows() {
    let attempt = stranded_composer("first line\n  second line\nthird line").await;
    assert_recovers_once(attempt).await;
}

const DRAWN_WRAP: &str = "Inspect the pending changes and report every issue before merging.";

#[tokio::test]
async fn settle_owned_drawn_wrap_recovers_once() {
    assert_recovers_once(stranded_composer(DRAWN_WRAP).await).await;
}

#[tokio::test]
async fn settle_edited_drawn_wrap_preserves_the_draft() {
    let attempt = stranded_composer(DRAWN_WRAP).await;
    let composer = attempt.root.path().join("composer");
    let edited = DRAWN_WRAP.replace("every issue", "every  issue");
    fs::write(&composer, &edited).unwrap();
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
    assert_eq!(fs::read_to_string(composer).unwrap(), edited);
}

#[tokio::test]
async fn settle_does_not_enter_after_the_draft_gains_internal_space() {
    let attempt = Attempt::new();
    retained_paste(&attempt).await;
    model_fenced_enter(&attempt);
    let composer = attempt.root.path().join("composer");
    fs::write(&composer, "o k").unwrap();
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
    assert_eq!(fs::read_to_string(composer).unwrap(), "o k");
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
