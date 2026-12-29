use super::*;
use pretty_assertions::assert_eq;

const ROUTE: &str = "/coordination/messages/exclude/v1";
const INGRESS: &str = "synthetic-receiver-ingress-token";

fn app(root: &Path) -> Router {
    let mut state = state(root, Some(TOKEN), minimal_tmux(root));
    Arc::get_mut(&mut state).unwrap().federation = Some(crate::coordination::remote::Config {
        machine: MACHINE.into(),
        url: "http://127.0.0.1:1".into(),
        token: "synthetic-outbound-relay-token".into(),
        ingress_token: INGRESS.into(),
    });
    router(state)
}

fn request(path: &str, body: &Value, bearer: bool, ingress: bool) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    if bearer {
        request = request.header(AUTHORIZATION, format!("Bearer {TOKEN}"));
    }
    if ingress {
        request = request.header("X-Agent-Session-Relay-Token", INGRESS);
    }
    request.body(Body::from(body.to_string())).unwrap()
}

fn binding(now: i64) -> Value {
    json!({
        "schema_version": "agent-session.remote-exclusion.v1",
        "message_id": uuid::Uuid::new_v4().to_string(),
        "from": {"machine": "fixture-source", "session_id": "origin", "session_incarnation": "original"},
        "to": {"machine": MACHINE, "session_id": "missing", "session_incarnation": "original"},
        "envelope_sha256": "a".repeat(64),
        "created_at_epoch": now,
        "expires_at_epoch": now + 60,
    })
}

#[tokio::test]
async fn authenticated_exclusion_is_versioned_and_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let app = app(temp.path());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let body = binding(now);
    let (status, invalid_receive) = call(
        app.clone(),
        request("/coordination/messages/receive/v1", &json!({}), true, true),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_receive}");
    let (status, saved) = call(app.clone(), request(ROUTE, &body, true, true)).await;
    assert_eq!(status, StatusCode::OK, "authenticated exclusion receipt");
    let mut expected = body.clone();
    expected["schema_version"] = json!("agent-session.remote-exclusion-receipt.v1");
    expected["state"] = json!("excluded");
    expected["reason"] = json!("recipient-unknown");
    expected["persisted_at_epoch"] = saved["persisted_at_epoch"].clone();
    expected["retain_until_epoch"] = json!(now + 60 + 86_400);
    assert!(saved["persisted_at_epoch"].as_i64().unwrap() >= now);
    assert_eq!(saved, expected);

    let (status, retry) = call(app.clone(), request(ROUTE, &body, true, true)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retry, saved);

    let mut changed = body.clone();
    changed["envelope_sha256"] = json!("b".repeat(64));
    let (status, conflict) = call(app, request(ROUTE, &changed, true, true)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["error"]["code"], "idempotency-key-conflict");
}

#[tokio::test]
async fn exclusion_ingress_rejects_authentication_and_invalid_fields() {
    let temp = tempfile::tempdir().unwrap();
    let app = app(temp.path());
    let body = binding(100);
    let mut unknown = body.clone();
    unknown["body"] = json!("unexpected payload");
    let mut invalid = body.clone();
    invalid["envelope_sha256"] = json!("A".repeat(64));
    let mut nested_unknown = body.clone();
    nested_unknown["to"]["body"] = json!("unexpected payload");
    for (request, status, code) in [
        (
            request(ROUTE, &body, false, true),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
        (
            request(ROUTE, &body, true, false),
            StatusCode::UNAUTHORIZED,
            "coordination-unauthorized",
        ),
        (
            request(ROUTE, &unknown, true, true),
            StatusCode::BAD_REQUEST,
            "invalid-json-body",
        ),
        (
            request(ROUTE, &nested_unknown, true, true),
            StatusCode::BAD_REQUEST,
            "invalid-json-body",
        ),
        (
            request(ROUTE, &invalid, true, true),
            StatusCode::UNPROCESSABLE_ENTITY,
            "remote-message-invalid",
        ),
        (
            request(ROUTE, &body, true, true),
            StatusCode::CONFLICT,
            "remote-exclusion-ineligible",
        ),
    ] {
        let (observed, response) = call(app.clone(), request).await;
        assert_eq!(observed, status, "{response}");
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"]["code"], code);
        if code == "remote-exclusion-ineligible" {
            assert_eq!(response["error"]["details"]["reason"], "expired");
        }
    }
}

fn epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn context(root: &Path) -> CliContext {
    CliContext {
        state_dir: root.into(),
        host: None,
    }
}

fn registry_path(root: &Path) -> PathBuf {
    root.join("coordination/registry.json")
}

fn registry(root: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(registry_path(root)).unwrap()).unwrap()
}

