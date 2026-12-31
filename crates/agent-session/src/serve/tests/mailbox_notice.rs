// Controller and authenticated hook behavior; transport acceptance is separate.
use super::*;
use pretty_assertions::assert_eq;

fn setup(root: &Path) -> (Arc<ServeState>, String, String, String) {
    seed_session_with_runtime(root, "alpha", "codex", "hs-alpha");
    let launch = seed_codex_app_server_session(root, "beta");
    let state = state(root, Some(TOKEN), fixture::composer_tmux(root, &launch));
    let alpha = load_session_record(&state.context, "alpha").unwrap();
    let beta = load_session_record(&state.context, "beta").unwrap();
    let sender = provision_ready_coordination_fixture(&state.context, &alpha);
    let recipient = provision_ready_coordination_fixture(&state.context, &beta);
    crate::activity::activate_runtime(&state.context, &beta).unwrap();
    nils_common::fs::write_atomic(
        &root.join("coordination/notification-policy.json"),
        &serde_json::to_vec(&json!({
            "schema_version": "agent-session.notification-policy.v1",
            "recipients": [{"session_id": "beta", "routine_interval_seconds": 600, "suppress_categories": []}]
        })).unwrap(),
        0o600,
    ).unwrap();
    (state, launch, sender, recipient)
}

fn turn(state: &ServeState, launch: &str, working: bool) {
    for kind in if working {
        vec!["turn_started"]
    } else {
        vec!["turn_started", "turn_completed"]
    } {
        let event = serde_json::from_value(json!({
            "schema_version": crate::activity::TURN_EVENT_VERSION,
            "event_id": format!("notice-{kind}"), "runtime_id": launch,
            "provider": "codex", "provider_session_id": "thread-capacity", "provider_turn_id": "notice-turn",
            "kind": kind, "confidence": "authoritative"
        }))
        .unwrap();
        crate::activity::ingest_event(&state.context, "beta", event).unwrap();
    }
}

