use super::*;
use crate::codex_app_server::tests::control_fixture;
use codex_app_server::prompt_submit::{acknowledgement_unknown, not_confirmed, not_dispatched};
use pretty_assertions::assert_eq;

#[path = "auth_quarantine.rs"]
mod auth_quarantine;

#[path = "owner_command_ui.rs"]
mod owner_command_ui;

#[path = "direct_prompt.rs"]
mod direct_prompt;

#[path = "native_busy_reply.rs"]
mod native_busy_reply;

#[path = "prompt_receipts/rebind_history.rs"]
mod rebind_history;
#[path = "prompt_receipts/transcript.rs"]
mod transcript;

#[path = "agy_receipts.rs"]
mod agy_receipts;
#[path = "claude_compaction_queue.rs"]
mod claude_compaction_queue;
#[path = "claude_prompt_ack.rs"]
mod claude_prompt_ack;
#[path = "claude_stopped_runtime.rs"]
mod claude_stopped_runtime;
#[path = "codex_prompt_outcomes.rs"]
mod codex_prompt_outcomes;
#[path = "native_reconciliation.rs"]
mod native_reconciliation;

fn keyed_body(incarnation: &str) -> Value {
    json!({"text":"inspect the workspace", "expected_session_incarnation":incarnation,
        "request_id":"attempt-1"})
}

#[tokio::test]
async fn structured_prompt_reports_unknown_outcome_after_provider_rejection() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch_id = seed_codex_app_server_session(tmp.path(), "structured-rejected");
    let st = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let record = load_session_record(&st.context, "structured-rejected").unwrap();
    crate::activity::activate_runtime(&st.context, &record).unwrap();
    let (handle, mut commands) = codex_app_server::control_channel();
    st.codex_controls.lock().unwrap().insert(
        record.id.clone(),
        CodexControlEntry {
            launch_id: launch_id.clone(),
            handle,
        },
    );
    let responder = tokio::spawn(async move {
        let codex_app_server::ControlCommand::Prompt { response, .. } =
            commands.recv().await.unwrap()
        else {
            unreachable!()
        };
        response
            .send(Err(not_confirmed("provider rejected")))
            .unwrap();
    });

    let (status, body) = call(
        router(st),
        post_json(
            "/sessions/structured-rejected/prompt/v2",
            Some(TOKEN),
            json!({
                "text": "inspect provider acknowledgement",
                "expected_session_incarnation": launch_id,
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "body={body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    assert!(body.pointer("/data/submitted").is_none());
    responder.await.unwrap();
}

#[tokio::test]
async fn keyed_submission_replays_without_dispatch_and_survives_restart() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), "keyed");
    let st = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let (handle, mut commands) = codex_app_server::control_channel();
    st.codex_controls.lock().unwrap().insert(
        "keyed".into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    let responder = tokio::spawn(async move {
        let Some(codex_app_server::ControlCommand::Prompt { response, .. }) = commands.recv().await
        else {
            panic!("missing prompt command");
        };
        response.send(Ok("turn-keyed".into())).unwrap();
        commands
    });
    let uri = "/sessions/keyed/prompt/v2";
    let (status, first) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), keyed_body(&launch)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(first["data"]["receipt"]["delivery_proof"], "native_ack");
    assert_eq!(first["data"]["receipt"]["request_id"], "attempt-1");
    assert!(!first.to_string().contains("turn-keyed"));
    assert!(!first.to_string().contains("hs-codex-keyed"));
    let mut commands = responder.await.unwrap();
    let (status, repeat) = call(router(st), post_json(uri, Some(TOKEN), keyed_body(&launch))).await;
    assert_eq!(status, StatusCode::OK, "{repeat}");
    assert_eq!(repeat, first);
    assert!(commands.try_recv().is_err());
    let mut replaced = load_session_record(
        &state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path())).context,
        "keyed",
    )
    .unwrap();
    replaced.runtime.as_mut().unwrap().launch_id = "replacement-launch".into();
    crate::write_session_record(
        &CliContext {
            state_dir: tmp.path().to_path_buf(),
            host: None,
        },
        &replaced,
    )
    .unwrap();
    let restarted = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let lookup = format!("{uri}/receipts/attempt-1?expected_session_incarnation={launch}");
    let (status, receipt) = call(router(restarted), bearer_get(&lookup)).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt["data"]["receipt"], first["data"]["receipt"]);
}