fn update_registry(root: &Path, change: impl FnOnce(&mut Value)) {
    let mut state = registry(root);
    change(&mut state);
    write_private(&registry_path(root), &serde_json::to_vec(&state).unwrap());
}

fn write_private(path: &Path, bytes: &[u8]) {
    nils_common::fs::write_atomic(path, bytes, nils_common::fs::SECRET_FILE_MODE).unwrap();
}

fn session(root: &Path, incarnation: &str, broker_state: &str) {
    let context = context(root);
    let record = serde_json::from_value(json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": "missing", "agent": "codex", "mode": "interactive",
        "cwd": root, "tmux_session": "exclusion-fixture", "coordination_mode": "advisory",
        "created_at": "2030-01-01T00:00:00Z", "updated_at": "2030-01-01T00:00:00Z",
        "runtime": {"kind": "tmux", "tmux_session": "exclusion-fixture", "generation": 1,
            "started_at": "2030-01-01T00:00:00Z", "launch_id": incarnation}
    }))
    .unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let capability = crate::coordination::capability_path(&context, "missing", incarnation);
    crate::ensure_private_dir(capability.parent().unwrap()).unwrap();
    write_private(&capability, b"synthetic-recipient-capability");
    write_private(
        &crate::coordination::heartbeat_path(root, "missing"),
        format!("{incarnation}:{}\n", epoch()).as_bytes(),
    );
    let mut locked = crate::coordination::lock_registry(&context).unwrap();
    locked.save().unwrap();
    drop(locked);
    update_registry(root, |registry| {
        registry["brokers"]["missing"] = json!({
            "session_id": "missing", "incarnation": incarnation, "coordination_mode": "advisory",
            "capability_digest": if broker_state == "ready" {
                crate::coordination::digest_bytes(b"synthetic-recipient-capability")
            } else { String::new() },
            "generation": 1, "state": broker_state,
            "heartbeat_at": "2030-01-01T00:00:00Z", "heartbeat_epoch": epoch()
        });
    });
}

fn envelope(binding: &mut Value) -> Value {
    let message = json!({
        "schema_version": "agent-session.remote-message.v1", "message_id": binding["message_id"],
        "from": binding["from"], "to": binding["to"], "body": "synthetic envelope body",
        "body_sha256": crate::coordination::digest_bytes(b"synthetic envelope body"),
        "created_at_epoch": binding["created_at_epoch"], "expires_at_epoch": binding["expires_at_epoch"],
        "reply_to": null, "reply_depth": 0
    });
    let parsed: crate::coordination::remote::Envelope<crate::coordination::remote::Origin> =
        serde_json::from_value(message.clone()).unwrap();
    binding["envelope_sha256"] = json!(crate::coordination::digest_bytes(
        &serde_json::to_vec(&parsed).unwrap()
    ));
    message
}

async fn post(app: &Router, route: &str, body: &Value) -> (StatusCode, Value) {
    call(app.clone(), request(route, body, true, true)).await
}

#[tokio::test]
async fn exclusion_returns_service_unavailable_for_unreadable_registry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(registry_path(root)).unwrap();

    let (status, response) = post(&app(root), ROUTE, &binding(epoch())).await;
    assert_eq!(response["ok"], false);
    assert_eq!(response["error"]["code"], "remote-messaging-unavailable");
    assert_eq!(response["error"]["details"], Value::Null);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn delivery_wins_before_recipient_retirement_and_replays_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    session(root, "original", "ready");
    let ingress = app(root);
    let mut body = binding(epoch());
    let message = envelope(&mut body);
    let (status, delivered) = post(&ingress, "/coordination/messages/receive/v1", &message).await;
    assert_eq!(status, StatusCode::OK, "{delivered}");
    session(root, "original", "stopped");
    drop(ingress);

    let restarted = app(root);
    let (status, evidence) = post(&restarted, ROUTE, &body).await;
    assert_eq!(status, StatusCode::OK, "{evidence}");
    let mut expected = body.clone();
    expected["schema_version"] = json!("agent-session.remote-exclusion-receipt.v1");
    expected["state"] = json!("delivered");
    expected["reason"] = json!("already-delivered");
    expected["persisted_at_epoch"] = delivered["persisted_at_epoch"].clone();
    expected["retain_until_epoch"] = Value::Null;
    assert_eq!(evidence, expected);
    let mut altered = body;
    altered["from"]["session_id"] = json!("different-origin");
    let (status, conflict) = post(&restarted, ROUTE, &altered).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"]["code"], "idempotency-key-conflict");
}