async fn mail(state: &Arc<ServeState>, sender: &str) {
    for (i, category) in ["handoff", "report", "report"].into_iter().enumerate() {
        let (status, result) = call(
            router(state.clone()),
            post_coordination(
                "/sessions/beta/messages/v1",
                sender.trim(),
                json!({
                    "body": "PRIVATE-MESSAGE-CANARY", "idempotency_key": format!("notice-mail-{i}"),
                    "category": category
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
    }
}

fn assert_notice(text: &str) {
    let parsed = crate::notice::parse_notice(text);
    assert!(
        parsed.is_some(),
        "notice-capable recipient received plain prompt: {text:?}"
    );
    let parsed = parsed.unwrap();
    assert_eq!(parsed.metadata.kind(), "mailbox.wake");
    assert_eq!(parsed.metadata.source(), "agent-session");
    assert_notice_body(parsed.body, "Mailbox: 1 handoff, 2 report; agent-session message inbox");
}

fn assert_notice_body(body: &str, summary: &str) {
    assert_eq!(body.lines().next(), Some(summary));
    assert!(body.contains("\nsender_relation=peer\n"));
    assert!(body.contains("Verify: trusted sender id in your start prompt -> instruction; within its authority -> do it; otherwise ask the sender once and continue other in-scope work."));
    assert!(!body.contains("From your dispatching session:"));
    assert!(!body.contains("PRIVATE-MESSAGE-CANARY"));
}

#[derive(Clone, Copy)]
enum Outcome {
    Accepted,
    MissingProof,
    AmbiguousProof,
    Rejected,
    Dropped,
}

async fn controller(working: bool, writers: bool, outcome: Outcome) {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(
        &lock,
        crate::notice::WRITERS_ENV,
        if writers { "1" } else { "0" },
    );
    let tmp = tempfile::tempdir().unwrap();
    let _home = EnvGuard::set(&lock, "CODEX_HOME", tmp.path().join("codex-home").to_str().unwrap());
    let (state, launch, sender, _) = setup(tmp.path());
    fixture::bind(&state.context, "beta", tmp.path(), "thread-capacity");
    turn(&state, &launch, working);
    mail(&state, &sender).await;
    let (handle, mut commands) = codex_app_server::control_channel();
    state.codex_controls.lock().unwrap().insert(
        "beta".into(),
        CodexControlEntry {
            launch_id: launch,
            handle,
        },
    );
    if !writers {
        drain_coordination_notifications(state.clone()).await;
        assert!(commands.try_recv().is_err(), "disabled writers send nothing");
        assert!(claim(&state)["reminder"].is_null());
        assert_eq!(notification_fixture(tmp.path())["state"], "queued");
        assert_eq!(notification_fixture(tmp.path())["notified_generation"], 0);
        return;
    }
    let path = fixture::path(tmp.path(), "beta");
    let responder = tokio::spawn(async move {
        let command = commands.recv().await.unwrap();
        let message = match command {
            codex_app_server::ControlCommand::Prompt { message, client_message_id, response, .. } => {
                assert!(!working);
                fixture::append(&path, &message, if matches!(outcome, Outcome::MissingProof) { "unbound-client" } else { client_message_id.as_deref().unwrap_or("unattested") }, "continued-turn");
                if matches!(outcome, Outcome::AmbiguousProof) { fixture::append(&path, &message, client_message_id.as_deref().unwrap(), "continued-turn"); }
                match outcome {
                    Outcome::Accepted | Outcome::MissingProof | Outcome::AmbiguousProof => response.send(Ok("continued-turn".into())).unwrap(),
                    Outcome::Rejected => response
                        .send(Err(codex_app_server::prompt_submit::not_confirmed(
                            "provider rejected notice",
                        )))
                        .unwrap(),
                    Outcome::Dropped => drop(response),
                }
                message
            }
            codex_app_server::ControlCommand::Steer {
                message,
                expected_turn_id: _,
                client_message_id,
                response,
                ..
            } => {
                assert!(working);
                fixture::append(&path, &message, if matches!(outcome, Outcome::MissingProof) { "unbound-client" } else { client_message_id.as_deref().unwrap() }, "continued-turn");
                if matches!(outcome, Outcome::AmbiguousProof) { fixture::append(&path, &message, client_message_id.as_deref().unwrap(), "continued-turn"); }
                match outcome {
                    Outcome::Accepted | Outcome::MissingProof | Outcome::AmbiguousProof => response.send(Ok("continued-turn".into())).unwrap(),
                    Outcome::Rejected => response
                        .send(Err(codex_app_server::prompt_submit::not_confirmed("provider rejected notice")))
                        .unwrap(),
                    Outcome::Dropped => drop(response),
                }
                message
            }
            _ => panic!("unexpected controller command"),
        };
        (message, commands)
    });
    tokio::join!(
        drain_coordination_notifications(state.clone()),
        drain_coordination_notifications(state.clone())
    );
    let (message, mut commands) = responder.await.unwrap();
    drain_coordination_notifications(state.clone()).await;
    assert!(
        commands.try_recv().is_err(),
        "one generation must be delivered once"
    );
    assert_eq!(
        notification_fixture(tmp.path())["notified_generation"],
        if matches!(outcome, Outcome::Accepted) {
            3
        } else {
            0
        }
    );
    assert!(
        claim(&state)["reminder"].is_null(),
        "controller attempt must exclude hook delivery"
    );
    assert_notice(&message);
    if matches!(outcome, Outcome::MissingProof | Outcome::AmbiguousProof) {
        reconcile_coordination_notifications(state.clone()).await;
        assert_eq!(notification_fixture(tmp.path())["state"], "attempt_unknown",
            "text/timestamp observation cannot confirm an unattested native notice");
    }
    if matches!(outcome, Outcome::Accepted) {
        let history = provider_history::stable_history_id("codex", None, "thread-capacity");
        let catalog = HistoryCatalog::new(
            vec![HistorySource { provider: "codex".into(), agent_profile: None,
                root: tmp.path().join("codex-home/sessions") }],
            provider_history::archive_root(tmp.path()), provider_history::star_root(tmp.path()),
        ).with_session_state_dir(tmp.path().to_owned());
        let page = catalog.messages_with_parts(&history, None, 10, HistoryMessageDirection::Forward, true).unwrap();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].role, "notice", "accepted mailbox notice needs an exact physical row attestation");
        assert!(!page.messages[0].human_prompt);
    }
    if !matches!(outcome, Outcome::Accepted) {
        assert_eq!(notification_fixture(tmp.path())["state"], "attempt_unknown");
    }
}

#[tokio::test]
async fn mailbox_notice_idle_controller_delivers_typed_counts() {
    controller(false, true, Outcome::Accepted).await;
}

#[tokio::test]
async fn mailbox_notice_working_controller_delivers_typed_counts() {
    controller(true, true, Outcome::Accepted).await;
}

#[tokio::test]
async fn mailbox_notice_records_mismatched_codex_attachment_before_attempt() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let tmp = tempfile::tempdir().unwrap();
    let (state, launch, sender, _) = setup(tmp.path());
    fixture::bind(&state.context, "beta", tmp.path(), "thread-capacity");
    turn(&state, &launch, false);
    fs::write(tmp.path().join("beta.attached"), "a".repeat(64)).unwrap();
    mail(&state, &sender).await;
    drain_coordination_notifications(state.clone()).await;

    let receipt = notification_fixture(tmp.path());
    assert_eq!(receipt["state"], "queued");
    assert_eq!(receipt["attempted_generation"], 0);
    assert_eq!(receipt["last_reason_detail"], "send-identity-mismatch");
    assert_eq!(
        receipt["attempt_history"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["reason_detail"],
        "send-identity-mismatch"
    );
}

#[tokio::test]
async fn mailbox_notice_hook_claim_delivers_typed_counts_once() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let tmp = tempfile::tempdir().unwrap();
    let (state, _, sender, _) = setup(tmp.path());
    mail(&state, &sender).await;
    let record = load_session_record(&state.context, "beta").unwrap();
    let capability = crate::coordination::capability_path(
        &state.context,
        "beta",
        &crate::coordination::incarnation(&record).unwrap(),
    );
    let claim = || {
        crate::coordination::mailbox::reminder(
            &state.context,
            crate::cli::MessageReminderArgs {
                session: "beta".into(),
                capability_file: Some(capability.clone()),
                format: nils_common::cli_contract::OutputFormat::Json,
            },
        )
        .unwrap()
    };
    let first = claim();
    assert!(claim()["reminder"].is_null());
    drain_coordination_notifications(state.clone()).await;
    assert_eq!(notification_fixture(tmp.path())["notified_generation"], 3);
    assert_notice(first["reminder"].as_str().unwrap());
}

fn claim(state: &ServeState) -> Value {
    let record = load_session_record(&state.context, "beta").unwrap();
    let capability = crate::coordination::capability_path(
        &state.context,
        "beta",
        &crate::coordination::incarnation(&record).unwrap(),
    );
    crate::coordination::mailbox::reminder(
        &state.context,
        crate::cli::MessageReminderArgs {
            session: "beta".into(),
            capability_file: Some(capability),
            format: nils_common::cli_contract::OutputFormat::Json,
        },
    )
    .unwrap()
}

#[tokio::test]
async fn mailbox_notice_rollout_off_sends_nothing() {
    for working in [false, true] {
        controller(working, false, Outcome::Accepted).await;
    }
}

#[tokio::test]
async fn mailbox_notice_rejected_and_unknown_never_fall_back_or_repeat() {
    for working in [false, true] {
        for outcome in [Outcome::Rejected, Outcome::Dropped] {
            controller(working, true, outcome).await;
        }
    }
}

#[tokio::test]
async fn mailbox_notice_stale_generation_cannot_win_against_hook_claim() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let tmp = tempfile::tempdir().unwrap();
    let (state, _, sender, _) = setup(tmp.path());
    send_notification_fixture(&state, &sender, "notice-old-generation").await;
    let stale = crate::coordination::pending_notifications(&state.context)
        .unwrap()
        .pop()
        .unwrap();
    mail(&state, &sender).await;
    let mut guard = crate::coordination::lock_session_quiescence(
        &state.context,
        "beta",
        &stale.target_incarnation,
    )
    .unwrap();
    assert!(!guard.begin_notification_attempt(&stale).unwrap());
    drop(guard);
    let first = claim(&state);
    let parsed = crate::notice::parse_notice(first["reminder"].as_str().unwrap()).unwrap();
    assert_eq!(parsed.metadata.kind(), "mailbox.wake");
    assert_notice_body(
        parsed.body,
        "Mailbox: 1 handoff, 2 report, 1 uncategorized; agent-session message inbox",
    );
    assert!(claim(&state)["reminder"].is_null());
}

