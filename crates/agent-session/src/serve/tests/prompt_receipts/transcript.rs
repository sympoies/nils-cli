use super::*;
use pretty_assertions::assert_eq;

const ID: &str = "receipt-transcript";
const CONVERSATION: &str = "hs-claude-receipt-transcript";
const URI: &str = "/sessions/receipt-transcript/prompt/v2";

struct Attempt {
    state: Arc<ServeState>,
    root: tempfile::TempDir,
    launch: String,
    transcript: PathBuf,
}

impl Attempt {
    fn new() -> Self {
        let root = tempfile::TempDir::new().unwrap();
        let launch = seed_claude_prompt_session(root.path(), ID);
        let tmux = guard_tmux(root.path(), ID);
        observe_fixture_pane(&tmux, CONVERSATION, 1);
        let state = state(root.path(), Some(TOKEN), tmux);
        make_idle(&state.context, ID, &launch);
        let config = root.path().join("provider-config");
        let transcript = config.join(format!("projects/project/{CONVERSATION}.jsonl"));
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let path = session_dir(&state.context, ID).join("session.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["runtime"]["agent_profile_provider_config_dir"] = json!(config);
        record["cwd"] = json!(root.path());
        record["provider_resume"] = json!({
            "provider":"claude","session_id":CONVERSATION,
            "capture_method":"fixture","captured_at":"2000-01-01T00:00:00Z","resume_args":[]
        });
        fs::write(path, record.to_string()).unwrap();
        Self {
            state,
            root,
            launch,
            transcript,
        }
    }

    fn row(&self, id: &str, conversation: &str, content: Value) -> Value {
        json!({
            "type":"user", "uuid":id, "sessionId":conversation,
            "cwd":self.root.path(), "message":{"role":"user", "content":content}
        })
    }

    fn append(&self, row: &Value) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.transcript)
            .unwrap();
        writeln!(file, "{row}").unwrap();
    }

    async fn submit(&self, state: Arc<ServeState>, require_idle: bool) -> (StatusCode, Value) {
        call(
            router(state),
            post_json(
                URI,
                Some(TOKEN),
                json!({
                    "text":"ok", "expected_session_incarnation":self.launch,
                    "request_id":"attempt-1", "require_idle":require_idle
                }),
            ),
        )
        .await
    }

    async fn send_without_ack(&self, require_idle: bool) {
        self.append(&self.row("old-exact", CONVERSATION, json!("ok")));
        let (status, body) = self.submit(self.state.clone(), require_idle).await;
        assert_eq!(
            status,
            if require_idle {
                StatusCode::CONFLICT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            },
            "{body}"
        );
        assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
        assert_eq!(self.input_calls().1, 1);
    }

    async fn lookup(&self, state: Arc<ServeState>) -> Value {
        let uri = format!(
            "{URI}/receipts/attempt-1?expected_session_incarnation={}",
            self.launch
        );
        let (status, body) = call(router(state), bearer_get(&uri)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["data"]["receipt"].clone()
    }

    fn input_calls(&self) -> (usize, usize) {
        let calls = fs::read_to_string(self.root.path().join("transport-calls")).unwrap();
        let mut enters = 0;
        let mut pastes = 0;
        for args in calls
            .lines()
            .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
        {
            if args[0] == "paste-buffer" {
                pastes += 1;
            }
            if args[0] == "send-keys" && args.last().unwrap() == "Enter" {
                enters += 1;
            }
        }
        (enters, pastes)
    }

    fn restart_without_result(&self) -> Arc<ServeState> {
        let results: Vec<_> = fs::read_dir(session_dir(&self.state.context, ID))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "result"))
            .collect();
        assert_eq!(results.len(), 1);
        fs::remove_file(&results[0]).unwrap();
        state(self.root.path(), Some(TOKEN), self.state.tmux_bin.clone())
    }
}

#[tokio::test]
async fn claude_transcript_binds_only_a_whole_new_turn() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let calls = attempt.input_calls();
    attempt.append(&attempt.row("prefix", CONVERSATION, json!("okay, now run the tests")));
    attempt.append(&attempt.row(
        "fragment",
        CONVERSATION,
        json!([
            {"type":"text","text":"ok"}, {"type":"text","text":"keep going"}
        ]),
    ));
    attempt.append(&attempt.row("foreign", "another-conversation", json!("ok")));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );

    attempt.append(&attempt.row("whole", CONVERSATION, json!([{"type":"text","text":"ok"}])));
    let receipt = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert!(receipt.get("confirmation_diagnostic").is_none());
    assert_eq!(attempt.input_calls(), calls);

    assert_history_binding(attempt);
}