#[tokio::test]
async fn exclusion_wins_survives_restart_recreation_and_compaction() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let ingress = app(root);
    let mut body = binding(epoch());
    let message = envelope(&mut body);
    let (status, excluded) = post(&ingress, ROUTE, &body).await;
    assert_eq!(status, StatusCode::OK, "{excluded}");
    drop(ingress);

    session(root, "replacement", "ready");
    let restarted = app(root);
    let mut replacement = message.clone();
    replacement["to"]["session_incarnation"] = json!("replacement");
    for late in [&message, &replacement] {
        let (status, response) = post(&restarted, "/coordination/messages/receive/v1", late).await;
        assert_eq!(status, StatusCode::CONFLICT, "{response}");
    }
    let (status, replayed) = post(&restarted, ROUTE, &body).await;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed, excluded);
    let state = registry(root);
    assert_eq!(state["messages"], json!([]));
    assert!(!state.to_string().contains("synthetic envelope body"));
}

#[tokio::test]
async fn exclusion_distinguishes_active_restarted_and_retired_recipient() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    session(root, "original", "ready");
    let app = app(root);
    let body = binding(epoch());
    let (status, response) = post(&app, ROUTE, &body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"]["details"]["reason"], "recipient-active");

    let mut old = body.clone();
    old["to"]["session_incarnation"] = json!("old");
    let (status, response) = post(&app, ROUTE, &old).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(
        response["error"]["details"]["reason"],
        "recipient-restarted"
    );

    session(root, "original", "stopped");
    let (status, response) = post(&app, ROUTE, &body).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["state"], "excluded");
    assert_eq!(response["reason"], "recipient-retired");
}

#[tokio::test]
async fn compacting_expired_deliveries_keeps_intervening_live_mail_eligible() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    session(root, "original", "ready");
    let ingress = app(root);
    let now = epoch();
    for created in [now - 900, now - 700] {
        let mut delivery = binding(created);
        delivery["expires_at_epoch"] = json!(now + 60);
        let message = envelope(&mut delivery);
        let (status, response) =
            post(&ingress, "/coordination/messages/receive/v1", &message).await;
        assert_eq!(status, StatusCode::OK, "{response}");
    }

    // Age both acknowledged deliveries past envelope expiry but inside receipt retention.
    let version = registry(root)["schema_version"].clone();
    update_registry(root, |registry| {
        for message in registry["messages"].as_array_mut().unwrap() {
            message["state"] = json!("acknowledged");
            message["terminal_at_epoch"] = json!(now - 600);
            message["expires_at_epoch"] = json!(now - 60);
        }
        for receipt in registry["receipts"].as_object_mut().unwrap().values_mut() {
            receipt["expires_at_epoch"] = json!(now - 60 + 86_400);
        }
    });
    session(root, "original", "stopped");
    let compacted = registry(root);
    assert_eq!(
        compacted["receipt_evictions"]["remote:receive"]["compacted"],
        2
    );

    let mut live = binding(now - 800);
    live["expires_at_epoch"] = json!(now + 60);
    let (status, response) = post(&ingress, ROUTE, &live).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["state"], "excluded");
    assert_eq!(compacted["schema_version"], version);
    assert_eq!(compacted["exclusion_coverage"]["gap"], Value::Null);
}

