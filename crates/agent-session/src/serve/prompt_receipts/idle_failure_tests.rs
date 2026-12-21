use super::*;
use codex_app_server::guarded::IdleReason;
use pretty_assertions::{assert_eq, assert_ne};

#[tokio::test]
async fn native_idle_reason_survives_durable_refusal_and_lookup() {
    let temp = tempfile::TempDir::new().unwrap();
    let context = CliContext {
        state_dir: temp.path().to_path_buf(),
        host: None,
    };
    fs::create_dir_all(session_dir(&context, "fixture-session")).unwrap();
    let receipt = Receipt::unknown(
        "fixture-session".into(),
        "runtime-one".into(),
        "attempt-one".into(),
    );
    let store::ClaimResult::New(claim) = store::claim(
        &context,
        receipt.clone(),
        &store::fingerprint("synthetic notice", true),
    )
    .unwrap() else {
        panic!("new claim")
    };
    let error = IdleReason::ThreadReadRpcFailed.annotate(CliError::runtime(
        "send-idle-unobservable",
        "native idle unavailable",
        Some(json!({"stage":"admission", "pasted":false, "submitted":false})),
    ));
    let result = classify(terminal::failure(error), receipt.clone()).await;
    assert_eq!(result.receipt.outcome, Outcome::Refused);
    store::finish(claim, &result).unwrap();
    let loaded = store::lookup(&context, &receipt).unwrap().unwrap();
    let response = loaded.response("fixture-machine");
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        value["error"]["details"]["receipt"]["native_idle_reason"],
        "thread_read_rpc_failed"
    );
    assert_eq!(
        value["error"]["hint"],
        IdleReason::ThreadReadRpcFailed.hint()
    );
    assert_eq!(
        loaded.receipt.code.as_deref(),
        Some("send-idle-unobservable")
    );
}

#[tokio::test]
async fn native_idle_refusal_record_drops_unrecognized_reason_content() {
    let receipt = Receipt::unknown(
        "fixture-session".into(),
        "runtime-one".into(),
        "attempt-one".into(),
    );
    let response = terminal::failure(CliError::runtime(
        "send-idle-unobservable",
        "idle unavailable",
        Some(
            json!({"stage":"admission", "pasted":false, "submitted":false,
            "native_idle_reason":"private-provider-status"}),
        ),
    ));
    let result = classify(response, receipt).await;
    let bytes = serde_json::to_string(&result).unwrap();
    assert!(!bytes.contains("private-provider-status"));
    assert!(result.receipt.native_idle_reason.is_none());
}

#[test]
fn independent_keyed_attempts_share_one_runtime_boundary() {
    use idle_boundary::Store;
    let temp = tempfile::TempDir::new().unwrap();
    let context = CliContext {
        state_dir: temp.path().to_path_buf(),
        host: None,
    };
    let id = "boundary-fixture";
    let incarnation = "fixture-launch";
    fs::create_dir_all(session_dir(&context, id)).unwrap();
    let observation = idle_observation("binding-one", 0, "initial-turn");
    let boundary = {
        let lock = crate::acquire_session_record_lock(&context, id).unwrap();
        Store::new(&context, id, incarnation, &lock)
            .observe(observation.clone())
            .unwrap()
            .unwrap()
    };
    let start = std::sync::Barrier::new(2);
    let mut admitted = std::thread::scope(|scope| {
        ["attempt-one", "attempt-two"]
            .map(|request_id| {
                let context = &context;
                let start = &start;
                let observation = &observation;
                let token = &boundary.token;
                scope.spawn(move || {
                    start.wait();
                    let receipt =
                        Receipt::unknown(id.into(), incarnation.into(), request_id.into());
                    let fingerprint = store::fingerprint("fixture prompt", true);
                    let store::ClaimResult::New(_claim) =
                        store::claim(context, receipt, &fingerprint).unwrap()
                    else {
                        panic!("each request has its own key");
                    };
                    let lock = crate::acquire_session_record_lock(context, id).unwrap();
                    let store = Store::new(context, id, incarnation, &lock);
                    store
                        .consume(token, observation)
                        .map_err(|error| error.code().to_owned())
                })
            })
            .map(|thread| thread.join().unwrap())
    });
    admitted.sort();
    assert_eq!(admitted, [Ok(()), Err("stale-idle-ready-boundary".into())]);
    assert_eq!(
        idle_boundary::projected(&context, id, incarnation, &observation.binding).unwrap(),
        None
    );
}

