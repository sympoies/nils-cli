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
        # Rows Claude drew, shown while the draft is still in the composer.
        if [ -f {drawn} ] && [ -s {composer} ]; then cat {drawn}; exit 0; fi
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
            drawn = shell_words::quote(attempt.root.path().join("drawn").to_str().unwrap()),
            composer = shell_words::quote(attempt.root.path().join("composer").to_str().unwrap()),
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
async fn settle_shell_escape_transcript_confirms_delivery_without_keys() {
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
    let receipt = &response["data"]["receipt"];
    assert_eq!(receipt["outcome"], "submitted", "{response}");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(&attempt.lookup(attempt.state.clone()).await, receipt);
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
async fn settle_owned_drawn_wrap_stays_unknown() {
    let attempt = stranded_composer(DRAWN_WRAP).await;
    let calls = attempt.input_calls();
    let (_, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        response["error"]["code"], "structured-prompt-outcome-unknown",
        "{response}"
    );
    assert_eq!(attempt.input_calls(), calls);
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

/// Show these composer rows in a pane of this width, the same in both captures,
/// while the draft stays.
fn draw(attempt: &Attempt, columns: usize, rows: &[impl AsRef<str>]) {
    let rule = "─".repeat(columns);
    let rows: Vec<&str> = rows.iter().map(AsRef::as_ref).collect();
    let pane = format!("{rule}\n{}\n{rule}\n", rows.join("\n"));
    fs::write(attempt.root.path().join("drawn"), pane).unwrap();
}

/// A wrapped draft whose words are the prompt's: a person may have broken a
/// row, so settlement sends no key and does not call the draft someone else's.
async fn assert_wrapped_draft_stays_unknown(text: &str, columns: usize, rows: &[impl AsRef<str>]) {
    assert_drawn_rows_get_no_keys(text, columns, rows, "structured-prompt-outcome-unknown").await;
}

/// Settlement leaves this drawn draft alone and answers with `code`.
async fn assert_drawn_rows_get_no_keys(
    text: &str,
    columns: usize,
    rows: &[impl AsRef<str>],
    code: &str,
) {
    let attempt = stranded_composer(text).await;
    draw(&attempt, columns, rows);
    let calls = attempt.input_calls();
    let (_, response) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(response["error"]["code"], code, "{response}");
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), calls);
}

/// One long Chinese draft whose full rows, in a 40-column pane, hide every kind
/// of break: none, a space, a newline, a blank line and a newline before an
/// indented line.
fn long_chinese_draft() -> (String, Vec<String>) {
    const LINE: &str = "春夏秋冬東西南北天地日月山川河海星辰";
    const BREAKS: [&str; 10] = ["", "", " ", "", "\n", "", "\n\n", "\n    ", "", "\n\n  "];
    let mut text = LINE.to_owned();
    let mut rows = vec![format!("❯ {LINE}")];
    for index in 0..44 {
        let hidden = BREAKS[index % BREAKS.len()];
        // Spaces after a newline indent the next row, which holds less.
        let indent = hidden.rsplit_once('\n').map_or("", |(_, indent)| indent);
        let line: String = LINE.chars().take(18 - indent.len() / 2).collect();
        if hidden.starts_with("\n\n") {
            rows.push("  ".to_owned());
        }
        text.push_str(hidden);
        text.push_str(&line);
        rows.push(format!("  {indent}{line}  "));
    }
    (text, rows)
}

