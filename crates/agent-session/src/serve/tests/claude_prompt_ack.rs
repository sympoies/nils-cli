//! A prompt Claude takes into a running tool-call turn is a delivery, even
//! though the queue is empty again by the time the acknowledgement wait ends.
use super::super::*;

mod recorded_image_queue {
    include!("claude_prompt_ack/recorded_image_queue.rs");
}

const DRAINED_CLAUDE_PANE: &str = "● Ran the next tool call.
────────────────────────────────────────
❯\u{a0}
────────────────────────────────────────
  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents
";

/// Enter makes the queue visible until the test simulates the next tool call.
/// Pane captures never race a wall-clock deadline or start a clock process.
fn queue_tmux(dir: &Path, queued_pane: &str) -> PathBuf {
    let bin = minimal_tmux(dir);
    let queued = dir.join("queued-pane");
    let drained = dir.join("drained-pane");
    std::fs::write(&queued, queued_pane).unwrap();
    std::fs::write(&drained, DRAINED_CLAUDE_PANE).unwrap();
    let entered = dir.join("entered");
    let script = std::fs::read_to_string(&bin).unwrap();
    let script = script
        .replace(
            "  capture-pane) printf 'pane\\n'; exit 0 ;;",
            &format!(
                "  send-keys) case \"$*\" in *Enter*) : > '{entered}' ;; esac; exit 0 ;;\n  capture-pane) if [ -f '{entered}' ]; then cat '{queued}'; else cat '{drained}'; fi; exit 0 ;;",
                entered = entered.display(),
                queued = queued.display(),
                drained = drained.display(),
            ),
        );
    std::fs::write(&bin, script).unwrap();
    bin
}

async fn submit(
    tmp: &Path,
    id: &str,
    text: &str,
    ack_wait: Duration,
) -> (StatusCode, Value, String) {
    let launch_id = seed_claude_prompt_session(tmp, id);
    let st = state(tmp, Some(TOKEN), queue_tmux(tmp, QUEUED_CLAUDE_PANE));
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let (status, body) = response_parts(
        submit_claude_structured_prompt(&st, &record, &launch_id, Some(&launch_id), text, ack_wait)
            .await,
    )
    .await;
    std::fs::remove_file(tmp.join("entered")).unwrap();
    assert_eq!(
        crate::claude_prompt_queue_count(&record, text, &st.tmux_bin),
        Some(0)
    );
    (status, body, launch_id)
}

#[tokio::test]
async fn queued_prompt_that_leaves_the_queue_without_a_new_turn_is_submitted() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (status, body, launch_id) = submit(
        tmp.path(),
        "claude-drained",
        "Second queued message.",
        GENEROUS_ACK_WAIT,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(body["data"]["submitted"], true);
    assert_eq!(body["data"]["queued"], true);
    assert_eq!(body["data"]["delivery_proof"], "queue_sighting");
    assert_eq!(body["data"]["session_incarnation"], launch_id);
}

#[tokio::test]
async fn prompt_absent_from_the_queue_stays_unknown() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (status, body, _) = submit(
        tmp.path(),
        "claude-never-queued",
        "A prompt the queue never received",
        Duration::from_millis(1500),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "body={body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    assert!(body.pointer("/data/submitted").is_none());
}

/// A wait that ends at the first queued sighting, so it only bounds a hang.
const GENEROUS_ACK_WAIT: Duration = Duration::from_secs(30);

const TWO_QUEUED_CLAUDE_PANE: &str = "  First queued hand-off.
  Second queued hand-off.
  ctrl+x ctrl+s to send now
· Galloping… (running PreToolUse hook · 4s)
────────────────────────────────────────
❯\u{a0}Press up to edit queued messages
────────────────────────────────────────
  ⏵⏵ bypass permissions on (shift+tab to cycle) · ← for agents
";

#[tokio::test]
async fn consecutive_hand_offs_in_one_tool_call_turn_are_each_submitted() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-two-hand-offs";
    let launch_id = seed_claude_prompt_session(tmp.path(), id);
    let st = state(
        tmp.path(),
        Some(TOKEN),
        queue_tmux(tmp.path(), TWO_QUEUED_CLAUDE_PANE),
    );
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    for text in ["First queued hand-off.", "Second queued hand-off."] {
        let (status, body) = response_parts(
            submit_claude_structured_prompt(
                &st,
                &record,
                &launch_id,
                Some(&launch_id),
                text,
                GENEROUS_ACK_WAIT,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}: body={body}");
        assert_eq!(body["data"]["queued"], true, "{text}");
        assert_eq!(body["data"]["session_incarnation"], launch_id);
        // The next hand-off must start with an empty queue.
        std::fs::remove_file(tmp.path().join("entered")).unwrap();
        assert_eq!(
            crate::claude_prompt_queue_count(&record, text, &st.tmux_bin),
            Some(0)
        );
    }
}

#[tokio::test]
async fn list_form_queued_prompt_resolves_delivery_receipt() {
    let tmp = tempfile::TempDir::new().unwrap();
    let id = "claude-image-receipt";
    let launch = seed_claude_prompt_session(tmp.path(), id);
    let provider_root = tmp.path().join("provider");
    let projects = provider_root.join("projects/project");
    std::fs::create_dir_all(&projects).unwrap();
    let transcript = projects.join("provider-fixture.jsonl");
    let metadata = json!({"type":"user", "sessionId":"provider-fixture", "cwd":"/repo"});
    std::fs::write(&transcript, format!("{metadata}\n")).unwrap();
    let record_path = tmp.path().join(format!("sessions/{id}/session.json"));
    let mut persisted: Value =
        serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    persisted["runtime"]["agent_profile_provider_config_dir"] = json!(provider_root);
    persisted["provider_resume"] = json!({"provider":"claude", "session_id":"provider-fixture", "capture_method":"test", "captured_at":"2000-01-01T00:00:00Z", "resume_args":[]});
    std::fs::write(&record_path, serde_json::to_vec(&persisted).unwrap()).unwrap();
    let (tmux, entered) = empty_composer_tmux_marking_enter(tmp.path());
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let record = load_session_record(&st.context, id).unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let writer = tokio::spawn(async move {
        while !entered.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let queued = json!({"type":"attachment", "sessionId":"provider-fixture",
            "attachment":{"type":"queued_command", "commandMode":"prompt", "origin":{"kind":"human"},
                "prompt":[{"type":"text","text":"Review this image"},
                    {"type":"image","source":{"type":"base64","media_type":"image/png","data":"fixture"}}]}});
        use std::io::Write;
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(transcript)
                .unwrap(),
            "{queued}"
        )
        .unwrap();
    });
    let response = router(st.clone()).oneshot(post_json(
        &format!("/sessions/{id}/prompt/v2"), Some(TOKEN),
        json!({"text":"Review this image", "expected_session_incarnation":launch, "request_id":"image-attempt"}),
    )).await.unwrap();
    writer.await.unwrap();
    let (status, body) = response_parts(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(body["data"]["queued"], true);
    let (status, replay) = call(router(st), post_json(
        &format!("/sessions/{id}/prompt/v2"), Some(TOKEN),
        json!({"text":"Review this image", "expected_session_incarnation":launch, "request_id":"image-attempt"}),
    )).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        replay, body,
        "the delivered receipt is durable and replayable"
    );
}

mod queue_identity {
    include!("claude_prompt_ack/queue_identity.rs");
}

mod concurrent_queue {
    include!("claude_prompt_ack/concurrent_queue.rs");
}

mod busy_queue {
    include!("claude_prompt_ack/busy_queue.rs");
}