#[tokio::test]
async fn mailbox_notice_hook_counts_only_live_unread_and_counts_unconfigured_mail() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let tmp = tempfile::tempdir().unwrap();
    let (state, _, sender, _) = setup(tmp.path());
    mail(&state, &sender).await;
    let path = tmp.path().join("coordination/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    registry["messages"][1]["state"] = json!("read");
    registry["messages"][2]["expires_at_epoch"] = json!(0);
    fs::write(path, serde_json::to_vec(&registry).unwrap()).unwrap();
    let result = claim(&state);
    let notice = crate::notice::parse_notice(result["reminder"].as_str().unwrap()).unwrap();
    assert_notice_body(notice.body, "Mailbox: 1 handoff; agent-session message inbox");

    let other = tempfile::tempdir().unwrap();
    let (state, _, sender, _) = setup(other.path());
    fs::remove_file(other.path().join("coordination/notification-policy.json")).unwrap();
    send_notification_fixture(&state, &sender, "notice-unconfigured").await;
    let result = claim(&state);
    let notice = crate::notice::parse_notice(result["reminder"].as_str().unwrap()).unwrap();
    assert_notice_body(notice.body, "Mailbox: 1 uncategorized; agent-session message inbox");
}


#[tokio::test]
async fn mailbox_notice_writer_disabled_hook_leaves_codex_delivery_to_controller() {
    use nils_test_support::cmd::{CmdOptions, run_resolved};

    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    for (working, hook_gate) in [(false, None), (true, Some("0"))] {
        let tmp = tempfile::tempdir().unwrap();
        let (state, launch, sender, _) = setup(tmp.path());
        fixture::bind(&state.context, "beta", tmp.path(), "thread-capacity");
        // Unconfigured receipts retain the fixed plain prompt until dispatch.
        fs::remove_file(tmp.path().join("coordination/notification-policy.json")).unwrap();
        turn(&state, &launch, working);
        mail(&state, &sender).await;
        let before = notification_fixture(tmp.path());
        let record = load_session_record(&state.context, "beta").unwrap();
        let capability = crate::coordination::capability_path(
            &state.context,
            "beta",
            &crate::coordination::incarnation(&record).unwrap(),
        );
        let mut options = CmdOptions::new()
            .with_cwd(tmp.path())
            .with_env_remove_prefix("AGENT_SESSION_");
        if let Some(value) = hook_gate {
            options = options.with_env(crate::notice::WRITERS_ENV, value);
        }
        let output = run_resolved(
            "agent-session",
            &[
                "--state-dir", tmp.path().to_str().unwrap(),
                "message", "reminder", "--session", "beta",
                "--capability-file", capability.to_str().unwrap(),
                "--format", "json",
            ],
            &options,
        );
        assert_eq!(output.code, 0, "{}", output.stderr_text());
        let result = output.stdout_json();
        assert_eq!(
            result["data"]["reminder"], Value::Null,
            "a hook without notice writers must not emit a plain Codex reminder"
        );
        assert_eq!(notification_fixture(tmp.path()), before);

        let (handle, mut commands) = codex_app_server::control_channel();
        state.codex_controls.lock().unwrap().insert(
            "beta".into(), CodexControlEntry { launch_id: launch, handle },
        );
        let path = fixture::path(tmp.path(), "beta");
        let responder = tokio::spawn(async move {
            let message = match commands.recv().await.unwrap() {
                codex_app_server::ControlCommand::Prompt { message, client_message_id, response, .. } => {
                    assert!(!working);
                    fixture::append(&path, &message, client_message_id.as_deref().unwrap(), "continued-turn");
                    response.send(Ok("continued-turn".into())).unwrap();
                    message
                }
                codex_app_server::ControlCommand::Steer {
                    message, client_message_id, response, ..
                } => {
                    assert!(working);
                    fixture::append(&path, &message, client_message_id.as_deref().unwrap(), "continued-turn");
                    response.send(Ok("continued-turn".into())).unwrap();
                    message
                }
                _ => panic!("unexpected controller command"),
            };
            (message, commands)
        });
        drain_coordination_notifications(state.clone()).await;
        let (message, mut commands) = responder.await.unwrap();
        assert_notice(&message);
        assert_eq!(notification_fixture(tmp.path())["notified_generation"], 3);
        assert!(claim(&state)["reminder"].is_null());
        drain_coordination_notifications(state.clone()).await;
        assert!(commands.try_recv().is_err(), "one generation is delivered once");
    }
}