fn bearer_get(uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn unknown_submission_is_recoverable_via_authenticated_lookup() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), "unknown-keyed");
    let record_path = tmp.path().join("sessions/unknown-keyed/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["delete_tmux_identity"] = json!({
        "launch_id": launch,
        "session_id": "$99",
        "pane_id": "%99",
        "pane_pid": 99,
    });
    fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    let tmux = empty_composer_tmux(tmp.path());
    observe_fixture_pane(&tmux, record["tmux_session"].as_str().unwrap(), 99);
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let (handle, mut commands) = codex_app_server::control_channel();
    st.codex_controls.lock().unwrap().insert(
        "unknown-keyed".into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    let responder = tokio::spawn(async move {
        let Some(codex_app_server::ControlCommand::Prompt { response, .. }) = commands.recv().await
        else {
            panic!("missing prompt command");
        };
        response
            .send(Err(acknowledgement_unknown("unknown provider outcome")))
            .unwrap();
    });
    let uri = "/sessions/unknown-keyed/prompt/v2";
    let (status, body) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), keyed_body(&launch)),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
    responder.await.unwrap();
    let lookup = format!("{uri}/receipts/attempt-1?expected_session_incarnation={launch}");
    let (status, _) = call(router(st), get(&lookup)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let restarted = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let (status, body) = call(router(restarted), bearer_get(&lookup)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "unknown");
}

#[tokio::test]
async fn accepted_prompt_with_recorded_runtime_exit_is_receipted_as_submitted() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), "exit-after-submit");
    let record_path = tmp.path().join("sessions/exit-after-submit/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["delete_tmux_identity"] = json!({
        "launch_id": launch,
        "session_id": "$98",
        "pane_id": "%98",
        "pane_pid": 98,
    });
    fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    assert!(
        crate::persisted_tmux_runtime_identity(
            &load_session_record(
                &CliContext {
                    state_dir: tmp.path().to_path_buf(),
                    host: None
                },
                "exit-after-submit",
            )
            .unwrap(),
        )
        .unwrap()
        .is_some()
    );
    let tmux = guard_tmux(tmp.path(), "exit-after-submit");
    let script = fs::read_to_string(&tmux).unwrap().replacen(
        "print('────────────────────────────\\n❯ ' + text + '\\n────────────────────────────')",
        "if record['agent'] == 'codex': print('› ' + text + '\\n\\n  status')\n    else: print('────────────────────────────\\n❯ ' + text + '\\n────────────────────────────')",
        1,
    );
    let (script, final_exit) = script.rsplit_once("sys.exit(0)\n").unwrap();
    assert!(final_exit.is_empty());
    let script = format!(
        "{script}if args[0] == 'has-session':\n    target = args[args.index('-t') + 1]\n    if target == '=$98':\n        print(\"can't find session: $98\", file=sys.stderr); sys.exit(1)\n    sys.exit(0)\nsys.exit(0)\n"
    );
    assert!(
        script.contains("target == '=$98'"),
        "exit status fixture was not installed"
    );
    fs::write(&tmux, script).unwrap();
    assert!(crate::send::recorded_tmux_runtime_stopped(
        &tmux,
        &load_session_record(
            &CliContext {
                state_dir: tmp.path().to_path_buf(),
                host: None
            },
            "exit-after-submit",
        )
        .unwrap(),
        Duration::from_secs(1),
    ));
    observe_fixture_pane(&tmux, record["tmux_session"].as_str().unwrap(), 98);
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let (handle, mut commands) = codex_app_server::control_channel();
    st.codex_controls.lock().unwrap().insert(
        "exit-after-submit".into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    let uri = "/sessions/exit-after-submit/prompt/v2";
    let app = router(st);
    let request = tokio::spawn(call(
        app,
        post_json(
            uri,
            Some(TOKEN),
            json!({
                "text": "inspect before the runtime exits",
                "expected_session_incarnation": launch,
                "request_id": "exit-attempt",
            }),
        ),
    ));
    let Some(codex_app_server::ControlCommand::Prompt { response, .. }) = commands.recv().await
    else {
        let result = request.await.unwrap();
        panic!("prompt was not dispatched: {} {}", result.0, result.1);
    };
    response
        .send(Err(acknowledgement_unknown(
            "lost provider acknowledgement",
        )))
        .unwrap();

    let (status, body) = request.await.unwrap();
    let calls = fs::read_to_string(tmp.path().join("transport-calls")).unwrap();
    assert!(
        calls.contains("=$98"),
        "exact recorded target not probed: {calls}"
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["receipt"]["outcome"], "submitted");
    assert!(
        commands.try_recv().is_err(),
        "the prompt must not be dispatched again"
    );
}