fn idle_observation(binding: &str, position: u64, turn: &str) -> idle_boundary::IdleObservation {
    idle_boundary::IdleObservation {
        binding: store::digest(&binding),
        conversation: store::digest(&"fixture-conversation"),
        position,
        turn: store::digest(&turn),
    }
}

fn boundary_context(temp: &tempfile::TempDir) -> CliContext {
    let context = CliContext {
        state_dir: temp.path().to_path_buf(),
        host: None,
    };
    fs::create_dir_all(session_dir(&context, "boundary-fixture")).unwrap();
    context
}

#[test]
fn idle_ready_boundary_requires_turn_progress_after_consumption() {
    use idle_boundary::{Store, projected};

    let temp = tempfile::TempDir::new().unwrap();
    let context = boundary_context(&temp);
    let id = "boundary-fixture";
    let incarnation = "runtime-one";
    let initial = idle_observation("control-one", 1, "turn-one");
    let first = {
        let lock = crate::acquire_session_record_lock(&context, id).unwrap();
        let store = Store::new(&context, id, incarnation, &lock);
        let first = store.observe(initial.clone()).unwrap().unwrap();
        assert_eq!(store.observe(initial.clone()).unwrap(), Some(first.clone()));
        assert_eq!(
            projected(&context, id, incarnation, &initial.binding).unwrap(),
            Some(first.clone())
        );
        store.consume(&first.token, &initial).unwrap();
        first
    };

    // A new context and lock see the same durable, consumed boundary.
    let restarted = boundary_context(&temp);
    let lock = crate::acquire_session_record_lock(&restarted, id).unwrap();
    let store = Store::new(&restarted, id, incarnation, &lock);
    assert_eq!(
        projected(&restarted, id, incarnation, &initial.binding).unwrap(),
        None
    );
    assert_eq!(
        store.check(&first.token).unwrap_err().code(),
        "stale-idle-ready-boundary"
    );
    store.invalidate().unwrap();
    assert_eq!(store.observe(initial.clone()).unwrap(), None);
    let rebound = idle_observation("control-two", 1, "turn-one");
    assert_eq!(store.observe(rebound).unwrap(), None);
    let regressed = idle_observation("control-one", 0, "previous-turn");
    assert_eq!(
        store.observe(regressed).unwrap_err().code(),
        "idle-ready-boundary-inconsistent"
    );
    let non_advancing = idle_observation("control-one", 1, "different-turn");
    assert_eq!(
        store.observe(non_advancing).unwrap_err().code(),
        "idle-ready-boundary-inconsistent"
    );
    let backwards_same_turn = idle_observation("control-one", 0, "turn-one");
    assert_eq!(
        store.observe(backwards_same_turn).unwrap_err().code(),
        "idle-ready-boundary-inconsistent"
    );

    let completed = idle_observation("control-two", 2, "turn-two");
    let second = store.observe(completed.clone()).unwrap().unwrap();
    assert_eq!(first.generation, "1");
    assert_eq!(second.generation, "2");
    assert_ne!(first.token, second.token);
    assert_eq!(
        store.check(&first.token).unwrap_err().code(),
        "stale-idle-ready-boundary"
    );
    store.consume(&second.token, &completed).unwrap();
}

