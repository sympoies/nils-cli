//! A conversation switch typed in the Codex TUI of an app-server session.
use super::*;
use crate::codex_app_server::tests::record_with_runtime;
use pretty_assertions::assert_eq;

const OLD: &str = "old-thread";
const OTHER: &str = "other-thread";

struct Fixture {
    context: CliContext,
    record: SessionRecord,
    projection: ProxyProjection,
    _tmux_status: crate::tmux_probe_fixture::StatusGuard,
    _env: nils_test_support::EnvGuard,
    _lock: nils_test_support::GlobalStateLock,
    _socket_dir: nils_test_support::tempdir::ScopedTempDir,
    _tmp: tempfile::TempDir,
}

fn bound_to(record: &SessionRecord, thread_id: &str) -> Option<ProviderResume> {
    Some(ProviderResume {
        provider: "codex".into(),
        session_id: thread_id.into(),
        captured_at: "2030-01-01T00:00:00Z".into(),
        capture_method: "test".into(),
        resume_args: canonical_provider_resume_args(AgentKind::Codex, &record.cwd, thread_id)
            .unwrap(),
        extra: BTreeMap::new(),
    })
}

fn fixture() -> Fixture {
    let tmp = tempfile::TempDir::new().unwrap();
    // The ack socket is derived from the runtime socket path, so both must
    // stay short regardless of TMPDIR length. `_socket_dir` removes the
    // short-path directory when the fixture ends.
    let (socket_dir, socket) = nils_test_support::short_socket_path("server.sock");
    let context = CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let tmux = tmp.path().join("tmux");
    let lock = nils_test_support::GlobalStateLock::new();
    let env =
        nils_test_support::EnvGuard::set(&lock, "AGENT_SESSION_TMUX_BIN", tmux.to_str().unwrap());
    let status = crate::tmux_probe_fixture::install_status(
        &tmux,
        crate::tmux_probe_fixture::Status::Running,
    );
    let mut record = record_with_runtime("beta", &socket);
    record.provider_resume = bound_to(&record, OLD);
    fs::create_dir_all(crate::session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    crate::activity::activate_runtime(&context, &record).unwrap();
    bind_thread(&record, OLD).unwrap();
    Fixture {
        projection: ProxyProjection::new(context.clone(), record.clone()),
        context,
        record,
        _tmux_status: status,
        _env: env,
        _lock: lock,
        _socket_dir: socket_dir,
        _tmp: tmp,
    }
}

impl Fixture {
    async fn answer(&mut self, request: Value, result: Value) {
        self.projection.observe_client(&request);
        self.projection
            .observe_server_before_forward(&json!({"id": request["id"], "result": result}))
            .await
            .unwrap();
    }

    async fn resume(&mut self, id: u64, thread: Value) {
        self.answer(
            json!({"id": id, "method": "thread/resume", "params": {"threadId": thread["id"]}}),
            json!({"thread": thread}),
        )
        .await;
    }

    /// Codex refuses a thread that another process has open. The TUI then shows
    /// it read-only.
    async fn refused_resume(&mut self, id: u64, thread_id: &str) {
        self.projection.observe_client(
            &json!({"id": id, "method": "thread/resume", "params": {"threadId": thread_id}}),
        );
        self.projection
            .observe_server_before_forward(&json!({"id": id, "error": {
                "code": -32600, "message": "thread already has an active writer",
            }}))
            .await
            .unwrap();
    }

    fn add_owner(&self) {
        let mut owner = self.record.clone();
        owner.id = "thread-owner".into();
        owner.tmux_session = "thread-owner".into();
        owner.provider_resume = bound_to(&owner, OTHER);
        fs::create_dir_all(crate::session_dir(&self.context, &owner.id)).unwrap();
        crate::write_session_record(&self.context, &owner).unwrap();
    }

    fn assert_conflict_shown(&self) {
        let view = self.view();
        assert_eq!(
            view["conversation_switch"]["reason"],
            "conversation-live-elsewhere"
        );
        assert_eq!(
            view["conversation_switch"]["owner_session_id"],
            "thread-owner"
        );
        assert_eq!(view["provider_continuity"], Value::Null);
    }

    async fn turn(&mut self, id: u64, thread_id: &str) {
        self.answer(
            json!({"id": id, "method": "turn/start", "params": {"threadId": thread_id}}),
            json!({"turn": {"id": format!("turn-{id}")}}),
        )
        .await;
    }

    fn view(&self) -> Value {
        let record = crate::load_session_record(&self.context, &self.record.id).unwrap();
        serde_json::to_value(crate::session_view(
            &self.context,
            &record,
            Some("running".into()),
            None,
        ))
        .unwrap()
    }

    fn assert_bound(&self, thread_id: &str) {
        assert_eq!(self.view()["provider_resume"]["session_id"], thread_id);
        assert_eq!(
            fs::read_to_string(thread_attached_path(&self.record).unwrap()).unwrap(),
            projected_thread_binding(thread_id)
        );
    }

    async fn assert_healthy(mut self) {
        self.projection.finish().await;
        assert!(!crate::activity::runtime_is_unhealthy(
            &self.context,
            &self.record
        ));
    }
}

#[tokio::test]
async fn a_resume_binds_the_resumed_thread_before_the_tui_receives_the_response() {
    let mut session = fixture();
    session.turn(1, OLD).await;
    session
        .resume(
            2,
            json!({"id": OTHER, "parentThreadId": null, "ephemeral": false}),
        )
        .await;

    session.assert_bound(OTHER);
    let view = session.view();
    assert_eq!(view["conversation_switch"], Value::Null);
    let links = view["provider_continuity"]["links"].as_array().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["kind"], "clear");
    assert_eq!(links[0]["from_conversation"], OLD);
    assert_eq!(links[0]["to_conversation"], OTHER);

    session.turn(3, OTHER).await;
    session.assert_healthy().await;
}