#[tokio::test]
async fn closed_codex_control_with_stopped_runtime_remains_unknown() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), "closed-control-exit");
    let record_path = tmp.path().join("sessions/closed-control-exit/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["delete_tmux_identity"] = json!({
        "launch_id": launch,
        "session_id": "$97",
        "pane_id": "%97",
        "pane_pid": 97,
    });
    fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    let tmux = empty_composer_tmux(tmp.path());
    let script = fs::read_to_string(&tmux).unwrap().replace(
        "has-session) exit 0 ;;",
        "has-session) if [ \"$3\" = '=$97' ]; then printf \"can't find session: fixture\\n\" >&2; exit 1; fi; exit 0 ;;",
    );
    fs::write(&tmux, script).unwrap();
    observe_fixture_pane(&tmux, record["tmux_session"].as_str().unwrap(), 97);
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let (handle, commands) = codex_app_server::control_channel();
    st.codex_controls.lock().unwrap().insert(
        "closed-control-exit".into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    drop(commands);

    let (status, body) = call(
        router(st),
        post_json(
            "/sessions/closed-control-exit/prompt/v2",
            Some(TOKEN),
            json!({
                "text": "must not be reported as submitted",
                "expected_session_incarnation": launch,
                "request_id": "closed-control-attempt",
            }),
        ),
    )
    .await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
}

#[tokio::test]
async fn codex_worker_readiness_refusal_with_stopped_runtime_remains_unknown() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), "readiness-refusal-exit");
    let record_path = tmp
        .path()
        .join("sessions/readiness-refusal-exit/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["delete_tmux_identity"] = json!({
        "launch_id": launch,
        "session_id": "$96",
        "pane_id": "%96",
        "pane_pid": 96,
    });
    fs::write(&record_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
    let tmux = guard_tmux(tmp.path(), "readiness-refusal-exit");
    let script = fs::read_to_string(&tmux).unwrap().replacen(
        "print('────────────────────────────\\n❯ ' + text + '\\n────────────────────────────')",
        "if record['agent'] == 'codex': print('› ' + text + '\\n\\n  status')\n    else: print('────────────────────────────\\n❯ ' + text + '\\n────────────────────────────')",
        1,
    );
    let (script, final_exit) = script.rsplit_once("sys.exit(0)\n").unwrap();
    assert!(final_exit.is_empty());
    let script = format!(
        "{script}if args[0] == 'has-session':\n    target = args[args.index('-t') + 1]\n    if target == '=$96':\n        print(\"can't find session: $96\", file=sys.stderr); sys.exit(1)\n    sys.exit(0)\nsys.exit(0)\n"
    );
    fs::write(&tmux, script).unwrap();
    observe_fixture_pane(&tmux, record["tmux_session"].as_str().unwrap(), 96);
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let (handle, mut commands) = codex_app_server::control_channel();
    st.codex_controls.lock().unwrap().insert(
        "readiness-refusal-exit".into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );

    let request = tokio::spawn(call(
        router(st),
        post_json(
            "/sessions/readiness-refusal-exit/prompt/v2",
            Some(TOKEN),
            json!({
                "text": "inspect before the runtime exits",
                "expected_session_incarnation": launch,
                "request_id": "readiness-refusal-attempt",
            }),
        ),
    ));
    let Some(codex_app_server::ControlCommand::Prompt { response, .. }) = commands.recv().await
    else {
        let result = request.await.unwrap();
        panic!(
            "prompt was not offered to the control worker: {} {}",
            result.0, result.1
        );
    };
    response
        .send(Err(not_dispatched("Codex account binding is not ready")))
        .unwrap();

    let (status, body) = request.await.unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"]["code"], "structured-prompt-outcome-unknown");
    assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");
}

#[tokio::test]
async fn require_idle_busy_refusal_is_typed_and_terminal() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "busy-keyed");
    let st = state(
        tmp.path(),
        Some(TOKEN),
        guard_tmux(tmp.path(), "busy-keyed"),
    );
    let record = load_session_record(&st.context, "busy-keyed").unwrap();
    activity::activate_runtime(&st.context, &record).unwrap();
    activity::ingest_event(
        &st.context,
        &record.id,
        claude_turn_started_event(&launch, "busy-start", "busy-turn"),
    )
    .unwrap();
    let mut body = keyed_body(&launch);
    body["require_idle"] = json!(true);
    let uri = "/sessions/busy-keyed/prompt/v2";
    let (status, first) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{first}");
    assert_eq!(first["error"]["code"], "busy");
    assert_eq!(first["error"]["details"]["receipt"]["outcome"], "refused");
    let (status, repeat) = call(router(st), post_json(uri, Some(TOKEN), body)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(repeat, first);
}