#[test]
fn idle_ready_boundary_rejects_a_turn_that_advanced_before_submit() {
    use idle_boundary::{Store, projected};

    let temp = tempfile::TempDir::new().unwrap();
    let context = boundary_context(&temp);
    let id = "boundary-fixture";
    let incarnation = "runtime-one";
    let initial = idle_observation("control-one", 1, "turn-one");
    let completed = idle_observation("control-one", 2, "turn-two");
    let lock = crate::acquire_session_record_lock(&context, id).unwrap();
    let store = Store::new(&context, id, incarnation, &lock);
    let first = store.observe(initial.clone()).unwrap().unwrap();

    let stale = store.consume(&first.token, &completed).unwrap_err();
    assert_eq!(stale.code(), "stale-idle-ready-boundary");
    assert_eq!(
        stale.details(),
        Some(&json!({"stage":"admission","pasted":false,"submitted":false,"dispatched":false}))
    );
    assert_eq!(
        projected(&context, id, incarnation, &initial.binding).unwrap(),
        None
    );
    let second = store.observe(completed.clone()).unwrap().unwrap();
    assert_eq!(second.generation, "2");
    assert_ne!(first.token, second.token);
    store.consume(&second.token, &completed).unwrap();
}

#[test]
fn idle_ready_boundary_invalidates_on_binding_or_incarnation_change() {
    use idle_boundary::{Store, projected};

    let temp = tempfile::TempDir::new().unwrap();
    let context = boundary_context(&temp);
    let id = "boundary-fixture";
    let initial = idle_observation("control-one", 1, "turn-one");
    let rebound = idle_observation("control-two", 1, "turn-one");
    let lock = crate::acquire_session_record_lock(&context, id).unwrap();
    let store = Store::new(&context, id, "runtime-one", &lock);
    let first = store.observe(initial.clone()).unwrap().unwrap();

    assert_eq!(
        projected(&context, id, "runtime-one", &rebound.binding).unwrap(),
        None
    );
    assert_eq!(
        store.consume(&first.token, &rebound).unwrap_err().code(),
        "stale-idle-ready-boundary"
    );
    let second = store.observe(rebound.clone()).unwrap().unwrap();
    assert_eq!(second.generation, "2");
    assert_ne!(first.token, second.token);
    store.invalidate().unwrap();
    assert_eq!(
        store.check(&second.token).unwrap_err().code(),
        "stale-idle-ready-boundary"
    );
    let renewed = store.observe(rebound.clone()).unwrap().unwrap();
    assert_eq!(renewed.generation, "3");

    let replaced = Store::new(&context, id, "runtime-two", &lock);
    assert_eq!(
        projected(&context, id, "runtime-two", &rebound.binding).unwrap(),
        None
    );
    assert_eq!(
        replaced
            .consume(&renewed.token, &rebound)
            .unwrap_err()
            .code(),
        "stale-idle-ready-boundary"
    );
    let next = replaced.observe(rebound.clone()).unwrap().unwrap();
    assert_eq!(next.generation, "1");
    assert_ne!(renewed.token, next.token);
    assert_eq!(
        projected(&context, id, "runtime-one", &rebound.binding).unwrap(),
        None
    );
    replaced.consume(&next.token, &rebound).unwrap();
}

#[test]
fn idle_ready_boundary_refuses_to_replace_an_unreadable_record() {
    use idle_boundary::{Store, projected};

    let temp = tempfile::TempDir::new().unwrap();
    let context = boundary_context(&temp);
    let id = "boundary-fixture";
    let incarnation = "runtime-one";
    let observation = idle_observation("control-one", 0, "initial-turn");
    let path = session_dir(&context, id).join("idle-ready-boundary.json");
    fs::write(&path, b"null").unwrap();
    let lock = crate::acquire_session_record_lock(&context, id).unwrap();
    let store = Store::new(&context, id, incarnation, &lock);

    assert_eq!(
        store.observe(observation.clone()).unwrap_err().code(),
        "idle-ready-boundary-unavailable"
    );
    assert_eq!(
        store
            .consume("attempted-token", &observation)
            .unwrap_err()
            .code(),
        "idle-ready-boundary-unavailable"
    );
    assert!(projected(&context, id, incarnation, &observation.binding).is_err());
    assert_eq!(fs::read(path).unwrap(), b"null");
}