#[tokio::test]
async fn a_new_thread_in_the_tui_is_linked() {
    let mut session = fixture();
    session
        .answer(
            json!({"id": 1, "method": "thread/start", "params": {"threadSource": "user"}}),
            json!({"thread": {"id": OTHER}}),
        )
        .await;

    session.assert_bound(OTHER);
    let links = session.view()["provider_continuity"]["links"].clone();
    assert_eq!(links[0]["kind"], "clear");
    assert_eq!(links[0]["to_conversation"], OTHER);
    session.assert_healthy().await;
}

#[tokio::test]
async fn a_thread_of_another_live_session_is_shown_and_does_not_stop_the_tui() {
    let mut session = fixture();
    session.add_owner();

    session.resume(1, json!({"id": OTHER})).await;

    session.assert_bound(OLD);
    session.assert_conflict_shown();
    // A turn that the user types there runs, and is no evidence for the bound
    // thread.
    session.turn(2, OTHER).await;
    session.resume(3, json!({"id": OLD})).await;
    assert_eq!(session.view()["conversation_switch"], Value::Null);
    session.turn(4, OLD).await;
    session.assert_healthy().await;
}

#[tokio::test]
async fn a_subagent_or_temporary_thread_never_becomes_the_conversation() {
    for thread in [
        json!({"id": OTHER, "parentThreadId": OLD}),
        json!({"id": OTHER, "ephemeral": true}),
    ] {
        let mut session = fixture();
        session.resume(1, thread).await;
        session.assert_bound(OLD);
        assert_eq!(session.view()["conversation_switch"], Value::Null);
        // A prompt that the user types there is no evidence for the bound
        // thread.
        session.turn(2, OTHER).await;
        session.turn(3, OLD).await;
        session.assert_healthy().await;
    }
}