// The actual guard reads exact identity and composer state from this modeled
// transport. No live terminal or provider is used.
pub(super) fn guard_tmux(root: &Path, id: &str) -> PathBuf {
    let path = root.join("guard-tmux");
    fs::write(root.join("guard-id"), id).unwrap();
    fs::write(root.join("composer"), "").unwrap();
    fs::write(&path, r#"#!/usr/bin/env python3
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
if (root / 'transport-delay-ms').exists(): time.sleep(int((root / 'transport-delay-ms').read_text()) / 1000)
args = sys.argv[1:]
with (root / 'transport-calls').open('a') as out: out.write(json.dumps(args) + '\n')
record = json.loads((root / 'sessions' / (root / 'guard-id').read_text() / 'session.json').read_text())
if args[0] == 'show-environment':
    values = {'AGENT_SESSION_ID': record['id'], 'AGENT_SESSION_STATE_DIR': str(root), 'AGENT_SESSION_RUNTIME_ID': record['runtime']['launch_id']}
    keys = [key for key in args if key in values]
    if keys:
        for key in keys: print(key + '=' + values[key])
        sys.exit(0)
    sys.exit(1)
if args[0] == 'display-message' and args[-1] == '#{pane_width}':
    print(80)
    sys.exit(0)
if args[0] == 'capture-pane':
    text = (root / 'composer').read_text()
    print('────────────────────────────\n❯ ' + text + '\n────────────────────────────')
    sys.exit(0)
if args[0] == 'load-buffer': (root / 'buffer').write_bytes(pathlib.Path(args[-1]).read_bytes())
if args[0] == 'paste-buffer':
    (root / 'composer').write_bytes((root / 'buffer').read_bytes())
    if (root / 'owner-addition').exists():
        with (root / 'composer').open('a') as out: out.write(' owner addition')
if args[0] == 'send-keys':
    if args[-1] == 'BSpace':
        if (root / 'retain-paste').exists(): sys.exit(1)
        count = int(args[args.index('-N') + 1])
        text = (root / 'composer').read_text()
        (root / 'composer').write_text(text[:-count]); sys.exit(0)
    count_file = root / 'enter-count'
    count = int(count_file.read_text()) + 1 if count_file.exists() else 1
    count_file.write_text(str(count))
    if (root / 'stuck').exists() or ((root / 'swallow-first').exists() and count == 1): sys.exit(0)
    (root / 'submitted').write_text((root / 'composer').read_text())
    (root / 'composer').write_text('')
sys.exit(0)
"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn concurrent_duplicate_observes_unknown_until_owner_finishes() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), "concurrent");
    let st = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let (handle, mut commands) = codex_app_server::control_channel();
    st.codex_controls.lock().unwrap().insert(
        "concurrent".into(),
        CodexControlEntry {
            launch_id: launch.clone(),
            handle,
        },
    );
    let uri = "/sessions/concurrent/prompt/v2";
    let app = router(st.clone());
    let body = keyed_body(&launch);
    let first = tokio::spawn(call(app, post_json(uri, Some(TOKEN), body.clone())));
    let Some(codex_app_server::ControlCommand::Prompt { response, .. }) = commands.recv().await
    else {
        panic!("no dispatch")
    };
    let (status, pending) = call(router(st.clone()), post_json(uri, Some(TOKEN), body)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{pending}");
    assert_eq!(pending["error"]["details"]["receipt"]["outcome"], "unknown");
    let lookup = format!("{uri}/receipts/attempt-1?expected_session_incarnation={launch}");
    let (status, pending) = call(router(st.clone()), bearer_get(&lookup)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pending["data"]["receipt"]["outcome"], "unknown");
    assert!(commands.try_recv().is_err());
    response.send(Ok("turn-concurrent".into())).unwrap();
    assert_eq!(first.await.unwrap().0, StatusCode::OK);
    let (_, completed) = call(router(st), bearer_get(&lookup)).await;
    assert_eq!(completed["data"]["receipt"]["outcome"], "submitted");
}

#[tokio::test]
async fn keyed_validation_conflicts_and_missing_lookup_are_typed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_codex_app_server_session(tmp.path(), "validation");
    let st = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let uri = "/sessions/validation/prompt/v2";
    for invalid in [
        "".to_string(),
        "x".repeat(129),
        "invalid/id".into(),
        "has space".into(),
        "非ascii".into(),
    ] {
        let mut body = keyed_body(&launch);
        body["request_id"] = json!(invalid);
        let (status, body) = call(router(st.clone()), post_json(uri, Some(TOKEN), body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"]["code"], "invalid-request-id");
    }
    let lookup = format!("{uri}/receipts/attempt-1?expected_session_incarnation={launch}");
    let (status, body) = call(router(st.clone()), bearer_get(&lookup)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "prompt-receipt-not-found");
    let mut body = keyed_body(&launch);
    body["text"] = json!("");
    let (status, refused) = call(router(st.clone()), post_json(uri, Some(TOKEN), body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["error"]["details"]["receipt"]["code"],
        "empty-prompt"
    );
    let (status, body) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), keyed_body(&launch)),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "request-id-conflict");
    let (_, original) = call(router(st), bearer_get(&lookup)).await;
    assert_eq!(original["data"]["receipt"]["code"], "empty-prompt");
}

#[tokio::test]
async fn stale_incarnation_receipt_remains_readable_after_runtime_replacement() {
    let tmp = tempfile::TempDir::new().unwrap();
    seed_codex_app_server_session(tmp.path(), "replaced");
    let st = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));
    let uri = "/sessions/replaced/prompt/v2";
    let body = keyed_body("previous-launch");
    let (status, first) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{first}");
    assert_eq!(
        first["error"]["details"]["receipt"]["code"],
        "session-incarnation-conflict"
    );
    let lookup = format!("{uri}/receipts/attempt-1?expected_session_incarnation=previous-launch");
    let (_, historical) = call(router(st.clone()), bearer_get(&lookup)).await;
    assert_eq!(
        historical["data"]["receipt"],
        first["error"]["details"]["receipt"]
    );
    let (_, repeat) = call(router(st), post_json(uri, Some(TOKEN), body)).await;
    assert_eq!(repeat, first);
}