#[test]
fn claude_prior_position_requires_matching_identity_turn_and_forward_time() {
    let temp = tempfile::TempDir::new().unwrap();
    let context = boundary_context(&temp);
    let lock = crate::acquire_session_record_lock(&context, "boundary-fixture").unwrap();
    let store = idle_boundary::Store::new(&context, "boundary-fixture", "runtime-one", &lock);
    let prior = idle_observation("control-one", 10, "turn-one");
    store.observe(prior.clone()).unwrap().unwrap();
    let mut completed = prior.clone();
    completed.position = 20;
    assert_eq!(store.prior_position(&completed).unwrap(), Some(10));
    let mut different_binding = completed.clone();
    different_binding.binding = store::digest(&"other-binding");
    let mut different_conversation = completed.clone();
    different_conversation.conversation = store::digest(&"other-conversation");
    let mut different_turn = completed.clone();
    different_turn.turn = store::digest(&"other-turn");
    let mut backwards = completed;
    backwards.position = 9;
    for observation in [
        different_binding,
        different_conversation,
        different_turn,
        backwards,
    ] {
        assert_eq!(store.prior_position(&observation).unwrap(), None);
    }
}

#[test]
fn idle_ready_boundary_refuses_inconsistent_fresh_evidence() {
    use idle_boundary::{Store, projected};

    let temp = tempfile::TempDir::new().unwrap();
    let context = boundary_context(&temp);
    let id = "boundary-fixture";
    let lock = crate::acquire_session_record_lock(&context, id).unwrap();
    let store = Store::new(&context, id, "runtime-one", &lock);
    let prior = idle_observation("control-one", 10, "turn-one");
    let boundary = store.observe(prior.clone()).unwrap().unwrap();
    store.invalidate().unwrap();
    assert_eq!(
        projected(&context, id, "runtime-one", &prior.binding).unwrap(),
        None
    );

    // A later completion of the same turn moves its position: the fresh
    // evidence neither reuses nor advances the stored watermark, so the
    // refresh refuses with a named, actionable reason instead of silently
    // invalidating the boundary.
    let moved = idle_observation("control-one", 20, "turn-one");
    let refused = store.observe(moved);
    assert_eq!(
        refused.as_ref().err().map(|error| error.code()),
        Some("idle-ready-boundary-inconsistent")
    );
    let refusal = refused.unwrap_err();
    assert!(
        refusal
            .clone()
            .into_inner()
            .hint
            .is_some_and(|hint| !hint.is_empty()),
        "the refusal must carry an actionable hint"
    );
    assert_eq!(
        projected(&context, id, "runtime-one", &prior.binding).unwrap(),
        None
    );
    assert_eq!(
        store.check(&boundary.token).unwrap_err().code(),
        "stale-idle-ready-boundary"
    );

    // A regressed position for the same turn and a successor turn whose
    // position does not advance the watermark refuse the same way.
    let backwards = idle_observation("control-one", 5, "turn-one");
    assert_eq!(
        store.observe(backwards).unwrap_err().code(),
        "idle-ready-boundary-inconsistent"
    );
    let stalled = idle_observation("control-one", 3, "turn-two");
    assert_eq!(
        store.observe(stalled).unwrap_err().code(),
        "idle-ready-boundary-inconsistent"
    );

    // Consistent fresh evidence still re-establishes the boundary with a
    // fresh generation; the refused observations never wrote a record.
    let advanced = idle_observation("control-one", 30, "turn-two");
    let renewed = store.observe(advanced).unwrap().unwrap();
    assert_eq!(renewed.generation, "2");
    assert_ne!(renewed.token, boundary.token);
}

fn native_failure(code: &str, stage: &str, dispatched: bool, submitted: Value) -> Response {
    terminal::failure(CliError::runtime(
        code,
        "native guarded input could not be verified",
        Some(json!({"stage":stage, "pasted":false, "submitted":submitted,
            "dispatched":dispatched, "acknowledged":false})),
    ))
}

#[tokio::test]
async fn nothing_sent_failure_is_refused_at_any_stage() {
    // Codex claimed-stage refusal and the agy bridge refusals that wrote nothing.
    for code in [
        "send-native-unconfirmed",
        "send-session-not-idle",
        "send-identity-mismatch",
        "agy-bridge-unavailable",
    ] {
        let receipt = Receipt::unknown("session".into(), "launch".into(), "attempt".into());
        let result = classify(
            native_failure(code, "claimed", false, json!(false)),
            receipt,
        )
        .await;
        assert_eq!(result.receipt.outcome, Outcome::Refused, "{code}");
        assert_eq!(result.receipt.code.as_deref(), Some(code));
    }
}