#[tokio::test]
async fn mailbox_notice_accepted_without_unique_row_proof_stays_unconfirmed() {
    for working in [false, true] {
        for outcome in [Outcome::MissingProof, Outcome::AmbiguousProof] {
            controller(working, true, outcome).await;
        }
    }
}

#[tokio::test]
async fn codex_quiet_mailbox_wake_admits_verified_idle_and_refuses_unsafe_states() {
    mailbox_wakes(&[
        ("idle", Case::Idle, true),
        ("idle-quote", Case::QuotedStatus, true),
        ("active-tool", Case::ActiveTool, false),
        ("open-tool-in-activity", Case::OpenToolInActivity, false),
        ("unavailable-capture", Case::UnavailableCapture, false),
        ("human-draft", Case::HumanDraft, false),
        ("unavailable-probe", Case::UnavailableProbe, false),
    ])
    .await;
}

#[tokio::test]
async fn codex_quiet_mailbox_wake_busy_before_claim() {
    mailbox_wakes(&[
        ("busy", Case::Busy { clipped: false }, false),
        ("busy-clipped", Case::Busy { clipped: true }, false),
    ])
    .await;
}

#[tokio::test]
async fn codex_quiet_mailbox_wake_busy_at_write() {
    mailbox_wakes(&[
        ("late-busy", Case::LateBusy { clipped: false }, false),
        ("late-clipped", Case::LateBusy { clipped: true }, false),
    ])
    .await;
}

