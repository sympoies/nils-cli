use super::*;
use crate::codex_app_server::tests::control_fixture;
use futures_util::{SinkExt, StreamExt};
use pretty_assertions::assert_eq;

const THREAD: &str = "interrupt-thread";
const TURN: &str = "active-turn";
const URI: &str = "/sessions/interrupt/interrupt";

#[derive(Clone, Copy)]
enum TurnScenario {
    Interrupted,
    Readback,
    Newer,
    NewerProgress,
    ProjectionError,
    Attention(&'static str),
    Rebound,
    Unknown,
    CompletedRace,
    Failed,
    FailedIdle,
    FailedReadback,
    EmbeddedFailure,
    OtherTurnError,
    Idle,
    FreshIdle,
    Unsupported,
}

impl TurnScenario {
    fn outcome(self) -> Option<&'static str> {
        match self {
            Self::Interrupted
            | Self::Readback
            | Self::Newer
            | Self::NewerProgress
            | Self::ProjectionError
            | Self::Rebound
            | Self::Attention(_) => Some("interrupted"),
            Self::CompletedRace => Some("completed"),
            Self::Failed | Self::FailedReadback => Some("failed"),
            Self::Idle
            | Self::FreshIdle
            | Self::FailedIdle
            | Self::EmbeddedFailure
            | Self::OtherTurnError => Some("no_active_turn"),
            Self::Unsupported | Self::Unknown => None,
        }
    }
}

fn interrupt_round_trip(scenario: TurnScenario) {
    control_fixture::run_short(async |root| exercise_interrupt_round_trip(root, scenario).await);
}

