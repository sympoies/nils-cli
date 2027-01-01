use super::*;
use crate::activity::state_view::claude_quiet::fixture::hook;
use pretty_assertions::assert_eq;

fn baseline() -> Attempt {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("old", CONVERSATION, json!("previous turn")));
    attempt
}

fn input(attempt: &Attempt, id: &str, command: &str) -> Value {
    attempt.row(
        id,
        CONVERSATION,
        json!(format!("<bash-input>{command}</bash-input>")),
    )
}

async fn post(attempt: &Attempt, text: &str, key: &str) -> (StatusCode, Value) {
    call(
        router(attempt.state.clone()),
        post_json(
            URI,
            Some(TOKEN),
            json!({
                "text":text, "expected_session_incarnation":attempt.launch, "request_id":key
            }),
        ),
    )
    .await
}

async fn submit_with_input(attempt: &Attempt, command: &str, output: bool) {
    let text = format!("!{command}");
    let (appended, (status, body)) = tokio::join!(
        async {
            let path = attempt.root.path().join("submitted");
            wait_for_file(&path).await;
            attempt.append(&input(attempt, "input", command));
            if output {
                attempt.append(&attempt.row(
                    "output",
                    CONVERSATION,
                    json!("<bash-stdout>hello\n</bash-stdout><bash-stderr></bash-stderr>"),
                ));
            }
            Instant::now()
        },
        post(attempt, &text, "attempt-1")
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(appended.elapsed() < CLAUDE_STRUCTURED_PROMPT_ACK_WAIT / 2);
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(
        body["data"]["receipt"]["delivery_proof"],
        "transcript_match"
    );
    assert_eq!(
        fs::read_to_string(attempt.root.path().join("submitted")).unwrap(),
        text
    );
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn idle_post_confirms_the_exact_leading_space_once() {
    submit_with_input(&baseline(), " echo hello", true).await;
}

#[tokio::test]
async fn long_running_command_does_not_wait_for_output() {
    submit_with_input(&baseline(), "sleep 120", false).await;
}

#[tokio::test]
async fn recent_stop_needs_no_new_tool_or_turn() {
    let attempt = baseline();
    let context = &attempt.state.context;
    let record = load_session_record(context, ID).unwrap();
    hook(
        context,
        &record,
        json!({"hook_event_name":"UserPromptSubmit"}),
    );
    hook(
        context,
        &record,
        json!({"hook_event_name":"Stop","stop_hook_active":false,"background_tasks":[]}),
    );
    assert!(
        activity::state_for_view(context, &record)
            .unwrap()
            .current_turn
            .is_some()
    );
    submit_with_input(&attempt, "pwd", false).await;
}

#[tokio::test]
async fn busy_enqueue_alone_does_not_confirm_or_interrupt() {
    let attempt = baseline();
    let context = &attempt.state.context;
    let record = load_session_record(context, ID).unwrap();
    hook(
        context,
        &record,
        json!({"hook_event_name":"UserPromptSubmit"}),
    );
    let running = activity::prompt_turn_baseline(context, &record);
    let ((), (_, body)) = tokio::join!(
        async {
            wait_for_file(&attempt.root.path().join("submitted")).await;
            attempt.append(&enqueue_ok());
        },
        post(&attempt, "!ok", "attempt-1")
    );
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(activity::prompt_turn_baseline(context, &record), running);
    hook(
        context,
        &record,
        json!({"hook_event_name":"Stop","stop_hook_active":false,"background_tasks":[]}),
    );
    attempt.append(&input(&attempt, "started", "ok"));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "submitted"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn lookup_confirms_late_input_after_restart_without_keys() {
    let attempt = baseline();
    let (_, body) = post(&attempt, "!pwd", "attempt-1").await;
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    attempt.append(&input(&attempt, "late", "pwd"));
    let restarted = state(
        attempt.root.path(),
        Some(TOKEN),
        attempt.state.tmux_bin.clone(),
    );
    let receipt = attempt.lookup(restarted).await;
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(attempt.lookup(attempt.state.clone()).await, receipt);
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn only_fresh_matching_input_in_the_bound_session_proves_delivery() {
    let attempt = baseline();
    attempt.append(&input(&attempt, "before", " pwd"));
    let (_, body) = post(&attempt, "! pwd", "attempt-1").await;
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    let mut typed = input(&attempt, "literal", " pwd");
    typed["promptSource"] = json!("typed");
    for row in [
        input(&attempt, "different", " ls"),
        input(&attempt, "different-trimmed", "ls"),
        input(&attempt, "extra", " pwd "),
        attempt.row(
            "other",
            "another-conversation",
            json!("<bash-input> pwd</bash-input>"),
        ),
        attempt.row(
            "ordinary",
            CONVERSATION,
            json!("run <bash-input> pwd</bash-input>"),
        ),
        typed,
        attempt.row(
            "output",
            CONVERSATION,
            json!("<bash-stdout> pwd</bash-stdout><bash-stderr></bash-stderr>"),
        ),
        attempt.row("echo", CONVERSATION, json!("! pwd")),
    ] {
        attempt.append(&row);
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            "unknown",
            "{row}"
        );
    }
    let path = session_dir(&attempt.state.context, ID).join("session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["runtime"]["launch_id"] = json!("replacement");
    fs::write(path, record.to_string()).unwrap();
    attempt.append(&input(&attempt, "foreign", " pwd"));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn queue_and_unrelated_new_turn_cannot_prove_a_shell_reply() {
    let attempt = baseline();
    let ((), (_, body)) = tokio::join!(
        async {
            wait_for_file(&attempt.root.path().join("submitted")).await;
            let mut queue = enqueue_ok();
            queue["content"] = json!("!ok");
            attempt.append(&queue);
            let context = &attempt.state.context;
            let record = load_session_record(context, ID).unwrap();
            hook(
                context,
                &record,
                json!({"hook_event_name":"UserPromptSubmit"}),
            );
        },
        post(&attempt, "!ok", "attempt-1")
    );
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn identical_replies_each_need_their_own_input() {
    let attempt = baseline();
    submit_with_input(&attempt, "pwd", false).await;
    let (_, second) = post(&attempt, "!pwd", "attempt-2").await;
    assert_eq!(second["error"]["details"]["receipt"]["outcome"], "unknown");
    attempt.append(&input(&attempt, "next", "pwd"));
    let uri = format!(
        "{URI}/receipts/attempt-2?expected_session_incarnation={}",
        attempt.launch
    );
    let (_, body) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn one_row_in_two_open_windows_is_ambiguous_for_both() {
    let attempt = baseline();
    let (_, first) = post(&attempt, "!pwd", "attempt-1").await;
    assert_eq!(first["error"]["details"]["receipt"]["outcome"], "unknown");
    let (_, second) =
        submit_second_with_row(&attempt, "!pwd", input(&attempt, "shared", "pwd")).await;
    assert_eq!(second["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[test]
fn command_comparison_includes_bytes_past_the_display_limit() {
    use crate::provider_prompt::{receipt_transcript, row_classes::HISTORY_TEXT_CHARS};
    let attempt = baseline();
    let record = load_session_record(&attempt.state.context, ID).unwrap();
    let prefix = "x".repeat(HISTORY_TEXT_CHARS);
    let full = format!("{prefix}y");
    let baseline = receipt_transcript::Baseline::capture(&record, &format!("!{full}")).unwrap();
    attempt.append(&input(&attempt, "long", &full));
    for (text, expected) in [(format!("!{prefix}"), false), (format!("!{full}"), true)] {
        let mut observed = receipt_transcript::Observation::default();
        baseline
            .scan_into(
                &record,
                jiff::Timestamp::now(),
                None,
                |candidate| candidate == text,
                &mut observed,
            )
            .unwrap();
        assert_eq!(observed.turn.is_some(), expected);
    }
}

#[tokio::test]
async fn busy_trimmed_input_confirms_after_restart_without_more_keys() {
    for settle in [false, true] {
        let attempt = baseline();
        let context = &attempt.state.context;
        let record = load_session_record(context, ID).unwrap();
        hook(
            context,
            &record,
            json!({"hook_event_name":"UserPromptSubmit"}),
        );
        let mut queue = enqueue_ok();
        queue["content"] = json!("echo hello");
        let ((), (_, body)) = tokio::join!(
            async {
                wait_for_file(&attempt.root.path().join("submitted")).await;
                attempt.append(&queue);
            },
            post(&attempt, "! echo hello", "attempt-1")
        );
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            "unknown"
        );
        hook(
            context,
            &record,
            json!({"hook_event_name":"Stop","stop_hook_active":false,"background_tasks":[]}),
        );
        attempt.append(&input(&attempt, "started", "echo hello"));
        let restarted = state(
            attempt.root.path(),
            Some(TOKEN),
            attempt.state.tmux_bin.clone(),
        );
        let receipt = if settle {
            let uri = format!(
                "{URI}/attempt-1/settle?expected_session_incarnation={}",
                attempt.launch
            );
            let (_, body) = call(router(restarted), post_json(&uri, Some(TOKEN), json!({}))).await;
            body["data"]["receipt"].clone()
        } else {
            attempt.lookup(restarted).await
        };
        assert_eq!(receipt["outcome"], "submitted");
        assert_eq!(receipt["delivery_proof"], "transcript_match");
        assert_eq!(attempt.input_calls(), (1, 1));
    }
}

#[tokio::test]
async fn only_all_whitespace_immediately_after_bang_can_disappear() {
    let attempt = baseline();
    let (_, body) = post(&attempt, "!  echo  hello", "attempt-1").await;
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    for (id, command) in [
        ("partial", " echo  hello"),
        ("inside", "echo hello"),
        ("trailing", "echo  hello "),
    ] {
        attempt.append(&input(&attempt, id, command));
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            "unknown"
        );
    }
    attempt.append(&input(&attempt, "trimmed", "echo  hello"));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "submitted"
    );
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[tokio::test]
async fn trimmed_input_is_ambiguous_across_both_spellings_in_either_order() {
    for (first, second) in [("! pwd", "!pwd"), ("!pwd", "! pwd")] {
        let attempt = baseline();
        let (_, body) = post(&attempt, first, "attempt-1").await;
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        let (_, body) =
            submit_second_with_row(&attempt, second, input(&attempt, "shared", "pwd")).await;
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            "unknown"
        );
        assert_eq!(attempt.input_calls(), (2, 2));
    }
}

#[tokio::test]
async fn trimmed_input_cannot_ignore_unkeyed_or_raw_spaced_input() {
    for raw in [false, true] {
        let attempt = baseline();
        let (_, body) = post(&attempt, "!pwd", "attempt-1").await;
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        let context = &attempt.state.context;
        let record = load_session_record(context, ID).unwrap();
        if raw {
            crate::send::stranded::begin(context, &record, "! pwd").unwrap();
        } else {
            let resend = post_json(
                URI,
                Some(TOKEN),
                json!({
                    "text":"! pwd", "expected_session_incarnation":attempt.launch
                }),
            );
            let (_, body) = call(router(attempt.state.clone()), resend).await;
            assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
            // Replace stranded input so only the immutable unkeyed record remains.
            crate::send::stranded::begin(context, &record, "different").unwrap();
        }
        attempt.append(&input(&attempt, "shared", "pwd"));
        assert_eq!(
            attempt.lookup(attempt.state.clone()).await["outcome"],
            "unknown"
        );
    }
}

#[tokio::test]
async fn earlier_space_preserving_input_leaves_the_next_trimmed_row_available() {
    let attempt = baseline();
    submit_with_input(&attempt, " pwd", false).await;
    let (_, body) = submit_second_with_row(&attempt, "! pwd", input(&attempt, "next", "pwd")).await;
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn queued_spaced_replies_need_separate_trimmed_inputs() {
    let attempt = baseline();
    for key in ["attempt-1", "attempt-2"] {
        let (_, body) = post(&attempt, "! ok", key).await;
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        attempt.append(&enqueue_ok());
        let uri = format!(
            "{URI}/receipts/{key}?expected_session_incarnation={}",
            attempt.launch
        );
        let (_, before) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
        assert_eq!(before["data"]["receipt"]["outcome"], "unknown");
        attempt.append(&input(&attempt, key, "ok"));
        let (_, after) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
        assert_eq!(after["data"]["receipt"]["outcome"], "submitted");
    }
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn missing_transcript_does_not_hide_a_spaced_competitor() {
    let attempt = Attempt::new();
    let (_, first) = post(&attempt, "!  pwd", "attempt-1").await;
    assert_eq!(first["error"]["details"]["receipt"]["outcome"], "unknown");
    attempt.append(&attempt.row("other", CONVERSATION, json!("other")));
    let (status, second) =
        submit_second_with_row(&attempt, "! pwd", input(&attempt, "shared", "pwd")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(second["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn shared_trimmed_row_cannot_clear_an_earlier_spaced_competitor() {
    let attempt = baseline();
    let (_, first) = post(&attempt, "!pwd", "attempt-1").await;
    assert_eq!(first["error"]["details"]["receipt"]["outcome"], "unknown");
    let (_, second) =
        submit_second_with_row(&attempt, "! pwd", input(&attempt, "shared", "pwd")).await;
    assert_eq!(second["error"]["details"]["receipt"]["outcome"], "unknown");
    let (_, third) = post(&attempt, "! pwd", "attempt-3").await;
    assert_eq!(third["error"]["details"]["receipt"]["outcome"], "unknown");
    attempt.append(&input(&attempt, "preserved", " pwd"));
    let uri = format!(
        "{URI}/receipts/attempt-3?expected_session_incarnation={}",
        attempt.launch
    );
    let (_, body) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
    assert_eq!(body["data"]["receipt"]["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (3, 3));
}