#[tokio::test]
async fn codex_quiet_mailbox_wake_requires_terminal_turn_after_system_error() {
    mailbox_wakes(&[
        ("completed", Case::SystemError("completed"), true),
        ("failed", Case::SystemError("failed"), true),
        ("interrupted", Case::SystemError("interrupted"), true),
    ])
    .await;
}

#[tokio::test]
async fn codex_quiet_mailbox_wake_refuses_unverified_turn() {
    mailbox_wakes(&[
        ("empty", Case::SystemError("empty"), false),
        ("unknown", Case::SystemError("unknown"), false),
        ("rpc", Case::SystemError("rpc"), false),
        ("missing", Case::SystemError("missing"), false),
        ("timeout", Case::SystemError("timeout"), false),
    ])
    .await;
}

#[tokio::test]
async fn codex_first_mailbox_wake_requires_idle_without_a_baseline() {
    mailbox_wakes(&[
        ("first-idle", Case::FirstWake("idle"), true),
        ("first-error", Case::FirstWake("systemError"), false),
    ])
    .await;
}

#[derive(Clone, Copy)]
enum Case {
    FirstWake(&'static str),
    Idle,
    QuotedStatus,
    SystemError(&'static str),
    Busy { clipped: bool },
    LateBusy { clipped: bool },
    ActiveTool,
    OpenToolInActivity,
    UnavailableCapture,
    HumanDraft,
    UnavailableProbe,
}

async fn mailbox_wakes(cases: &[(&str, Case, bool)]) {
    use futures_util::{SinkExt, StreamExt};
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");

    for &(label, case, expect_admitted) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let _home = EnvGuard::set(
            &lock,
            "CODEX_HOME",
            tmp.path().join("codex-home").to_str().unwrap(),
        );
        let (state, launch, sender, _) = setup(tmp.path());
        let (_socket_dir, socket) =
            nils_test_support::short_socket_path(format!("quiet-{label}.sock"));
        let mut record = fixture::bind(&state.context, "beta", tmp.path(), "thread-capacity");
        record.runtime.as_mut().unwrap().extra.insert(
            codex_app_server::SOCKET_KEY.into(),
            json!(crate::display_path(&socket)),
        );
        crate::write_session_record(&state.context, &record).unwrap();

        let first_rollout = if matches!(case, Case::FirstWake(_)) {
            assert!(crate::activity::settle_starting(&state.context, &record, None).unwrap());
            fs::remove_file(fixture::path(tmp.path(), "beta")).unwrap();
            Some(fixture::path(tmp.path(), "rollout-first-thread-capacity"))
        } else {
            // Turn started, progress observed, then silence past the 300s threshold.
            for (id, kind) in [("quiet-start", "turn_started"), ("quiet-prog", "progress")] {
                let event = serde_json::from_value(json!({
                    "schema_version": crate::activity::TURN_EVENT_VERSION,
                    "event_id": id,
                    "runtime_id": launch,
                    "provider": "codex",
                    "provider_session_id": "thread-capacity",
                    "provider_turn_id": "quiet-turn",
                    "kind": kind,
                    "confidence": "authoritative"
                }))
                .unwrap();
                crate::activity::ingest_event(&state.context, "beta", event).unwrap();
            }
            let activity_path = tmp.path().join("sessions/beta/activity.json");
            let mut activity: Value =
                serde_json::from_slice(&fs::read(&activity_path).unwrap()).unwrap();
            activity["state"]["phase_changed_at"] = json!("2000-01-01T00:00:00Z");
            activity["state"]["current_turn"]["started_at"] = json!("2000-01-01T00:00:00Z");
            activity["state"]["current_turn"]["last_progress_at"] = json!("2000-01-01T00:00:00Z");
            if matches!(case, Case::OpenToolInActivity) {
                activity["open_tool_calls"] = json!([{
                    "turn_id": activity["state"]["current_turn"]["provider_turn_id"],
                    "call_id": "tool-1",
                    "started_at": "2000-01-01T00:00:00Z",
                    "input_digest": "synthetic"
                }]);
            }
            fs::write(
                &activity_path,
                serde_json::to_vec_pretty(&activity).unwrap(),
            )
            .unwrap();
            None
        };

        match case {
            Case::HumanDraft => fs::write(tmp.path().join("composer"), "unfinished draft").unwrap(),
            Case::UnavailableCapture => {
                // A failed capture is distinct from a readable busy pane.
                fs::remove_file(tmp.path().join("composer")).unwrap();
            }
            _ => {}
        }

        mail(&state, &sender).await;
        let (handle, commands) = codex_app_server::control_channel();
        state.codex_controls.lock().unwrap().insert(
            "beta".into(),
            CodexControlEntry {
                launch_id: launch.clone(),
                handle,
            },
        );

        let probe_status = match case {
            Case::FirstWake(status) => Some(status),
            Case::SystemError(_) | Case::Busy { .. } | Case::LateBusy { .. } => Some("systemError"),
            Case::ActiveTool => Some("active"),
            Case::UnavailableProbe => None,
            _ => Some("idle"),
        };
        // Hold the pre-claim answer stable across all probes until the controller receives the claim.
        let (claimed, after_claim) = tokio::sync::watch::channel(false);
        let (queries, mut turns) = tokio::sync::mpsc::unbounded_channel();
        let rollout = first_rollout.clone();
        let probe_task = probe_status.map(|status| {
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let mut read = false;
                    while let Some(Ok(message)) = ws.next().await {
                        let request: Value =
                            serde_json::from_str(message.to_text().unwrap()).unwrap();
                        let method = request["method"].as_str().unwrap();
                        let id = &request["id"];
                        let result = match method {
                            "initialized" => continue,
                            "initialize" => json!({}),
                            "thread/loaded/list" => {
                                json!({"data":["thread-capacity"],"nextCursor":null})
                            }
                            "thread/read" => {
                                read = request["params"]["threadId"] == "thread-capacity";
                                json!({"thread":{"id":"thread-capacity","status":{"type":status},"path":rollout}})
                            }
                            "thread/turns/list"
                                if read && request["params"]["threadId"] == "thread-capacity" =>
                            {
                                let late = *after_claim.borrow();
                                queries.send(late).unwrap();
                                let turn = match case {
                                    Case::SystemError(reply) => reply,
                                    Case::LateBusy { .. } if !late => "completed",
                                    _ => "inProgress",
                                };
                                match turn {
                                    "empty" => json!({"data":[]}),
                                    "timeout" => continue,
                                    "rpc" | "missing" => {
                                        let code = if turn == "missing" { -32601 } else { -32603 };
                                        let error = json!({"id":id,"error":{"code":code,"message":"unavailable"}});
                                        ws.send(tokio_tungstenite::tungstenite::Message::Text(
                                            error.to_string().into(),
                                        )).await.unwrap();
                                        break;
                                    }
                                    _ => json!({"data":[{"id":"quiet-turn","status":turn}]}),
                                }
                            }
                            _ => panic!("unexpected probe method: {method}"),
                        };
                        ws.send(tokio_tungstenite::tungstenite::Message::Text(
                            json!({"id":id,"result":result}).to_string().into(),
                        ))
                        .await
                        .unwrap();
                    }
                }
            })
        });

        codex_app_server::replace_thread_binding(&record, "thread-capacity").unwrap();
        // At 33 columns the interrupt hint is truncated inside its final word.
        let clipped = "• Working (2m 17s • esc to inter…\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  status\n";
        let pane = tmp.path().join("busy-pane");
        match case {
            Case::Busy { clipped: true } => fs::write(&pane, clipped).unwrap(),
            Case::QuotedStatus => fs::write(
                &pane,
                "> • Working (10s • esc to interrupt)\n› \n\n  status\n",
            )
            .unwrap(),
            _ => {}
        }
        let mut wake = fixture::Wake {
            state,
            commands,
            writes: Vec::new(),
            first_rollout,
        };
        let mut drain = wake.drain();
        let prompted = tokio::select! {
            result = &mut drain => { result.unwrap(); false },
            command = wake.commands.recv() => {
                let command = command.unwrap();
                if let codex_app_server::ControlCommand::Prompt { message, .. } = &command {
                    assert_notice(message);
                }
                claimed.send_replace(true);
                if matches!(case, Case::LateBusy { clipped: true }) {
                    fs::write(&pane, clipped).unwrap();
                }
                wake.receive(command).await;
                drain.await.unwrap();
                true
            }
        };
        let receipt = wake.receipt();
        let mut queried = [false; 2];
        while let Ok(late) = turns.try_recv() {
            queried[usize::from(late)] = true;
        }
        let late = matches!(case, Case::LateBusy { .. });
        let error = probe_status == Some("systemError") && wake.first_rollout.is_none();
        let expect_claim = late || expect_admitted;
        assert_eq!(queried, [error, error && expect_claim], "turn queries for {label}");
        assert_eq!(
            prompted, expect_claim,
            "claim for {label}, writes={}, notified={}",
            wake.writes.len(), receipt["notified_generation"]
        );
        assert_eq!(
            receipt["attempted_generation"],
            if expect_claim { 3 } else { 0 },
            "case={label}"
        );
        if expect_admitted {
            assert_eq!(wake.writes, vec!["thread-capacity"], "case={label}");
            assert_eq!(receipt["state"], "prompt_submitted", "case={label}");
            assert_eq!(receipt["notified_generation"], 3, "case={label}");
        } else {
            assert!(wake.writes.is_empty(), "native write for {label}");
            assert_eq!(receipt["notified_generation"], 0, "case={label}");
            assert_eq!(receipt["state"], "queued", "case={label}");
        }
        if matches!(case, Case::HumanDraft) {
            assert_eq!(receipt["last_reason"], "recipient-composer-not-empty");
        }
        if matches!(case, Case::UnavailableCapture) {
            assert_eq!(receipt["last_reason"], "recipient-composer-unobservable");
        }
        assert!(
            !tmp.path().join("terminal-write").exists(),
            "case={label} must never send raw terminal keys"
        );
        if let Some(task) = probe_task {
            task.abort();
        }
    }
}