#[tokio::test]
async fn dispatched_or_unproven_failure_stays_unknown() {
    // agy `Unconfirmed` dispatched; a missing or null `submitted` proves nothing.
    let cases = [
        native_failure("send-native-unconfirmed", "submit", true, Value::Null),
        native_failure("send-native-unconfirmed", "claimed", false, Value::Null),
        terminal::failure(CliError::runtime(
            "send-native-unconfirmed",
            "native guarded input could not be verified",
            Some(json!({"stage":"claimed", "pasted":false, "dispatched":false})),
        )),
        // No `dispatched` flag outside admission: nothing proves nothing was sent.
        terminal::failure(CliError::runtime(
            "send-native-unconfirmed",
            "native guarded input could not be verified",
            Some(json!({"stage":"claimed", "pasted":false, "submitted":false})),
        )),
    ];
    for response in cases {
        let receipt = Receipt::unknown("session".into(), "launch".into(), "attempt".into());
        let result = classify(response, receipt).await;
        assert_eq!(result.receipt.outcome, Outcome::Unknown);
    }
}

#[tokio::test]
async fn submitted_receipt_carries_the_proof_and_old_receipts_still_load() {
    for (proof, name) in [
        (DeliveryProof::HookTurn, "hook_turn"),
        (DeliveryProof::BridgeAck, "bridge_ack"),
    ] {
        let receipt = Receipt::unknown("session".into(), "launch".into(), "attempt".into());
        let response = envelope_ok(json!({"submitted":true, "delivery_proof":proof}));
        let result = classify(response, receipt).await;
        assert_eq!(result.receipt.outcome, Outcome::Submitted);
        assert_eq!(result.receipt.delivery_proof, Some(proof));
        assert_eq!(
            serde_json::to_value(&result.receipt).unwrap()["delivery_proof"],
            name
        );
    }
    let mut old =
        serde_json::to_value(Receipt::unknown("s".into(), "l".into(), "a".into())).unwrap();
    assert!(old.get("delivery_proof").is_none());
    old["outcome"] = json!("submitted");
    let loaded: Receipt = serde_json::from_value(old).unwrap();
    assert_eq!(loaded.delivery_proof, None);
}

#[tokio::test]
async fn post_paste_refusal_requires_a_proven_empty_baseline_in_the_receipt_store() {
    for (cleared, remaining, outcome) in [
        (false, "pasted_text", Outcome::Unknown),
        (true, "different_text", Outcome::Unknown),
        (true, "empty", Outcome::Refused),
    ] {
        let temp = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: temp.path().to_path_buf(),
            host: None,
        };
        fs::create_dir_all(session_dir(&context, "fixture-session")).unwrap();
        let receipt = Receipt::unknown(
            "fixture-session".into(),
            "runtime-one".into(),
            "guarded-attempt".into(),
        );
        let store::ClaimResult::New(claim) = store::claim(
            &context,
            receipt.clone(),
            &store::fingerprint("synthetic prompt", true),
        )
        .unwrap() else {
            panic!("new claim");
        };
        let error = CliError::runtime(
            "send-composer-mismatch",
            "observed a changed composer before Enter",
            Some(
                json!({"stage":"submit", "pasted":true, "submitted":false, "not_sent":true,
                "cleared":cleared, "remaining_input":remaining}),
            ),
        );
        let result = classify(terminal::failure(error), receipt.clone()).await;
        store::finish(claim, &result).unwrap();
        let stored = store::lookup(&context, &receipt).unwrap().unwrap();
        assert_eq!(
            stored.receipt.outcome, outcome,
            "cleanup {cleared} {remaining}"
        );
        assert_eq!(
            serde_json::to_value(&stored.receipt).unwrap()["composer_cleanup"],
            json!({"cleared":cleared,"remaining_input":remaining})
        );
        if outcome == Outcome::Unknown {
            assert_eq!(
                stored.receipt.code.as_deref(),
                Some("structured-prompt-outcome-unknown")
            );
        } else {
            assert_eq!(
                stored.receipt.code.as_deref(),
                Some("send-composer-mismatch")
            );
        }
    }
}

