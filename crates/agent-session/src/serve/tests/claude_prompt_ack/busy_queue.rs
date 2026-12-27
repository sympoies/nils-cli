use super::*;
use pretty_assertions::assert_eq;
use std::io::Write;

const CAPTION: &str =
    "Describe the differences between these shapes and explain the changes in detail.";
const WRAPPED: &str = "[Image #4] Describe the differences between these\n  shapes and explain the changes in detail.";

fn enqueue(text: &str) -> Value {
    json!({"type":"queue-operation", "operation":"enqueue", "sessionId":"provider-fixture",
        "content":text})
}

// The pane shows the composer only until Enter. The transcript is the only
// place a submission can be observed, both at dispatch and after restart.
async fn busy_receipt(
    count: usize,
    caption: &str,
    composer: &str,
    fresh: &[Value],
    late: Option<Value>,
) {
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path();
    let id = "busy-queue";
    let launch = seed_claude_prompt_session(dir, id);
    let stale = late.as_ref().map(Value::to_string).unwrap_or_default();
    let transcript = recorded_image_queue::transcript(dir, id, &stale);
    let mut text = String::new();
    for i in 0..count {
        let image = dir.join(format!("sample-{i}.png"));
        fs::write(&image, b"sample").unwrap();
        text.push_str(&format!("\"{}\"\n", image.display()));
    }
    text.push_str(caption);
    let tmux = empty_composer_tmux(dir);
    fs::write(
        dir.join("composer"),
        format!("────────────────────\n❯ {composer}\n────────────────────\n"),
    )
    .unwrap();
    let rows = fresh
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    fs::write(dir.join("fresh"), rows).unwrap();
    let script = fs::read_to_string(&tmux).unwrap().replace(
        "  capture-pane)",
        &format!(r#"  paste-buffer) echo paste >> '{dir}/calls'; exit 0 ;;
  send-keys) case "$*" in *Enter*) echo enter >> '{dir}/calls'; cat '{dir}/fresh' >> '{path}' ;; esac; exit 0 ;;
  capture-pane) if [ "$(cat '{dir}/calls' 2>/dev/null)" = paste ]; then cat '{dir}/composer'; exit 0; fi;
"#, dir=dir.display(), path=transcript.display()),
    );
    fs::write(&tmux, script).unwrap();
    let st = state(dir, Some(TOKEN), tmux.clone());
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let mut start = claude_turn_started_event(&launch, "seed-start", "running-turn");
    start.provider_session_id = Some("provider-fixture".into());
    crate::activity::ingest_event(&st.context, id, start).unwrap();
    let uri = format!("/sessions/{id}/prompt/v2");
    let request = || {
        post_json(
            &uri,
            Some(TOKEN),
            json!({
                "text":text, "expected_session_incarnation":launch, "request_id":"busy-attempt"
            }),
        )
    };
    let (status, body) = call(router(st), request()).await;
    assert_eq!(
        fs::read_to_string(dir.join("calls")).unwrap(),
        "paste\nenter\n",
        "{body}"
    );
    let restarted = state(dir, Some(TOKEN), tmux);
    if let Some(row) = late {
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        let lookup = || {
            Request::builder()
                .uri(format!(
                    "{uri}/receipts/busy-attempt?expected_session_incarnation={launch}"
                ))
                .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap()
        };
        let (status, body) = call(router(restarted.clone()), lookup()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"]["receipt"]["outcome"], "unknown");
        writeln!(
            fs::OpenOptions::new()
                .append(true)
                .open(transcript)
                .unwrap(),
            "{row}"
        )
        .unwrap();
        let (status, body) = call(router(restarted.clone()), lookup()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"]["receipt"]["outcome"], "submitted", "{body}");
        assert_eq!(body["data"]["receipt"]["delivery_proof"], "queue_sighting");
    } else {
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
        assert_eq!(body["data"]["receipt"]["delivery_proof"], "queue_sighting");
        assert_eq!(body["data"]["queued"], true);
    }
    let (status, replay) = call(router(restarted), request()).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["data"]["queued"], true);
    assert_eq!(
        fs::read_to_string(dir.join("calls")).unwrap(),
        "paste\nenter\n"
    );
}

#[tokio::test]
async fn wrapped_image_caption_is_proven_by_the_fresh_enqueue() {
    busy_receipt(
        1,
        CAPTION,
        WRAPPED,
        &[enqueue(&format!("[Image #4] {CAPTION}"))],
        None,
    )
    .await;
}

#[tokio::test]
async fn collapsed_multiline_caption_requires_the_full_queued_text() {
    busy_receipt(
        2,
        "first\nsecond\nthird",
        "[Image #4][Image #5] [Pasted text #6 +2 lines]",
        &[enqueue("[Image #4] [Image #5]\nfirst\nsecond\nthird")],
        None,
    )
    .await;
}

#[tokio::test]
async fn only_the_late_exact_image_attachment_resolves_the_receipt() {
    let caption = "compare both\nkeep  spacing";
    let attachment = json!({"type":"attachment","sessionId":"provider-fixture",
        "attachment":{"type":"queued_command","commandMode":"prompt","origin":{"kind":"human"},
            "prompt":[{"type":"text","text":format!("[Image #4][Image #5] {caption}")},
                {"type":"image"},{"type":"image"}]}});
    busy_receipt(
        2,
        caption,
        "[Image #4][Image #5] compare both\n  keep  spacing",
        &[
            enqueue(&format!("[Image #4] {caption}")),
            enqueue(&format!("[Image #4][Image #5][Image #6] {caption}")),
            enqueue(&format!("[Image #4][Image #6] {caption}")),
            enqueue(&format!("[Image #4] other [Image #5] {caption}")),
            enqueue("[Image #4][Image #5] compare both"),
            enqueue("[Image #4][Image #5] compare both\nkeep spacing"),
            enqueue(&format!("[Image #4][Image #5] {caption}!")),
        ],
        Some(attachment),
    )
    .await;
}

mod paste {
    include!("busy_paste.rs");
}
