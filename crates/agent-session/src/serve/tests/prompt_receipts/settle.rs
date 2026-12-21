use super::*;
use pretty_assertions::assert_eq;

const ID: &str = "settle-claude";

struct Attempt {
    root: tempfile::TempDir,
    state: Arc<ServeState>,
    launch: String,
    transcript: PathBuf,
}

impl Attempt {
    fn new() -> Self {
        let root = tempfile::TempDir::new().unwrap();
        let launch = seed_claude_prompt_session(root.path(), ID);
        let tmux = guard_tmux(root.path(), ID);
        observe_fixture_pane(&tmux, "hs-claude-settle-claude", 1);
        let state = state(root.path(), Some(TOKEN), tmux);
        make_idle(&state.context, ID, &launch);
        let config = root.path().join("provider-config");
        let transcript = config.join("projects/project/hs-claude-settle-claude.jsonl");
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let mut record: Value = serde_json::from_slice(
            &fs::read(session_dir(&state.context, ID).join("session.json")).unwrap(),
        )
        .unwrap();
        record["runtime"]["agent_profile_provider_config_dir"] = json!(config);
        record["cwd"] = json!(root.path());
        record["provider_resume"] = json!({
            "provider":"claude","session_id":"hs-claude-settle-claude",
            "capture_method":"fixture","captured_at":"2000-01-01T00:00:00Z","resume_args":[]
        });
        fs::write(
            session_dir(&state.context, ID).join("session.json"),
            record.to_string(),
        )
        .unwrap();
        let fixture = Self {
            root,
            state,
            launch,
            transcript,
        };
        fixture.append_turn("baseline", json!("a previous user turn"));
        fixture
    }