fn make_idle(context: &CliContext, id: &str, launch: &str) {
    let record = load_session_record(context, id).unwrap();
    activity::activate_runtime(context, &record).unwrap();
    let conversation = record
        .provider_resume
        .as_ref()
        .map(|resume| &resume.session_id);
    for (event_id, kind) in [
        ("idle-start", "turn_started"),
        ("idle-done", "turn_completed"),
    ] {
        let event = serde_json::from_value(json!({
            "schema_version":activity::TURN_EVENT_VERSION, "event_id":event_id,
            "runtime_id":launch, "provider":record.agent, "provider_turn_id":"idle-turn",
            "provider_session_id":conversation, "kind":kind, "confidence":"authoritative"
        }))
        .unwrap();
        activity::ingest_event(context, id, event).unwrap();
    }
}

fn age_idle(state: &ServeState, id: &str) {
    let activity_path = session_dir(&state.context, id).join("activity.json");
    let mut activity: Value = serde_json::from_slice(&fs::read(&activity_path).unwrap()).unwrap();
    assert_eq!(activity["state"]["phase"], "waiting");
    activity["state"]["phase_changed_at"] = json!("2000-01-01T00:00:00Z");
    fs::write(activity_path, activity.to_string()).unwrap();
}

fn age_idle_dispatch(state: &ServeState, id: &str, extension: &str) {
    const OLD_SECONDS: u64 = 946684800;
    age_idle(state, id);
    let dir = session_dir(&state.context, id);
    let evidence_path = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == extension))
        .unwrap();
    let mut evidence: Value = serde_json::from_slice(&fs::read(&evidence_path).unwrap()).unwrap();
    evidence["dispatched_at"] = json!(OLD_SECONDS);
    fs::write(&evidence_path, evidence.to_string()).unwrap();
    fs::File::open(evidence_path)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(OLD_SECONDS))
        .unwrap();
}

fn acknowledge_guarded_claude(
    state: &ServeState,
    dir: &Path,
    id: &str,
    launch: &str,
) -> tokio::task::JoinHandle<()> {
    let submitted = dir.join("submitted");
    let context = state.context.clone();
    let id = id.to_owned();
    let event = claude_turn_started_event(launch, "fixture-prompt", "fixture-turn");
    tokio::spawn(async move {
        wait_for_file(&submitted).await;
        tokio::task::spawn_blocking(move || {
            activity::ingest_event(&context, &id, event).unwrap();
        })
        .await
        .unwrap();
    })
}

#[tokio::test]
async fn idle_guard_preserves_draft_and_can_submit_with_a_fresh_attempt() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "idle-keyed");
    let st = state(
        tmp.path(),
        Some(TOKEN),
        guard_tmux(tmp.path(), "idle-keyed"),
    );
    make_idle(&st.context, "idle-keyed", &launch);
    fs::write(tmp.path().join("composer"), "existing user draft").unwrap();
    let uri = "/sessions/idle-keyed/prompt/v2";
    let mut body = keyed_body(&launch);
    body["require_idle"] = json!(true);
    let (status, refusal) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["error"]["code"], "busy");
    assert_eq!(
        fs::read_to_string(tmp.path().join("composer")).unwrap(),
        "existing user draft"
    );
    assert!(!tmp.path().join("submitted").exists());
    fs::write(tmp.path().join("composer"), "").unwrap();
    let (_, still_refused) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), body.clone()),
    )
    .await;
    assert_eq!(still_refused, refusal);
    body["request_id"] = json!("attempt-2");
    let hook = acknowledge_guarded_claude(&st, tmp.path(), "idle-keyed", &launch);
    let (status, submitted) = call(router(st), post_json(uri, Some(TOKEN), body)).await;
    assert_eq!(status, StatusCode::OK, "{submitted}");
    hook.await.unwrap();
    assert_eq!(submitted["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(
        fs::read_to_string(tmp.path().join("submitted")).unwrap(),
        "inspect the workspace"
    );
}