async fn exercise_interrupt_round_trip(root: &Path, scenario: TurnScenario) {
    let launch = seed_codex_app_server_session(root, "interrupt");
    let state = state(root, Some(TOKEN), minimal_tmux(root));
    let record = load_session_record(&state.context, "interrupt").unwrap();
    let id = record.id.clone();
    codex_app_server::replace_thread_binding(&record, THREAD).unwrap();
    activity::activate_runtime(&state.context, &record).unwrap();
    if matches!(
        scenario,
        TurnScenario::FailedIdle | TurnScenario::FailedReadback
    ) {
        auto_resume::set_enabled(&state.context, &id, true, "2030-01-01T00:00:00Z").unwrap();
    }
    let listener = tokio::net::UnixListener::bind(root.join("interrupt.sock")).unwrap();
    let context = state.context.clone();
    let runtime = launch.clone();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let mut queried = false;
        let mut interrupted = false;
        let mut failed_snapshot_sent = false;
        while let Some(Ok(ClientMessage::Text(text))) = socket.next().await {
            let request: Value = serde_json::from_str(&text).unwrap();
            let Some(id) = request.get("id") else {
                continue;
            };
            let mut response = json!({"id": id});
            response["result"] = match request["method"].as_str().unwrap() {
                "initialize" | "thread/resume" => json!({}),
                "thread/loaded/list" => json!({"data": [THREAD]}),
                "account/rateLimits/read" => json!({"rateLimits": {}}),
                "thread/read" => {
                    assert!(matches!(scenario, TurnScenario::FreshIdle) && queried);
                    json!({"thread": {"id": THREAD, "status": {"type": "idle"}}})
                }
                "thread/turns/list" if failed_snapshot_sent => {
                    // Drain the late completion without supplying another terminal snapshot.
                    assert_eq!(request["params"]["threadId"], THREAD);
                    assert_eq!(request["params"]["limit"], 1);
                    socket
                        .send(completion(THREAD, TURN, "failed"))
                        .await
                        .unwrap();
                    json!({"data": []})
                }
                "thread/turns/list" => {
                    assert_eq!(request["params"]["threadId"], THREAD);
                    assert_eq!(request["params"]["limit"], 1);
                    if matches!(scenario, TurnScenario::FreshIdle) {
                        assert!(!queried);
                        queried = true;
                        let message = format!(
                            "thread {THREAD} is not materialized yet; thread/turns/list is unavailable before first user message"
                        );
                        let error = json!({"id":id, "error":{"code":-32600,"message":message}});
                        socket
                            .send(ClientMessage::Text(error.to_string().into()))
                            .await
                            .unwrap();
                        continue;
                    }
                    let status = if matches!(
                        scenario,
                        TurnScenario::FailedIdle
                            | TurnScenario::EmbeddedFailure
                            | TurnScenario::OtherTurnError
                    ) || (matches!(scenario, TurnScenario::FailedReadback)
                        && interrupted)
                    {
                        failed_snapshot_sent = true;
                        let turn = if matches!(scenario, TurnScenario::OtherTurnError) {
                            "other-turn"
                        } else {
                            TURN
                        };
                        let error = json!({"method":"error","params":{
                            "threadId":THREAD, "turnId":turn, "willRetry":false,
                            "error":{"codexErrorInfo":"usageLimitExceeded"}
                        }});
                        socket
                            .send(ClientMessage::Text(error.to_string().into()))
                            .await
                            .unwrap();
                        "failed"
                    } else if queried {
                        assert!(interrupted);
                        match scenario {
                            TurnScenario::CompletedRace => "completed",
                            TurnScenario::Readback | TurnScenario::ProjectionError => "interrupted",
                            TurnScenario::NewerProgress => {
                                let event = serde_json::from_value(json!({
                                    "schema_version": activity::TURN_EVENT_VERSION,
                                    "event_id": "progress", "runtime_id": runtime, "provider": "codex",
                                    "provider_session_id": THREAD, "provider_turn_id": "newer-turn",
                                    "kind": "progress", "confidence": "observed"
                                })).unwrap();
                                activity::ingest_event(&context, "interrupt", event).unwrap();
                                "interrupted"
                            }
                            TurnScenario::Newer => {
                                activity::ingest_codex_app_server_start(
                                    &context,
                                    "interrupt",
                                    &runtime,
                                    THREAD,
                                    "newer-turn",
                                )
                                .unwrap();
                                "interrupted"
                            }
                            TurnScenario::Rebound => {
                                let record = load_session_record(&context, "interrupt").unwrap();
                                codex_app_server::replace_thread_binding(&record, "other-thread")
                                    .unwrap();
                                "interrupted"
                            }
                            TurnScenario::Attention(kind) => {
                                let event = serde_json::from_value(json!({
                                    "schema_version": activity::TURN_EVENT_VERSION,
                                    "event_id": "question", "runtime_id": runtime, "provider": "codex",
                                    "provider_session_id": THREAD, "provider_turn_id": TURN,
                                    "kind": "attention_requested", "attention_kind": kind,
                                    "attention_id": "question", "confidence": "observed"
                                })).unwrap();
                                activity::ingest_event(&context, "interrupt", event).unwrap();
                                "interrupted"
                            }
                            TurnScenario::Unknown => {
                                socket.close(None).await.unwrap();
                                break;
                            }
                            TurnScenario::Interrupted => "inProgress",
                            _ => panic!("unexpected second turn query"),
                        }
                    } else if matches!(scenario, TurnScenario::Idle) {
                        "completed"
                    } else {
                        "inProgress"
                    };
                    queried = true;
                    let mut turn = json!({"id": TURN, "status": status});
                    if matches!(scenario, TurnScenario::EmbeddedFailure) {
                        turn["error"] = json!({"codexErrorInfo":"serverOverloaded"});
                    }
                    json!({"data": [turn]})
                }
                "turn/interrupt" => {
                    assert!(queried && !interrupted);
                    assert!(!matches!(
                        scenario,
                        TurnScenario::Idle
                            | TurnScenario::FreshIdle
                            | TurnScenario::FailedIdle
                            | TurnScenario::EmbeddedFailure
                            | TurnScenario::OtherTurnError
                    ));
                    assert_eq!(
                        request["params"],
                        json!({"threadId": THREAD, "turnId": TURN})
                    );
                    interrupted = true;
                    if matches!(scenario, TurnScenario::CompletedRace) {
                        response = json!({"id":id,"error":{"code":-32600,"message":"no active turn to interrupt"}});
                        socket
                            .send(ClientMessage::Text(response.to_string().into()))
                            .await
                            .unwrap();
                        continue;
                    }
                    if matches!(scenario, TurnScenario::Unsupported) {
                        response =
                            json!({"id":id,"error":{"code":-32601,"message":"Method not found"}});
                        socket
                            .send(ClientMessage::Text(response.to_string().into()))
                            .await
                            .unwrap();
                        continue;
                    }
                    if matches!(scenario, TurnScenario::ProjectionError) {
                        let dir = crate::session_dir(&context, "interrupt");
                        std::fs::rename(dir.join("activity.json"), dir.join("preserved.json"))
                            .unwrap();
                        socket
                            .send(completion(THREAD, TURN, "interrupted"))
                            .await
                            .unwrap();
                    }
                    if matches!(scenario, TurnScenario::Failed) {
                        socket
                            .send(completion(THREAD, TURN, "failed"))
                            .await
                            .unwrap();
                    }
                    json!({})
                }
                method => panic!("unexpected fake Codex request: {method}"),
            };
            if socket
                .send(ClientMessage::Text(response.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
            if matches!(scenario, TurnScenario::Readback)
                && interrupted
                && request["method"] == "thread/turns/list"
            {
                socket
                    .send(completion(THREAD, TURN, "interrupted"))
                    .await
                    .unwrap();
            }
            if matches!(scenario, TurnScenario::Interrupted)
                && interrupted
                && request["method"] == "thread/turns/list"
            {
                // An empty acknowledgment and even a stale readback precede
                // completion. Ignore both wrong-thread and wrong-turn events.
                socket
                    .send(completion("other-thread", TURN, "completed"))
                    .await
                    .unwrap();
                socket
                    .send(completion(THREAD, "other-turn", "completed"))
                    .await
                    .unwrap();
                socket
                    .send(completion(THREAD, TURN, "interrupted"))
                    .await
                    .unwrap();
            }
        }
        (queried, interrupted)
    });
    let (handle, commands, ready) = codex_app_server::starting_control_channel();
    let control = tokio::spawn(codex_app_server::run_control(
        state.context.clone(),
        record,
        commands,
        ready,
    ));
    handle.wait_ready(Duration::from_secs(5)).await.unwrap();
    state.codex_controls.lock().unwrap().insert(
        "interrupt".into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    let body = json!({"expected_session_incarnation": launch});
    let app = router(state.clone());
    let (status, _) = call(app.clone(), post_json(URI, None, body.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        app.clone(),
        post_json(
            URI,
            Some(TOKEN),
            json!({"expected_session_incarnation": "old-launch"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // The proxy holds this gate while a TUI turn/start is in flight.
    let gate = codex_app_server::acquire_account_mutation_gate(&state.context, &id).unwrap();
    let (status, refusal) = call(app.clone(), post_json(URI, Some(TOKEN), body.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refusal["error"]["code"], "codex-interrupt-busy");
    drop(gate);

    let record = load_session_record(&state.context, &id).unwrap();
    let before =
        activity::ingest_codex_app_server_start(&state.context, &id, &launch, THREAD, TURN)
            .unwrap()
            .turn_state;
    // Two sustained marker samples would leave the open turn inferred unknown.
    let now = jiff::Timestamp::now();
    let shadow = json!({
        "schema_version": "agent-session.activity-shadow.v1", "runtime_id": launch,
        "runtime_generation": record.runtime.as_ref().unwrap().generation,
        "activity_revision": before.revision,
        "interrupt_since": (now - jiff::SignedDuration::from_secs(20)).to_string(),
        "observation": {"observer_version": "terminal-shadow.v1", "rule_id": "codex_interrupt_marker",
            "observed_at": now.to_string(), "projection": "unknown", "disagrees": false}
    });
    let dir = crate::session_dir(&state.context, &id);
    std::fs::write(dir.join(activity::shadow::SHADOW_FILE), shadow.to_string()).unwrap();
    let view = || {
        activity::shadow::annotate_for_view(
            &state.context,
            &record,
            "running",
            Path::new("unused-tmux"),
            activity::activity_status(&state.context, &id)
                .unwrap()
                .turn_state,
            false,
            None,
        )
    };
    assert_eq!(view().phase, activity::TurnPhase::Unknown);
    let generation = state.tmux_cache.generation();
    let (status, data) = call(app.clone(), post_json(URI, Some(TOKEN), body.clone())).await;
    assert!(
        state.tmux_cache.generation() > generation,
        "an interrupt must advance the read cache generation"
    );
    if let Some(outcome) = scenario.outcome() {
        assert_eq!(status, StatusCode::OK);
        assert_eq!(data["data"]["outcome"], outcome);
    } else if matches!(scenario, TurnScenario::Unknown) {
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(data["error"]["code"], "codex-interrupt-outcome-unknown");
    } else {
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(data["error"]["code"], "codex-interrupt-unsupported");
        assert!(
            data["error"]["message"]
                .as_str()
                .unwrap()
                .contains("0.151.0")
        );
    }
    if matches!(scenario, TurnScenario::ProjectionError) {
        // A failed journal write cannot change the provider result or invent idle.
        std::fs::rename(dir.join("preserved.json"), dir.join("activity.json")).unwrap();
        assert_eq!(view().phase, activity::TurnPhase::Unknown);
        let (_, retry) = call(app.clone(), post_json(URI, Some(TOKEN), body.clone())).await;
        assert_eq!(retry["data"]["outcome"], "no_active_turn");
    }
    let after = view();
    if matches!(scenario, TurnScenario::Newer) {
        assert_eq!(after.phase, activity::TurnPhase::Working);
        assert_eq!(
            after.current_turn.unwrap().provider_turn_id,
            Some(activity::projected_codex_turn_identifier(&launch, "newer-turn").unwrap())
        );
    } else if matches!(scenario, TurnScenario::NewerProgress) {
        assert_eq!(after.phase, activity::TurnPhase::Working);
        assert_eq!(after.revision, before.revision + 1);
    } else if let TurnScenario::Attention(kind) = scenario {
        assert_eq!(after.phase, activity::TurnPhase::NeedsInput);
        assert_eq!(after.current_turn.unwrap().attention.unwrap().kind, kind);
    } else if matches!(
        scenario,
        TurnScenario::FreshIdle
            | TurnScenario::Unsupported
            | TurnScenario::Unknown
            | TurnScenario::Rebound
    ) {
        // No exact evidence for the still-bound turn.
        assert_eq!(after.phase, activity::TurnPhase::Unknown);
        assert_eq!(after.revision, before.revision);
    } else {
        assert_eq!(after.phase, activity::TurnPhase::Waiting);
        assert_eq!(after.source.kind, activity::SourceKind::ProviderHook);
        assert_eq!(after.source.confidence, activity::Confidence::Authoritative);
        assert!(after.current_turn.is_none());
        assert_eq!(after.revision, before.revision + 1);
        let last = after.last_turn.unwrap();
        assert_eq!(
            last.provider_turn_id,
            before.current_turn.unwrap().provider_turn_id
        );
        let expected = match scenario {
            TurnScenario::Idle => "completed",
            TurnScenario::FailedIdle
            | TurnScenario::EmbeddedFailure
            | TurnScenario::OtherTurnError => "failed",
            _ => scenario.outcome().unwrap(),
        };
        assert_eq!(last.outcome, expected);
        if matches!(
            scenario,
            TurnScenario::FailedIdle | TurnScenario::FailedReadback
        ) {
            let recovery = || auto_resume::view_for_record(&state.context, &record);
            let at_snapshot = recovery();
            let (status, retry) =
                call(app.clone(), post_json(URI, Some(TOKEN), body.clone())).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(retry["data"]["outcome"], "no_active_turn");
            let late = view();
            assert_eq!(late.revision, after.revision);
            assert_eq!(late.last_turn.as_ref(), Some(&last));
            assert_eq!(last.provider_failure_kind(), Some("usage_exhausted"));
            for resume in [at_snapshot, recovery()] {
                assert_eq!(resume.state, "armed");
                assert_eq!(resume.failure_class.as_deref(), Some("usage_exhaustion"));
            }
        } else if matches!(scenario, TurnScenario::EmbeddedFailure) {
            assert_eq!(last.provider_failure_kind(), Some("provider_capacity"));
        } else if matches!(scenario, TurnScenario::OtherTurnError) {
            assert_eq!(last.provider_failure_kind(), None);
        }
        if matches!(scenario, TurnScenario::Readback) {
            // A second query drains the late notification on the same connection.
            let (_, retry) = call(app, post_json(URI, Some(TOKEN), body)).await;
            assert_eq!(retry["data"]["outcome"], "no_active_turn");
            assert_eq!(view().revision, after.revision);
        }
        let journal = std::fs::read_to_string(dir.join("activity.journal.jsonl")).unwrap();
        assert_eq!(journal.lines().count(), 2);
        if matches!(
            scenario,
            TurnScenario::FailedIdle | TurnScenario::FailedReadback
        ) {
            let terminal: Value =
                serde_json::from_str(journal.lines().next_back().unwrap()).unwrap();
            assert_eq!(terminal["event"]["kind"], "turn_failed");
            assert_eq!(terminal["event"]["failure_reason"], "usage_exhausted");
        }
    }
    state.codex_controls.lock().unwrap().clear();
    let result = control.await.unwrap();
    if !matches!(scenario, TurnScenario::Unknown) {
        result.unwrap();
    }
    assert_eq!(
        peer.await.unwrap(),
        (true, scenario.outcome() != Some("no_active_turn"))
    );
}

fn completion(thread: &str, turn: &str, status: &str) -> ClientMessage {
    ClientMessage::Text(
        json!({"method":"turn/completed","params":{
            "threadId":thread,"turn":{"id":turn,"status":status}
        }})
        .to_string()
        .into(),
    )
}

#[test]
fn codex_interrupt_failed_snapshot_preserves_usage_on_idle() {
    interrupt_round_trip(TurnScenario::FailedIdle);
}

#[test]
fn codex_interrupt_failed_snapshot_preserves_usage_on_readback() {
    interrupt_round_trip(TurnScenario::FailedReadback);
}

#[test]
fn codex_interrupt_failed_snapshot_prefers_embedded_error_and_ignores_other_turns() {
    interrupt_round_trip(TurnScenario::EmbeddedFailure);
    interrupt_round_trip(TurnScenario::OtherTurnError);
}

#[test]
fn codex_interrupt_reports_the_exact_provider_terminal_status() {
    interrupt_round_trip(TurnScenario::Interrupted);
}

#[test]
fn codex_interrupt_settles_readback_without_a_later_turn() {
    interrupt_round_trip(TurnScenario::Readback);
}

#[test]
fn codex_interrupt_records_failure_without_a_classified_error() {
    interrupt_round_trip(TurnScenario::Failed);
}

#[test]
fn codex_interrupt_reports_completed_when_the_turn_wins_the_race() {
    interrupt_round_trip(TurnScenario::CompletedRace);
}

#[test]
fn codex_interrupt_idle_snapshot_reconciles_only_the_named_turn() {
    interrupt_round_trip(TurnScenario::Idle);
}

#[test]
fn codex_interrupt_fresh_idle_has_no_turn_evidence() {
    interrupt_round_trip(TurnScenario::FreshIdle);
}

#[test]
fn codex_interrupt_preserves_newer_work_and_unresolved_attention() {
    interrupt_round_trip(TurnScenario::Newer);
    interrupt_round_trip(TurnScenario::NewerProgress);
    interrupt_round_trip(TurnScenario::Rebound);
    interrupt_round_trip(TurnScenario::Attention("approval"));
    interrupt_round_trip(TurnScenario::Attention("clarification"));
}

#[test]
fn codex_interrupt_reconciles_an_unavailable_journal_on_the_next_exact_snapshot() {
    interrupt_round_trip(TurnScenario::ProjectionError);
}

#[test]
fn codex_interrupt_without_terminal_evidence_remains_uncertain() {
    interrupt_round_trip(TurnScenario::Unknown);
}

#[test]
fn codex_interrupt_refuses_an_unsupported_provider_method() {
    interrupt_round_trip(TurnScenario::Unsupported);
}

#[test]
fn completed_shadow_sidecars_refresh_activity_but_temporary_writes_do_not() {
    let shadow_replace = NotifyEvent::new(EventKind::Modify(notify::event::ModifyKind::Name(
        notify::event::RenameMode::Both,
    )))
    .add_path(PathBuf::from(
        "/state/sessions/example/.activity.shadow.json.tmp-1-2-0",
    ))
    .add_path(PathBuf::from(
        "/state/sessions/example/activity.shadow.json",
    ));
    assert!(activity_notify_event_relevant(&shadow_replace));
    let temporary = NotifyEvent::new(EventKind::Modify(notify::event::ModifyKind::Data(
        notify::event::DataChange::Any,
    )))
    .add_path(PathBuf::from(
        "/state/sessions/example/.activity.shadow.json.tmp-1-2-0",
    ));
    assert!(!activity_notify_event_relevant(&temporary));

    let session_replace = NotifyEvent::new(EventKind::Modify(notify::event::ModifyKind::Name(
        notify::event::RenameMode::Both,
    )))
    .add_path(PathBuf::from(
        "/state/sessions/example/.session.json.tmp-1-2-0",
    ))
    .add_path(PathBuf::from("/state/sessions/example/session.json"));
    assert!(activity_notify_event_relevant(&session_replace));
}

#[test]
fn activity_stream_shadow_resampling_does_not_broadcast_unchanged_state() {
    let mut turn = test_stream_turn_state(7, "2026-10-07T00:00:00Z");
    turn.source.provider = Some("claude".into());
    turn.shadow_observation = Some(crate::activity::StreamShadowObservationView {
        observer_version: "terminal-shadow.v1".into(),
        rule_id: "claude_working_indicator".into(),
        observed_at: "2026-10-07T00:00:00Z".into(),
        projection: "working".into(),
        disagrees: false,
    });
    let session = ActivityStreamSession {
        id: "shadow-session".into(),
        turn_state: Some(turn),
    };
    let log = ActivityEventLog::new(MACHINE.into(), vec![session.clone()]);
    let initial_sequence = log.sequence.load(Ordering::SeqCst);
    let mut resampled = session;
    resampled
        .turn_state
        .as_mut()
        .unwrap()
        .shadow_observation
        .as_mut()
        .unwrap()
        .observed_at = "2026-10-07T00:00:15Z".into();
    log.publish_snapshot(vec![resampled.clone()]);
    assert_eq!(
        log.sequence.load(Ordering::SeqCst),
        initial_sequence,
        "resampling an identical rule broadcast a full snapshot"
    );
    assert_eq!(
        log.state.lock().unwrap().latest_sessions,
        vec![resampled.clone()]
    );
    assert_eq!(
        log.state.lock().unwrap().latest_sessions[0]
            .turn_state
            .as_ref()
            .unwrap()
            .shadow_observation
            .as_ref()
            .unwrap()
            .observed_at,
        "2026-10-07T00:00:15Z"
    );
    let state = resampled.turn_state.as_mut().unwrap();
    state.phase = crate::activity::TurnPhase::Unknown;
    state.phase_changed_at = "2026-10-07T00:00:15Z".into();
    state.diagnostic = Some(crate::activity::StreamActivityDiagnosticView {
        completion_candidate_reason: None,
        reason: "claude_turn_outcome_unknown".into(),
        quiet: None,
    });
    log.publish_snapshot(vec![resampled.clone()]);
    assert_eq!(
        log.sequence.load(Ordering::SeqCst),
        initial_sequence + 1,
        "an actual phase change must reach stream subscribers"
    );
    resampled
        .turn_state
        .as_mut()
        .unwrap()
        .shadow_observation
        .as_mut()
        .unwrap()
        .rule_id = "claude_unmatched".into();
    log.publish_snapshot(vec![resampled]);
    assert_eq!(
        log.sequence.load(Ordering::SeqCst),
        initial_sequence + 2,
        "changed diagnostic evidence must reach stream subscribers"
    );
}

#[tokio::test(start_paused = true)]
async fn activity_refresh_timer_collects_without_hooks_or_http_polling() {
    let tmp = tempfile::TempDir::new().unwrap();
    let broker = ActivityBroker::for_test(MACHINE);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_calls = calls.clone();
    let collector: SessionCollector = Arc::new(move |_, _| {
        observed_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    });
    let (_tx, rx) = mpsc::channel(1);
    let (started_tx, mut started_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(activity_change_loop_inner(
        broker.log.clone(),
        broker.lifecycle.clone(),
        collector,
        CliContext {
            state_dir: tmp.path().to_path_buf(),
            host: None,
        },
        PathBuf::from("unused-tmux"),
        rx,
        ActivityChangeLoopControls {
            refresh_started: Some(started_tx),
            watch_rearm: None,
        },
    ));
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    tokio::time::advance(Duration::from_millis(15_500)).await;
    let refreshed = tokio::time::timeout(Duration::from_secs(1), started_rx.recv()).await;
    task.abort();
    let _ = task.await;
    assert!(
        refreshed.is_ok(),
        "serve did not collect after the timer elapsed"
    );
}