/// Codex opens a `/side` chat with `thread/fork`.
#[tokio::test]
async fn a_side_chat_in_the_tui_never_becomes_the_conversation() {
    for thread in [
        json!({"id": OTHER, "forkedFromId": OLD, "ephemeral": true}),
        json!({"id": OTHER, "forkedFromId": OLD, "ephemeral": false, "attachedToThreadId": OLD}),
    ] {
        let mut session = fixture();
        session.turn(1, OLD).await;
        session
            .answer(
                json!({"id": 2, "method": "thread/fork", "params": {"threadId": OLD}}),
                json!({"thread": thread}),
            )
            .await;
        session.assert_bound(OLD);
        assert_eq!(session.view()["conversation_switch"], Value::Null);
        session.turn(3, OTHER).await;
        session.turn(4, OLD).await;
        session.assert_healthy().await;
    }
}

/// `rebind` binds the thread that the TUI shows. Its turns are evidence again.
#[tokio::test]
async fn a_rebind_to_an_unfollowed_thread_projects_its_turns() {
    let mut session = fixture();
    session.add_owner();
    session.resume(1, json!({"id": OTHER})).await;
    session.turn(2, OTHER).await;
    session.assert_bound(OLD);

    fs::remove_dir_all(crate::session_dir(&session.context, "thread-owner")).unwrap();
    crate::conversation::observe_native(&session.context, &session.record, OTHER).unwrap();
    session.assert_bound(OTHER);
    session.turn(3, OTHER).await;
    for message in [
        json!({"method": "error", "params": {
            "threadId": OTHER, "turnId": "turn-3", "willRetry": false,
            "error": {"message": "limit", "codexErrorInfo": "usageLimitExceeded"},
        }}),
        json!({"method": "turn/completed", "params": {
            "threadId": OTHER, "turn": {"id": "turn-3", "status": "failed"},
        }}),
    ] {
        session
            .projection
            .observe_server_before_forward(&message)
            .await
            .unwrap();
    }
    session.projection.finish().await;

    let turn = session.view()["turn_state"]["last_turn"].clone();
    assert_eq!(turn["provider_failure_kind"], "usage_exhausted");
    session.assert_healthy().await;
}

/// The TUI goes on in the thread that it showed before the failed `/resume`.
#[tokio::test]
async fn a_failed_resume_keeps_the_unfollowed_thread() {
    let mut session = fixture();
    session.add_owner();
    session.resume(1, json!({"id": OTHER})).await;

    session.refused_resume(2, "third-thread").await;

    session.assert_conflict_shown();
    session.turn(3, OTHER).await;
    session.assert_healthy().await;
}

#[tokio::test]
async fn a_refused_resume_shows_the_session_that_has_the_thread_open() {
    let mut session = fixture();
    session.refused_resume(1, OTHER).await;
    // No managed session has it open: the bound thread stays, nothing to show.
    assert_eq!(session.view()["conversation_switch"], Value::Null);

    session.add_owner();
    session.refused_resume(2, OTHER).await;
    session.assert_bound(OLD);
    session.assert_conflict_shown();

    session.resume(3, json!({"id": OLD})).await;
    assert_eq!(session.view()["conversation_switch"], Value::Null);
    session.turn(4, OLD).await;
    session.assert_healthy().await;
}

/// A lifecycle operation can hold the record lock for long. The switch must be
/// visible before that, so `restart` and `account switch` refuse.
#[tokio::test]
async fn a_switch_is_shown_while_another_operation_holds_the_record_lock() {
    let switches: [fn(&CliContext, &SessionRecord) -> bool; 2] = [
        |context, record| {
            crate::conversation::follow(context, record, OTHER)
                .is_ok_and(|switch| switch == Switch::Followed)
        },
        |context, record| crate::conversation::observe_codex_start(context, record, OTHER).is_ok(),
    ];
    for switch in switches {
        let session = fixture();
        let held =
            crate::acquire_session_record_lock(&session.context, &session.record.id).unwrap();
        let worker = std::thread::spawn({
            let (context, record) = (session.context.clone(), session.record.clone());
            move || switch(&context, &record)
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while session.view()["conversation_switch"] == Value::Null && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let shown = session.view();
        drop(held);
        assert!(worker.join().unwrap());

        assert_eq!(
            shown["conversation_switch"]["reason"],
            "conversation-rebind-required"
        );
        assert_eq!(session.view()["conversation_switch"], Value::Null);
    }
}

mod send;