fn assert_history_binding(attempt: Attempt) {
    use crate::provider_history::{
        HistoryCatalog, HistoryMessageDirection, HistorySource, PromptRequestBinding, archive_root,
        stable_history_id, star_root,
    };
    let catalog = HistoryCatalog::new(
        vec![HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: attempt.root.path().join("provider-config/projects"),
        }],
        archive_root(attempt.root.path()),
        star_root(attempt.root.path()),
    )
    .with_session_state_dir(attempt.state.context.state_dir.clone());
    let page = catalog
        .messages(
            &stable_history_id("claude", None, CONVERSATION),
            None,
            20,
            HistoryMessageDirection::Forward,
        )
        .unwrap();
    let bound: Vec<_> = page
        .messages
        .iter()
        .filter(|row| row.prompt_request.is_some())
        .collect();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].text, "ok");
    assert_eq!(
        bound[0].prompt_request,
        Some(PromptRequestBinding {
            request_id: "attempt-1".into(),
            session_id: ID.into(),
            session_incarnation: attempt.launch,
        })
    );
}

#[tokio::test]
async fn claude_transcript_replay_after_restart_uses_the_guarded_claim() {
    let attempt = Attempt::new();
    attempt.send_without_ack(true).await;
    let calls = attempt.input_calls();
    let restarted = attempt.restart_without_result();
    assert_eq!(
        attempt.lookup(restarted.clone()).await["outcome"],
        "unknown"
    );
    attempt.append(&attempt.row("whole", CONVERSATION, json!("ok")));
    let (status, body) = attempt.submit(restarted.clone(), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"]["receipt"]["delivery_proof"],
        "transcript_match"
    );
    assert_eq!(attempt.lookup(restarted).await, body["data"]["receipt"]);
    assert_eq!(attempt.input_calls(), calls);
}

#[tokio::test]
async fn claude_transcript_ignores_partial_and_ambiguous_appends() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let exact = attempt.row("one", CONVERSATION, json!("ok"));
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&attempt.transcript)
        .unwrap();
    write!(file, "{exact}").unwrap();
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    writeln!(file).unwrap();
    attempt.append(&attempt.row("two", CONVERSATION, json!("ok")));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
}

#[tokio::test]
async fn claude_transcript_rejects_a_rewritten_baseline() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let original = fs::read_to_string(&attempt.transcript).unwrap();
    fs::write(
        &attempt.transcript,
        original.replace("old-exact", "rewritten"),
    )
    .unwrap();
    attempt.append(&attempt.row("whole", CONVERSATION, json!("ok")));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
}

#[tokio::test]
async fn claude_transcript_confirmation_survives_late_submit_publication() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("old-exact", CONVERSATION, json!("ok")));
    let (confirmed, (status, response)) = tokio::join!(
        async {
            wait_for_file(&attempt.root.path().join("submitted")).await;
            attempt.append(&attempt.row("whole", CONVERSATION, json!("ok")));
            attempt.lookup(attempt.state.clone()).await
        },
        attempt.submit(attempt.state.clone(), false)
    );
    assert_eq!(confirmed["delivery_proof"], "transcript_match");
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["data"]["receipt"], confirmed);
    assert_eq!(attempt.lookup(attempt.state.clone()).await, confirmed);
    assert_eq!(attempt.input_calls(), (1, 1));
}

#[path = "settle.rs"]
mod settle;

const QUEUED_AT: &str = "2099-01-01T00:00:02Z";

fn enqueue_ok() -> Value {
    json!({"type":"queue-operation","operation":"enqueue","sessionId":CONVERSATION,
        "timestamp":QUEUED_AT, "content":"ok"})
}

#[tokio::test]
async fn claude_queue_proof_used_by_a_later_send_cannot_confirm_a_lost_attempt() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let (status, body) = submit_second_with_row(&attempt, "ok", enqueue_ok()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["delivery_proof"], "queue_sighting");
    let restarted = state(
        attempt.root.path(),
        Some(TOKEN),
        attempt.state.tmux_bin.clone(),
    );
    assert_eq!(attempt.lookup(restarted).await["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn claude_queue_proof_yields_to_a_matching_user_turn_and_binds_history() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&enqueue_ok());
    attempt.append(&attempt.row("whole", CONVERSATION, json!("ok")));
    let receipt = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), (1, 1));
    assert_history_binding(attempt);
}

async fn submit_second_with_row(attempt: &Attempt, text: &str, row: Value) -> (StatusCode, Value) {
    let submitted = attempt.root.path().join("submitted");
    fs::rename(&submitted, attempt.root.path().join("first-submission")).unwrap();
    let second = post_json(
        URI,
        Some(TOKEN),
        json!({"text":text, "expected_session_incarnation":attempt.launch, "request_id":"attempt-2"}),
    );
    tokio::join!(
        async {
            wait_for_file(&submitted).await;
            attempt.append(&row);
        },
        call(router(attempt.state.clone()), second)
    )
    .1
}