#[tokio::test]
async fn settle_agy_unknown_reconciles_without_dispatching_again() {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    use tower::ServiceExt as _;

    const ID: &str = "agy-settlement-fixture";
    const LAUNCH: &str = "launch-agy-settlement-fixture";
    const CONVERSATION: &str = "00000000-0000-4000-8000-000000000042";
    const TOKEN: &str = "fake-settlement-bearer";
    const TEXT: &str = "synthetic agy settlement";

    let root = tempfile::TempDir::new().unwrap();
    crate::serve::tests::seed_session_with_runtime(root.path(), ID, "agy", "fake-agy");
    let tmux = root.path().join("tmux");
    let tmux_calls = root.path().join("tmux-calls");
    fs::write(
        &tmux,
        "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"${0%/*}/tmux-calls\"\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
    let state = crate::serve::tests::state(root.path(), Some(TOKEN), tmux);
    let mut record = load_session_record(&state.context, ID).unwrap();
    let (socket_root, _) = nils_test_support::short_socket_path("unused.sock");
    let runtime_dir = socket_root.path().join("agent-session");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&runtime_dir)
        .unwrap();
    let namespace = codex_app_server::runtime_namespace(&state.context, &record).unwrap();
    let socket = runtime_dir.join(format!("ag-{namespace}.sock"));
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    let sends = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn({
        let sends = sends.clone();
        async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let response = match request["operation"].as_str() {
                    Some("readiness") => json!({"outcome":"readiness","view":"idle"}),
                    Some("send") => {
                        sends.fetch_add(1, Ordering::SeqCst);
                        json!({"outcome":"sent","confirmation":"provider_work"})
                    }
                    _ => panic!("unexpected fake agy request"),
                };
                stream
                    .write_all(format!("{response}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    });
    record.provider_resume = Some(
        serde_json::from_value(json!({
            "provider":"agy", "session_id":CONVERSATION, "capture_method":"agy-acp-session-new",
            "captured_at":"2000-01-01T00:00:00Z", "resume_args":[]
        }))
        .unwrap(),
    );
    let runtime = record.runtime.as_mut().unwrap();
    runtime
        .extra
        .insert("agy_acp_home".into(), json!(root.path()));
    runtime.extra.insert("agy_acp_socket".into(), json!(socket));
    crate::write_session_record(&state.context, &record).unwrap();
    let receipt = Receipt::unknown(ID.into(), LAUNCH.into(), "attempt-one".into());
    let store::ClaimResult::New(claim) = store::claim(
        &state.context,
        receipt.clone(),
        &store::fingerprint(TEXT, true),
    )
    .unwrap() else {
        panic!("new claim");
    };
    let mut result = ResultRecord::unknown(receipt.clone());
    result.agy_baseline = reconcile::AgyBaseline::capture(&state.context, &receipt);
    assert!(result.agy_baseline.is_some());
    store::finish(claim, &result).unwrap();
    let transcript = root
        .path()
        .join(".gemini/antigravity-cli/brain")
        .join(CONVERSATION)
        .join(".system_generated/logs/transcript_full.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let row = json!({"status":"DONE","step_index":0,"type":"USER_INPUT",
        "source":"USER_EXPLICIT","created_at":"2000-01-01T00:00:00Z",
        "content":format!("<USER_REQUEST>\n{TEXT}\n</USER_REQUEST>")});
    fs::write(transcript, format!("{row}\n")).unwrap();
    let response = crate::serve::router(state)
        .oneshot(
            axum::http::Request::post(format!(
                "/sessions/{ID}/prompt/v2/attempt-one/settle?expected_session_incarnation={LAUNCH}"
            ))
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    server.abort();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        response["data"]["receipt"]["delivery_proof"],
        "transcript_match"
    );
    assert_eq!(sends.load(Ordering::SeqCst), 0);
    assert!(!tmux_calls.exists());
}