#[tokio::test]
async fn settle_owned_unspaced_drawn_wrap_stays_unknown() {
    let captures: Value = serde_json::from_str(include_str!(
        "../../../../tests/guarded_send/wrapped-provider-captures.json"
    ))
    .unwrap();
    let native = captures["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["case"] == "claude cjk")
        .unwrap();
    let rows: Vec<&str> = native["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row.as_str().unwrap())
        .collect();
    assert_wrapped_draft_stays_unknown(native["text"].as_str().unwrap(), 80, &rows).await;
}

#[tokio::test]
async fn settle_owned_native_ascii_wrap_stays_unknown() {
    let native: Value = serde_json::from_str(include_str!(
        "../../../../tests/guarded_send/claude-ascii-wrap.json"
    ))
    .unwrap();
    let rows: Vec<&str> = native["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row.as_str().unwrap())
        .collect();
    // A prompt's own final space cannot be told apart from pane padding.
    let text = native["text"].as_str().unwrap().trim_end();
    assert_wrapped_draft_stays_unknown(text, 80, &rows).await;
}

#[tokio::test]
async fn settle_owned_newline_and_drawn_wrap_stays_unknown() {
    assert_wrapped_draft_stays_unknown(
        &format!("Review summary\n{DRAWN_WRAP}"),
        40,
        &[
            "❯ Review summary",
            "  Inspect the pending changes and    ",
            "  report every issue before merging.    ",
        ],
    )
    .await;
}

#[tokio::test]
async fn settle_owned_long_chinese_draft_stays_unknown() {
    let (text, rows) = long_chinese_draft();
    assert_wrapped_draft_stays_unknown(&text, 40, &rows).await;
}

#[tokio::test]
async fn settle_edited_long_chinese_draft_preserves_it() {
    let (text, mut rows) = long_chinese_draft();
    rows[20] = rows[20].replacen('夏', "冬", 1);
    assert_drawn_rows_get_no_keys(&text, 40, &rows, "composer-not-empty").await;
}

#[tokio::test]
async fn settle_owned_blank_line_draft_stays_unknown() {
    assert_wrapped_draft_stays_unknown(
        "第一段。\n\n第二段。",
        40,
        &["❯ 第一段。", "  ", "  第二段。"],
    )
    .await;
}

#[tokio::test]
async fn settle_drawn_draft_recorded_without_a_layout_stays_unknown() {
    let attempt = stranded_composer("甲乙丙丁戊己庚辛").await;
    let evidence = fs::read_dir(session_dir(&attempt.state.context, ID))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "claude"))
        .unwrap();
    // As an earlier daemon wrote it.
    let mut record: Value = serde_json::from_slice(&fs::read(&evidence).unwrap()).unwrap();
    assert!(record.as_object_mut().unwrap().remove("layout").is_some());
    fs::write(&evidence, serde_json::to_vec(&record).unwrap()).unwrap();
    draw(&attempt, 12, &["❯ 甲乙丙丁", "  戊己庚辛"]);
    let calls = attempt.input_calls();
    for _ in 0..2 {
        let (status, response) = settle(
            attempt.state.clone(),
            "attempt-1",
            &attempt.launch,
            Some(TOKEN),
        )
        .await;
        assert_eq!(
            response["error"]["code"], "structured-prompt-outcome-unknown",
            "{status} {response}"
        );
    }
    assert_eq!(attempt.input_calls(), calls);
}

#[tokio::test]
async fn settle_drawn_draft_beyond_the_limit_stays_unknown() {
    let text = "字".repeat(4097);
    let mut rows: Vec<String> = text
        .chars()
        .collect::<Vec<_>>()
        .chunks(38)
        .map(|row| format!("  {}", row.iter().collect::<String>()))
        .collect();
    rows[0].replace_range(..2, "❯ ");
    assert_drawn_rows_get_no_keys(&text, 80, &rows, "structured-prompt-outcome-unknown").await;
}

#[tokio::test]
async fn settle_paste_placeholder_is_not_called_a_foreign_draft() {
    assert_drawn_rows_get_no_keys(
        DRAWN_WRAP,
        80,
        &["❯ [Pasted text #1 +12 lines]"],
        "structured-prompt-outcome-unknown",
    )
    .await;
}

/// Rows with the prompt's words but a row break the prompt does not have.
async fn assert_rows_stay_unknown(cases: &[(&str, usize, &[&str])]) {
    for (text, columns, rows) in cases {
        assert_drawn_rows_get_no_keys(text, *columns, rows, "structured-prompt-outcome-unknown")
            .await;
    }
}

#[tokio::test]
async fn settle_added_row_breaks_get_no_keys() {
    let filled = "x".repeat(72);
    assert_rows_stay_unknown(&[
        (
            &format!("{filled} unsigned builds today."),
            80,
            &[&format!("❯ {filled} uns"), "  igned builds today."],
        ),
        ("ok", 80, &["❯ ok", "  "]),
        ("ok", 80, &["❯ o", "  k"]),
        ("first\nsecond", 80, &["❯ first", "  ", "  second"]),
        (
            DRAWN_WRAP,
            80,
            &[
                "❯ Inspect the pending changes and",
                "  ",
                "  report every issue before merging.",
            ],
        ),
        (
            DRAWN_WRAP,
            80,
            &[
                "❯ Inspect",
                "  the pending changes and report every issue before merging.",
            ],
        ),
    ])
    .await;
}

/// Edits at the edges of a row, and rows drawn for a narrower pane.
#[tokio::test]
async fn settle_edited_row_edges_get_no_keys() {
    let wrapped: &[&str] = &[
        "❯ Inspect the pending changes and",
        "  report every issue before merging.",
    ];
    let long = format!("see {}", "x".repeat(100));
    let full = format!("  {}", "x".repeat(36));
    let split: &[&str] = &["❯ see", &full, &full, &format!("  {}", "x".repeat(28))];
    assert_rows_stay_unknown(&[
        // A newline before a word that runs over rows.
        (&long, 40, split),
        // A removed blank line and a removed indent.
        ("first\n\nsecond", 80, &["❯ first", "  second"]),
        ("first\n  second", 80, &["❯ first", "  second"]),
        // A space added at the start of a row that was not full.
        (
            DRAWN_WRAP,
            40,
            &[
                "❯ Inspect the pending changes and",
                "   report every issue before merging.",
            ],
        ),
        // Two spaces at a wrap cannot be counted.
        (
            "Inspect the pending changes and  report every issue before merging.",
            40,
            wrapped,
        ),
        // The pane is wider than the one that drew these rows.
        (DRAWN_WRAP, 80, wrapped),
    ])
    .await;
}

#[tokio::test]
async fn settle_owned_word_longer_than_a_row_stays_unknown() {
    assert_wrapped_draft_stays_unknown(
        &format!("see {}", "x".repeat(100)),
        40,
        &[
            format!("❯ see {}", "x".repeat(32)),
            format!("  {}", "x".repeat(36)),
            format!("  {}", "x".repeat(32)),
        ],
    )
    .await;
}

/// A row the terminal wrapped joins wider than the pane. A newline typed after
/// it, at a space or inside a word, gets no key.
#[tokio::test]
async fn settle_break_after_a_row_wider_than_the_pane_gets_no_keys() {
    let row = "a".repeat(37);
    let wide: &str = &format!("❯ {row}");
    assert_rows_stay_unknown(&[
        (&format!("{row} tail"), 40, &[wide, "  tail"]),
        (&format!("{row}tail"), 40, &[wide, "  tail"]),
    ])
    .await;
}

/// The same wide row left as the prompt wrote it reads literally.
#[tokio::test]
async fn settle_untouched_line_wider_than_the_pane_recovers_once() {
    let text = format!("{} tail", "a".repeat(37));
    let attempt = stranded_composer(&text).await;
    draw(&attempt, 40, &[format!("❯ {text}")]);
    assert_recovers_once(attempt).await;
}

#[tokio::test]
async fn settle_finishes_after_the_client_disconnects() {
    let attempt = Attempt::new();
    retained_paste(&attempt).await;
    model_fenced_enter(&attempt);
    let (enters, pastes) = attempt.input_calls();
    let (state, launch) = (attempt.state.clone(), attempt.launch.clone());
    let client =
        tokio::spawn(async move { settle(state, "attempt-1", &launch, Some(TOKEN)).await });
    // The recovery Enter is out and settlement still awaits its acknowledgement.
    wait_for_file(&attempt.root.path().join("submitted")).await;
    client.abort();
    assert!(client.await.unwrap_err().is_cancelled());

    acknowledge_recovery(&attempt).await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while attempt.lookup(attempt.state.clone()).await["outcome"] != "submitted" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the detached settlement stores its result");
    let (status, later) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{later}");
    assert_eq!(later["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(attempt.input_calls(), (enters + 1, pastes));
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

#[tokio::test]
async fn settle_shell_escape_never_recovers_a_stranded_draft_with_enter() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("old", CONVERSATION, json!("previous turn")));
    let stuck = attempt.root.path().join("stuck");
    fs::write(&stuck, "").unwrap();
    let (_, body) = call(
        router(attempt.state.clone()),
        post_json(URI, Some(TOKEN), json!({
            "text":"!pwd", "expected_session_incarnation":attempt.launch, "request_id":"attempt-1"
        })),
    ).await;
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    let calls = attempt.input_calls();
    model_fenced_enter(&attempt);
    let (_, settled) = settle(
        attempt.state.clone(),
        "attempt-1",
        &attempt.launch,
        Some(TOKEN),
    )
    .await;
    assert_eq!(settled["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), calls);
}