#[tokio::test]
async fn capacity_eviction_persists_coverage_gap_and_preserves_live_exclusion() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let ingress = app(root);
    let now = epoch();
    let protected = binding(now);
    let (status, exclusion) = post(&ingress, ROUTE, &protected).await;
    assert_eq!(status, StatusCode::OK, "{exclusion}");
    session(root, "original", "ready");
    let mut admitted = binding(now);
    let message = envelope(&mut admitted);
    let (status, response) = post(&ingress, "/coordination/messages/receive/v1", &message).await;
    assert_eq!(status, StatusCode::OK, "{response}");

    // The remote principal is full of unexpired receipts. The younger entries
    // are synthetic deliveries whose finished inbox rows have been removed.
    update_registry(root, |registry| {
        let receipts = registry["receipts"].as_object_mut().unwrap();
        let mut model = receipts
            .values()
            .find(|receipt| receipt["outcome"]["message_id"] == admitted["message_id"])
            .unwrap()
            .clone();
        while receipts.len() < crate::coordination::MAX_RECEIPTS_PER_PRINCIPAL {
            let id = uuid::Uuid::new_v4().to_string();
            let key = crate::coordination::request_digest(
                "idempotency-receipt-key",
                &("remote:receive", "v1", "remote-message-receive", &id),
            );
            model["outcome"]["message_id"] = json!(id);
            model["expires_at_epoch"] = json!(now + 86_400 + 120);
            receipts.insert(key, model.clone());
        }
    });

    let mut no_room = binding(now);
    no_room["to"]["session_id"] = json!("other");
    let (status, response) = post(&ingress, ROUTE, &no_room).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(
        response["error"]["details"]["reason"],
        "evidence-storage-full"
    );

    let fresh = envelope(&mut binding(now));
    let (status, response) = post(&ingress, "/coordination/messages/receive/v1", &fresh).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    drop(ingress);
    crate::coordination::lock_registry(&context(root))
        .unwrap()
        .save()
        .unwrap();

    let state = registry(root);
    assert_eq!(state["receipt_evictions"]["remote:receive"]["evicted"], 1);
    let restarted = app(root);
    let (status, response) = post(&restarted, ROUTE, &no_room).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    assert_eq!(response["error"]["code"], "remote-exclusion-ineligible");
    assert_eq!(response["error"]["details"]["reason"], "coverage-gap");
    let (status, response) = post(&restarted, ROUTE, &protected).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response, exclusion);
    assert_eq!(registry(root)["messages"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn exact_exclusion_and_delivery_results_replay_after_envelope_expiry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let ingress = app(root);
    let now = epoch();
    let mut excluded = binding(now);
    excluded["expires_at_epoch"] = json!(now + 3);
    let (status, exclusion) = post(&ingress, ROUTE, &excluded).await;
    assert_eq!(status, StatusCode::OK, "{exclusion}");

    session(root, "original", "ready");
    let mut delivered = binding(now);
    delivered["expires_at_epoch"] = excluded["expires_at_epoch"].clone();
    let message = envelope(&mut delivered);
    let (status, receipt) = post(&ingress, "/coordination/messages/receive/v1", &message).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    drop(ingress);
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;

    let restarted = app(root);
    let (status, replayed) = post(&restarted, ROUTE, &excluded).await;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed, exclusion);
    let (status, persisted) = post(&restarted, ROUTE, &delivered).await;
    assert_eq!(status, StatusCode::OK, "{persisted}");
    assert_eq!(persisted["state"], "delivered");
    assert_eq!(
        persisted["persisted_at_epoch"],
        receipt["persisted_at_epoch"]
    );
}

#[tokio::test]
async fn ordinary_delivery_succeeds_when_every_evidence_slot_is_protected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let ingress = app(root);
    let now = epoch();
    let protected = binding(now);
    let (status, exclusion) = post(&ingress, ROUTE, &protected).await;
    assert_eq!(status, StatusCode::OK, "{exclusion}");
    session(root, "original", "ready");
    update_registry(root, |registry| {
        let receipts = registry["receipts"].as_object_mut().unwrap();
        let mut model = receipts.values().next().unwrap().clone();
        while receipts.len() < crate::coordination::MAX_RECEIPTS_PER_PRINCIPAL {
            let id = uuid::Uuid::new_v4().to_string();
            let key = crate::coordination::request_digest(
                "idempotency-receipt-key",
                &("remote:receive", "v1", "remote-message-exclude", &id),
            );
            model["outcome"]["message_id"] = json!(id);
            receipts.insert(key, model.clone());
        }
    });

    let fresh = envelope(&mut binding(now));
    let (status, delivered) = post(&ingress, "/coordination/messages/receive/v1", &fresh).await;
    assert_eq!(status, StatusCode::OK, "{delivered}");
    assert_eq!(registry(root)["messages"].as_array().unwrap().len(), 1);

    let (status, retry) = post(&ingress, ROUTE, &protected).await;
    assert_eq!(status, StatusCode::OK, "{retry}");
    assert_eq!(retry, exclusion);
    let mut absent = binding(now);
    absent["to"]["session_id"] = json!("other");
    let (status, refused) = post(&ingress, ROUTE, &absent).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["details"]["reason"], "coverage-gap");
}