#[tokio::test]
async fn unobservable_idle_fails_closed_without_pasting() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "unobservable");
    let st = state(
        tmp.path(),
        Some(TOKEN),
        guard_tmux(tmp.path(), "unobservable"),
    );
    let mut body = keyed_body(&launch);
    body["require_idle"] = json!(true);
    let (status, refusal) = call(
        router(st),
        post_json("/sessions/unobservable/prompt/v2", Some(TOKEN), body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refusal}");
    assert_eq!(refusal["error"]["details"]["receipt"]["outcome"], "refused");
    assert_eq!(refusal["error"]["code"], "send-idle-unobservable");
    assert!(!tmp.path().join("submitted").exists());
    assert!(!tmp.path().join("buffer").exists());
}

#[tokio::test]
async fn fenced_structured_prompt_requires_exact_body_shape() {
    let tmp = tempfile::TempDir::new().unwrap();
    let st = state(tmp.path(), Some(TOKEN), empty_composer_tmux(tmp.path()));

    for body in [
        json!({ "text": "missing the required fence" }),
        json!({
            "text": "misspelled fence",
            "expected_session_incarnaton": "launch-missing",
        }),
        json!({
            "text": "unexpected field",
            "expected_session_incarnation": "launch-missing",
            "unexpected": true,
        }),
    ] {
        let (status, body) = call(
            router(st.clone()),
            post_json("/sessions/missing/prompt/v2", Some(TOKEN), body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body={body}");
        assert_eq!(body["error"]["code"], "invalid-json-body");
    }
}

#[tokio::test]
async fn idle_claude_guard_retries_swallowed_enter_without_residue() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "swallowed");
    let st = state(tmp.path(), Some(TOKEN), guard_tmux(tmp.path(), "swallowed"));
    make_idle(&st.context, "swallowed", &launch);
    fs::write(tmp.path().join("swallow-first"), "").unwrap();
    // Exercise admission and retry round trips on a slower transport. Every
    // tmux call pays this delay, and the whole send shares a 15 s guarded
    // deadline, so a larger delay races that deadline on slower runners.
    fs::write(tmp.path().join("transport-delay-ms"), "40").unwrap();
    let mut body = keyed_body(&launch);
    body["require_idle"] = json!(true);
    let uri = "/sessions/swallowed/prompt/v2";
    let hook = acknowledge_guarded_claude(&st, tmp.path(), "swallowed", &launch);
    let (status, result) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    hook.await.unwrap();
    assert_eq!(result["data"]["receipt"]["outcome"], "submitted");
    assert_eq!(
        fs::read_to_string(tmp.path().join("submitted")).unwrap(),
        "inspect the workspace"
    );
    assert_eq!(fs::read_to_string(tmp.path().join("composer")).unwrap(), "");
    assert_eq!(
        fs::read_to_string(tmp.path().join("enter-count")).unwrap(),
        "2"
    );
    let (_, replay) = call(router(st), post_json(uri, Some(TOKEN), body)).await;
    assert_eq!(replay, result);
    assert_eq!(
        fs::read_to_string(tmp.path().join("enter-count")).unwrap(),
        "2"
    );
}

#[tokio::test]
async fn idle_claude_guard_cleans_stuck_prompt_and_returns_terminal_receipt() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "stuck");
    let st = state(tmp.path(), Some(TOKEN), guard_tmux(tmp.path(), "stuck"));
    make_idle(&st.context, "stuck", &launch);
    fs::write(tmp.path().join("stuck"), "").unwrap();
    let mut body = keyed_body(&launch);
    body["require_idle"] = json!(true);
    let uri = "/sessions/stuck/prompt/v2";
    let (status, result) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert_eq!(result["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(
        result["error"]["details"]["receipt"]["composer_cleanup"],
        json!({"cleared":true,"remaining_input":"empty"})
    );
    // Enter was pressed before cleanup emptied the composer, so the provider
    // may still take the prompt: the receipt must not claim it was not sent.
    assert!(tmp.path().join("enter-count").exists());
    assert!(result["error"]["details"].get("not_sent").is_none());
    assert_eq!(fs::read_to_string(tmp.path().join("composer")).unwrap(), "");
    assert!(!tmp.path().join("submitted").exists());
    let (_, replay) = call(router(st), post_json(uri, Some(TOKEN), body)).await;
    assert_eq!(replay, result);
}