#[tokio::test]
async fn a_delayed_attachment_cannot_reuse_an_enqueue_from_the_first_wait() {
    let attempt = Attempt::new();
    attempt.append(&attempt.row("old", CONVERSATION, json!("old")));
    let submitted = attempt.root.path().join("submitted");
    let ((), (status, body)) = tokio::join!(
        async {
            wait_for_file(&submitted).await;
            attempt.append(&enqueue_ok());
        },
        attempt.submit(attempt.state.clone(), false)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["delivery_proof"], "queue_sighting");
    let attachment = json!({"type":"attachment","sessionId":CONVERSATION,
        "attachment":{"type":"queued_command","timestamp":QUEUED_AT,"prompt":"ok"}});
    let (status, body) = submit_second_with_row(&attempt, "ok", attachment).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    let uri = format!(
        "{URI}/receipts/attempt-2?expected_session_incarnation={}",
        attempt.launch
    );
    let (status, body) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn exact_turn_survives_a_later_different_paste() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    attempt.append(&enqueue_ok());
    attempt.append(&attempt.row("whole", CONVERSATION, json!("ok")));
    let mut other = enqueue_ok();
    other["content"] = json!("different text");
    let (status, body) = submit_second_with_row(&attempt, "different text", other).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let receipt = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), (2, 2));
    assert_history_binding(attempt);
}

#[tokio::test]
async fn an_unreserved_enqueue_before_the_resend_cannot_confirm_it_by_attachment() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let mut enqueue = enqueue_ok();
    let timestamp = jiff::Timestamp::now().to_string();
    enqueue["timestamp"] = json!(timestamp);
    attempt.append(&enqueue);
    let attachment = json!({"type":"attachment","sessionId":CONVERSATION,
        "attachment":{"type":"queued_command","timestamp":timestamp,"prompt":"ok"}});
    let (status, body) = submit_second_with_row(&attempt, "ok", attachment).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    let uri = format!(
        "{URI}/receipts/attempt-2?expected_session_incarnation={}",
        attempt.launch
    );
    let (status, body) = call(router(attempt.state.clone()), bearer_get(&uri)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "unknown");
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn a_later_identical_paste_cannot_lend_its_turn_to_the_lost_attempt() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let (status, body) = submit_second_with_row(&attempt, "ok", enqueue_ok()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["delivery_proof"], "queue_sighting");
    attempt.append(&attempt.row("second", CONVERSATION, json!("ok")));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), (2, 2));
}

#[tokio::test]
async fn claude_transcript_confirms_when_evidence_mtime_lags_across_second_boundary() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let calls = attempt.input_calls();
    let evidence_path = fs::read_dir(session_dir(&attempt.state.context, ID))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "claude"))
        .unwrap();
    let evidence: Value = serde_json::from_slice(&fs::read(&evidence_path).unwrap()).unwrap();
    let dispatched_at = evidence["dispatched_at"].as_i64().unwrap();
    let recorded = jiff::Timestamp::from_second(dispatched_at).unwrap();
    let lagged_mtime = std::time::SystemTime::UNIX_EPOCH
        + Duration::from_secs(dispatched_at as u64)
        - Duration::from_millis(2);
    fs::File::open(&evidence_path)
        .unwrap()
        .set_modified(lagged_mtime)
        .unwrap();

    // A queue entry timestamped between the lagged mtime and the recorded
    // dispatch second must still be rejected as stale.
    let stale_queue_time = recorded
        .checked_sub(jiff::SignedDuration::from_millis(1))
        .unwrap()
        .to_string();
    attempt.append(&json!({
        "type": "queue-operation",
        "operation": "enqueue",
        "sessionId": CONVERSATION,
        "timestamp": stale_queue_time,
        "content": "ok"
    }));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );

    attempt.append(&attempt.row("whole", CONVERSATION, json!("ok")));
    let receipt = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(receipt["outcome"], "submitted");
    assert_eq!(receipt["delivery_proof"], "transcript_match");
    assert_eq!(attempt.input_calls(), calls);
}

#[tokio::test]
async fn claude_transcript_rejects_evidence_mtime_clearly_older_than_dispatch() {
    let attempt = Attempt::new();
    attempt.send_without_ack(false).await;
    let calls = attempt.input_calls();
    let evidence_path = fs::read_dir(session_dir(&attempt.state.context, ID))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "claude"))
        .unwrap();
    let evidence: Value = serde_json::from_slice(&fs::read(&evidence_path).unwrap()).unwrap();
    let dispatched_at = evidence["dispatched_at"].as_u64().unwrap();
    let old_mtime = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(dispatched_at)
        - Duration::from_millis(200);
    fs::File::open(&evidence_path)
        .unwrap()
        .set_modified(old_mtime)
        .unwrap();

    attempt.append(&attempt.row("whole", CONVERSATION, json!("ok")));
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    assert_eq!(attempt.input_calls(), calls);
}

#[path = "ownership.rs"]
mod ownership;

#[path = "shell_escape.rs"]
mod shell_escape;

#[path = "slash_command.rs"]
mod slash_command;