    fn append_turn(&self, id: &str, content: Value) {
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.transcript)
            .unwrap();
        let turn = json!({
            "type":"user", "uuid":id, "sessionId":"hs-claude-settle-claude",
            "cwd": self.root.path(), "message":{"role":"user", "content":content}
        });
        writeln!(file, "{turn}").unwrap();
    }

    async fn leave_owned_paste(&self, text: &str) {
        fs::write(self.root.path().join("stuck"), "").unwrap();
        let (status, response) = call(
            router(self.state.clone()),
            post_json(
                "/sessions/settle-claude/prompt/v2",
                Some(TOKEN),
                json!({
                    "text":text,"expected_session_incarnation":self.launch,"request_id":"attempt-1"
                }),
            ),
        )
        .await;
        assert!(
            status.is_server_error() || status == StatusCode::CONFLICT,
            "{response}"
        );
        assert_eq!(
            response["error"]["details"]["receipt"]["outcome"],
            "unknown"
        );
        assert_eq!(
            fs::read_to_string(self.root.path().join("composer")).unwrap(),
            text
        );
        fs::remove_file(self.root.path().join("stuck")).unwrap();
    }

    fn calls(&self, command: &str) -> usize {
        fs::read_to_string(self.root.path().join("transport-calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
            .filter(|args| {
                if command == "Enter" {
                    args.first().is_some_and(|verb| verb == "send-keys")
                        && args.last().is_some_and(|key| key == "Enter")
                } else {
                    args.first().is_some_and(|verb| verb == command)
                }
            })
            .count()
    }

    async fn settle(&self, state: Arc<ServeState>, launch: &str) -> (StatusCode, Value) {
        call(router(state), post_json(
            &format!("/sessions/settle-claude/prompt/v2/attempt-1/settle?expected_session_incarnation={launch}"),
            Some(TOKEN), json!({}),
        )).await
    }

    async fn lookup(&self, state: Arc<ServeState>) -> Value {
        let (status, body) = call(router(state), bearer_get(&format!(
            "/sessions/settle-claude/prompt/v2/receipts/attempt-1?expected_session_incarnation={}",
            self.launch
        ))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["data"]["receipt"].clone()
    }

    fn hook_after_recovery(&self) -> tokio::task::JoinHandle<()> {
        let context = self.state.context.clone();
        let launch = self.launch.clone();
        let submitted = self.root.path().join("submitted");
        tokio::spawn(async move {
            wait_for_file(&submitted).await;
            tokio::task::spawn_blocking(move || {
                let mut event = claude_turn_started_event(&launch, "recovered", "settle-turn");
                event.provider_session_id = Some("hs-claude-settle-claude".into());
                activity::ingest_event(&context, ID, event).unwrap();
            })
            .await
            .unwrap();
        })
    }
}

#[tokio::test]
async fn settle_owned_claude_paste_enters_once_and_replay_adds_no_input() {
    let attempt = Attempt::new();
    attempt
        .leave_owned_paste("synthetic recoverable text")
        .await;
    let presses = attempt.calls("Enter");
    let hook = attempt.hook_after_recovery();
    let (status, response) = attempt.settle(attempt.state.clone(), &attempt.launch).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    hook.await.unwrap();
    assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(attempt.calls("Enter"), presses + 1);
    assert_eq!(attempt.calls("paste-buffer"), 1);
    let (_, repeated) = attempt.settle(attempt.state.clone(), &attempt.launch).await;
    assert_eq!(response, repeated);
    assert_eq!(attempt.calls("Enter"), presses + 1);
    assert_eq!(attempt.calls("paste-buffer"), 1);
}

#[tokio::test]
async fn settle_foreign_claude_draft_returns_unknown_without_input() {
    let attempt = Attempt::new();
    attempt
        .leave_owned_paste("synthetic recoverable text")
        .await;
    let presses = attempt.calls("send-keys");
    fs::write(attempt.root.path().join("composer"), "someone else's draft").unwrap();
    let (status, response) = attempt.settle(attempt.state.clone(), &attempt.launch).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"]["code"], "composer-not-empty");
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );
    assert_eq!(attempt.calls("send-keys"), presses);
    assert_eq!(attempt.calls("paste-buffer"), 1);
    assert_eq!(
        fs::read_to_string(attempt.root.path().join("composer")).unwrap(),
        "someone else's draft"
    );
}

#[tokio::test]
async fn settle_stale_incarnation_refuses_before_tmux() {
    let attempt = Attempt::new();
    let (status, response) = attempt
        .settle(attempt.state.clone(), "stale-incarnation")
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"]["code"], "session-incarnation-conflict");
    assert_eq!(attempt.calls("send-keys"), 0);
    assert_eq!(attempt.calls("paste-buffer"), 0);
}

#[tokio::test]
async fn reconcile_claude_transcript_requires_a_whole_new_user_turn() {
    let attempt = Attempt::new();
    attempt.append_turn("old-exact", json!("ok"));
    attempt.leave_owned_paste("ok").await;
    attempt.append_turn("prefix", json!("okay, now run the tests"));
    attempt.append_turn(
        "fragment",
        json!([{"type":"text","text":"ok"},{"type":"text","text":"keep going"}]),
    );
    assert_eq!(
        attempt.lookup(attempt.state.clone()).await["outcome"],
        "unknown"
    );
    attempt.append_turn("whole", json!("ok"));
    let submitted = attempt.lookup(attempt.state.clone()).await;
    assert_eq!(submitted["outcome"], "submitted");
    assert_eq!(submitted["delivery_proof"], "transcript_match");
    assert_eq!(attempt.calls("paste-buffer"), 1);
}

#[tokio::test]
async fn settle_uses_the_claim_after_serve_restart_without_a_result() {
    let attempt = Attempt::new();
    attempt.leave_owned_paste("retained synthetic text").await;
    let results: Vec<_> = fs::read_dir(session_dir(&attempt.state.context, ID))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "result"))
        .collect();
    assert_eq!(results.len(), 1);
    fs::remove_file(&results[0]).unwrap();
    let restarted = state(
        attempt.root.path(),
        Some(TOKEN),
        attempt.state.tmux_bin.clone(),
    );
    assert_eq!(
        attempt.lookup(restarted.clone()).await["outcome"],
        "unknown"
    );
    let presses = attempt.calls("Enter");
    let hook = attempt.hook_after_recovery();
    let (status, response) = attempt.settle(restarted, &attempt.launch).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    hook.await.unwrap();
    assert_eq!(response["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(attempt.calls("Enter"), presses + 1);
    assert_eq!(attempt.calls("paste-buffer"), 1);
}

#[tokio::test]
async fn settle_refuses_an_empty_claim_only_after_observed_idle() {
    let attempt = Attempt::new();
    attempt.leave_owned_paste("synthetic cleared text").await;
    let presses = attempt.calls("send-keys");
    fs::write(attempt.root.path().join("composer"), "").unwrap();
    let (_, recent) = attempt.settle(attempt.state.clone(), &attempt.launch).await;
    assert_eq!(recent["error"]["details"]["receipt"]["outcome"], "unknown");

    let dir = session_dir(&attempt.state.context, ID);
    let activity_path = dir.join("activity.json");
    let mut activity: Value = serde_json::from_slice(&fs::read(&activity_path).unwrap()).unwrap();
    activity["state"]["phase_changed_at"] = json!("2000-01-01T00:00:00Z");
    fs::write(activity_path, activity.to_string()).unwrap();
    let claim = fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .find(|file| {
            let name = file.file_name();
            let name = name.to_string_lossy();
            name.starts_with("prompt-receipt-") && name.ends_with(".json")
        })
        .unwrap();
    fs::File::open(claim.path())
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(31))
        .unwrap();
    let (status, expired) = attempt.settle(attempt.state.clone(), &attempt.launch).await;
    assert_eq!(status, StatusCode::CONFLICT, "{expired}");
    assert_eq!(expired["error"]["code"], "prompt-not-delivered");
    assert_eq!(expired["error"]["details"]["receipt"]["outcome"], "refused");
    assert_eq!(attempt.calls("send-keys"), presses);
    assert_eq!(attempt.calls("paste-buffer"), 1);
}