#[tokio::test]
async fn idle_claude_guard_reports_changed_composer_without_erasing_owner_input() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "changed");
    let st = state(tmp.path(), Some(TOKEN), guard_tmux(tmp.path(), "changed"));
    make_idle(&st.context, "changed", &launch);
    fs::write(tmp.path().join("owner-addition"), "").unwrap();
    let mut body = keyed_body(&launch);
    body["require_idle"] = json!(true);
    let (status, result) = call(
        router(st),
        post_json("/sessions/changed/prompt/v2", Some(TOKEN), body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert_eq!(result["error"]["details"]["receipt"]["outcome"], "unknown");
    assert_eq!(
        result["error"]["details"]["receipt"]["composer_cleanup"],
        json!({"cleared":false,"remaining_input":"different_text"})
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("composer")).unwrap(),
        "inspect the workspace owner addition"
    );
    assert!(!tmp.path().join("submitted").exists());
}

#[tokio::test]
async fn unkeyed_idle_claude_guard_returns_unknown_with_cleanup() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "unkeyed-stuck");
    let st = state(
        tmp.path(),
        Some(TOKEN),
        guard_tmux(tmp.path(), "unkeyed-stuck"),
    );
    make_idle(&st.context, "unkeyed-stuck", &launch);
    fs::write(tmp.path().join("stuck"), "").unwrap();
    let body = json!({"text":"inspect the workspace", "expected_session_incarnation":launch,
        "require_idle":true});
    let (status, result) = call(
        router(st),
        post_json("/sessions/unkeyed-stuck/prompt/v2", Some(TOKEN), body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert_eq!(result["error"]["code"], "structured-prompt-outcome-unknown");
    assert_eq!(result["error"]["details"]["cleared"], true);
    assert_eq!(result["error"]["details"]["remaining_input"], "empty");
    assert!(result["error"]["details"].get("receipt").is_none());
    assert_eq!(fs::read_to_string(tmp.path().join("composer")).unwrap(), "");
    assert!(!tmp.path().join("submitted").exists());
}

#[test]
fn structured_prompt_waits_for_control_startup_before_record_lock() {
    control_fixture::run_short(
        exercise_structured_prompt_waits_for_control_startup_before_record_lock,
    );
}

async fn exercise_structured_prompt_waits_for_control_startup_before_record_lock(root: &Path) {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use tokio_tungstenite::tungstenite::Message;
    let id = "startup-prompt";
    let launch_id = seed_codex_app_server_session(root, id);
    let st = state(root, Some(TOKEN), empty_composer_tmux(root));
    let attachment_dir = crate::session_dir(&st.context, id).join("attachments");
    fs::create_dir(&attachment_dir).unwrap();
    let image_path = attachment_dir.join("first.png");
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+WjmQAAAAASUVORK5CYII=";
    fs::write(&image_path, STANDARD.decode(png).unwrap()).unwrap();
    let prompt = format!("'{}'", image_path.display());
    let captured_input = Arc::new(StdMutex::new(None));
    let server_input = captured_input.clone();
    let record = load_session_record(&st.context, id).unwrap();
    codex_app_server::replace_thread_binding(&record, "startup-thread").unwrap();
    let listener = tokio::net::UnixListener::bind(root.join("startup-prompt.sock")).unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        while let Some(Ok(message)) = socket.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let request: Value = serde_json::from_str(&text).unwrap();
            let Some(request_id) = request.get("id") else {
                continue;
            };
            let result = match request["method"].as_str().unwrap() {
                "initialize" | "thread/resume" => json!({}),
                "thread/loaded/list" => json!({"data": ["startup-thread"]}),
                "account/rateLimits/read" => json!({"rateLimits": {}}),
                "turn/start" => {
                    *server_input.lock().unwrap() = Some(request["params"]["input"].clone());
                    json!({"turn": {"id": "startup-turn"}})
                }
                method => panic!("unexpected request: {method}"),
            };
            socket
                .send(Message::Text(
                    json!({"id": request_id, "result": result})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
        }
    });
    let (handle, commands, ready) = codex_app_server::starting_control_channel();
    let submit_state = st.clone();
    let submission = tokio::spawn(async move {
        tokio::time::timeout(
            Duration::from_secs(2),
            submit_structured_prompt_locked(
                &submit_state,
                id,
                &launch_id,
                StructuredPromptGuards::default(),
                &handle,
                &prompt,
            ),
        )
        .await
    });
    // Registering a control is not startup readiness. Queue the first
    // request before the real worker persists its loaded thread, as a
    // create can do immediately after account binding.
    tokio::time::timeout(Duration::from_secs(2), async {
        while commands.is_empty() && ready.receiver_count() == 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let control = tokio::spawn(codex_app_server::run_control(
        st.context.clone(),
        record,
        commands,
        ready,
    ));
    let result = submission.await.unwrap();
    control.abort();
    let _ = control.await;
    server.abort();
    let _ = server.await;
    assert!(
        matches!(result, Ok(Ok(_))),
        "first prompt must acknowledge without blocking startup record persistence: {result:?}"
    );
    assert_eq!(
        captured_input.lock().unwrap().take().unwrap(),
        json!([{"type":"image", "url":format!("data:image/png;base64,{png}")}])
    );
    assert_eq!(
        load_session_record(&st.context, id)
            .unwrap()
            .provider_resume
            .unwrap()
            .session_id,
        "startup-thread"
    );
}

/// Stub the inventory and exact identity probe. Delegate composer, provider,
/// and stopped-runtime outcome probes to the original fixture.
fn observe_fixture_pane(tmux: &Path, session: &str, pane: u32) {
    let transport = tmux.with_extension("transport");
    fs::rename(tmux, &transport).unwrap();
    let session = shell_words::quote(session);
    let program = shell_words::quote(transport.to_str().unwrap());
    executable(
        tmux,
        &format!(
            r#"#!/bin/sh
case "$1:$*" in
    list-panes:*) printf '%s|1|99|$%s|100|%%%s|%s|0|0\n' {session} {pane} {pane} {pane}; exit 0 ;;
    display-message:*'#{{pid}}|'*) printf '99|$%s|100|%%%s|%s\n' {pane} {pane} {pane}; exit 0 ;;
esac
exec {program} "$@"
"#
        ),
    );
}

#[tokio::test]
async fn keyed_claude_prompt_refused_before_paste_is_not_unknown() {
    let tmp = tempfile::TempDir::new().unwrap();
    let launch = seed_claude_prompt_session(tmp.path(), "not-running");
    let tmux = tmp.path().join("dead-tmux");
    fs::write(&tmux, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let st = state(tmp.path(), Some(TOKEN), tmux);
    let (_, result) = call(
        router(st),
        post_json(
            "/sessions/not-running/prompt/v2",
            Some(TOKEN),
            keyed_body(&launch),
        ),
    )
    .await;
    let receipt = &result["error"]["details"]["receipt"];
    assert_eq!(receipt["outcome"], "refused", "{result}");
    assert_eq!(receipt["code"], "session-not-running", "{result}");
}

#[tokio::test]
async fn exact_joined_multiline_pane_clear_needs_provider_proof() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    let id = "multiline-proof";
    let launch = seed_claude_prompt_session(root, id);
    let tmux = guard_tmux(root, id);
    observe_fixture_pane(&tmux, "hs-claude-multiline-proof", 1);
    let st = state(root, Some(TOKEN), tmux);
    make_idle(&st.context, id, &launch);
    let mut body = keyed_body(&launch);
    body["require_idle"] = json!(true);
    body["text"] = json!("first line\nsecond line");
    let (status, response) = call(
        router(st),
        post_json("/sessions/multiline-proof/prompt/v2", Some(TOKEN), body),
    )
    .await;
    assert_eq!(fs::read_to_string(root.join("enter-count")).unwrap(), "1");
    assert_eq!(fs::read_to_string(root.join("composer")).unwrap(), "");
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(
        response["error"]["details"]["receipt"]["outcome"],
        "unknown"
    );
}

#[tokio::test]
async fn cleanup_receipt_retained_paste_replays_without_dispatch() {
    for (idle, expected) in [
        (false, StatusCode::INTERNAL_SERVER_ERROR),
        (true, StatusCode::CONFLICT),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let launch = seed_claude_prompt_session(root, "retained");
        let st = state(root, Some(TOKEN), guard_tmux(root, "retained"));
        make_idle(&st.context, "retained", &launch);
        fs::write(root.join("stuck"), "").unwrap();
        fs::write(root.join("retain-paste"), "").unwrap();
        let mut body = keyed_body(&launch);
        body["require_idle"] = json!(idle);
        let uri = "/sessions/retained/prompt/v2";
        let post = || post_json(uri, Some(TOKEN), body.clone());
        let (status, first) = call(router(st.clone()), post()).await;
        assert_eq!(status, expected, "{first}");
        let receipt = &first["error"]["details"]["receipt"];
        assert_eq!(receipt["outcome"], "unknown", "{first}");
        assert_eq!(receipt["code"], "structured-prompt-outcome-unknown");
        assert_eq!(
            receipt["composer_cleanup"],
            json!({"cleared":false,"remaining_input":"pasted_text"})
        );
        assert_eq!(
            call(router(st.clone()), post()).await,
            (status, first.clone())
        );
        let lookup = format!("{uri}/receipts/attempt-1?expected_session_incarnation={launch}");
        let (status, read) = call(router(st), bearer_get(&lookup)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(&read["data"]["receipt"], receipt);
        assert_eq!(
            fs::read_to_string(root.join("composer")).unwrap(),
            body["text"].as_str().unwrap()
        );
        assert_eq!(fs::read_to_string(root.join("enter-count")).unwrap(), "2");
        assert_eq!(
            fs::read_to_string(root.join("transport-calls"))
                .unwrap()
                .matches("\"paste-buffer\"")
                .count(),
            1
        );
    }
}
