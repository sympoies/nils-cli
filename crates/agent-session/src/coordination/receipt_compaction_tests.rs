use pretty_assertions::assert_eq;
use serde_json::json;

use super::super::mailbox::StoredMessage;
use super::*;

const PRINCIPAL: &str = "remote:receive";
const NOW: i64 = 4_000_000_000;

fn message(id: &str, state: &str, terminal_at: Option<i64>) -> StoredMessage {
    serde_json::from_value(json!({
        "schema_version": "agent-session.message.v1",
        "message_id": id,
        "sender_session_id": "sender",
        "sender_incarnation": "sender-incarnation",
        "recipient_session_id": "recipient",
        "recipient_incarnation": "recipient-incarnation",
        "state": state,
        "revision": 1,
        "reply_depth": 0,
        "created_at": "1970-01-01T00:00:00Z",
        "created_at_epoch": 0,
        "expires_at": "1970-01-01T00:00:00Z",
        "expires_at_epoch": NOW + 86_400,
        "terminal_at_epoch": terminal_at,
        "body": "",
        "body_bytes": 0
    }))
    .expect("message fixture")
}

fn insert(registry: &mut Registry, key: &str, outcome: serde_json::Value, expires: i64) {
    registry.receipts.insert(
        key.into(),
        IdempotencyReceipt {
            principal: PRINCIPAL.into(),
            incarnation: "v1".into(),
            operation: "operation".into(),
            digest: "digest".into(),
            outcome,
            expires_at_epoch: expires,
        },
    );
}

#[test]
fn finished_receipts_are_compacted_and_counted() {
    let mut registry = Registry::default();
    let expires = NOW + RECEIPT_TTL_SECS - 60;
    let settled = NOW - TERMINAL_RETENTION_SECS;
    registry
        .messages
        .push(message("acked-old", "acknowledged", Some(settled)));
    registry
        .messages
        .push(message("expired-old", "expired", Some(settled)));
    insert(
        &mut registry,
        "acked-old",
        json!({"message_id": "acked-old"}),
        expires,
    );
    insert(
        &mut registry,
        "expired-old",
        json!({"message_id": "expired-old"}),
        expires,
    );
    insert(
        &mut registry,
        "pruned",
        json!({"message_id": "pruned"}),
        expires,
    );

    assert!(compact_finished(&mut registry, NOW));

    assert!(registry.receipts.is_empty());
    let record = &registry.receipt_evictions[PRINCIPAL];
    assert_eq!(
        (
            record.compacted,
            record.last_compacted_at_epoch,
            record.evicted
        ),
        (3, NOW, 0)
    );
    assert!(
        !compact_finished(&mut registry, NOW),
        "nothing left to compact"
    );
}

#[test]
fn in_flight_recent_and_horizon_receipts_are_kept() {
    let mut registry = Registry::default();
    let expires = NOW + RECEIPT_TTL_SECS - 60;
    registry.messages.push(message("unread", "unread", None));
    registry.messages.push(message("read", "read", None));
    registry.messages.push(message(
        "just-acked",
        "acknowledged",
        Some(NOW - TERMINAL_RETENTION_SECS + 1),
    ));
    registry
        .messages
        .push(message("remote", "acknowledged", Some(NOW - 3_600)));
    insert(
        &mut registry,
        "unread",
        json!({"message_id": "unread"}),
        expires,
    );
    insert(
        &mut registry,
        "read",
        json!({"message_id": "read"}),
        expires,
    );
    insert(
        &mut registry,
        "just-acked",
        json!({"message_id": "just-acked"}),
        expires,
    );
    insert(
        &mut registry,
        "claim",
        json!({"claim_id": "claim"}),
        expires,
    );
    // A receive receipt keeps the envelope replay window beyond the default TTL.
    insert(
        &mut registry,
        "remote",
        json!({"message_id": "remote"}),
        NOW + RECEIPT_TTL_SECS + 60,
    );
    let before = serde_json::to_value(&registry.receipts).unwrap();

    assert!(!compact_finished(&mut registry, NOW));

    assert_eq!(serde_json::to_value(&registry.receipts).unwrap(), before);
    assert!(registry.receipt_evictions.is_empty());
}

#[test]
fn audit_usage_reports_the_compaction_summary() {
    let mut registry = Registry::default();
    insert(
        &mut registry,
        "pruned",
        json!({"message_id": "pruned"}),
        NOW + 60,
    );
    compact_finished(&mut registry, NOW);

    let usage =
        super::super::receipt_retention::usage(&BTreeMap::new(), &registry.receipt_evictions);

    assert_eq!(
        usage["compaction"],
        json!({"compacted": 1, "last_compacted_at": super::super::timestamp(NOW)})
    );
    assert_eq!(usage["principals"][0]["compacted"], 1);
    assert_eq!(usage["principals"][0]["evicted"], 0);
    assert_eq!(usage["principals"][0]["last_evicted_at"], json!(null));
}

#[test]
fn a_late_retry_replays_a_thin_outcome_and_a_different_request_is_refused() {
    let now = super::super::now_epoch();
    let mut registry = Registry::default();
    registry.messages.push(message(
        "acked-old",
        "acknowledged",
        Some(now - TERMINAL_RETENTION_SECS - 1),
    ));
    let key = super::super::receipt_key(PRINCIPAL, "v1", "operation", "retry-key-0001");
    insert(
        &mut registry,
        &key,
        json!({"message_id": "acked-old", "state": "acknowledged", "body": "x".repeat(600)}),
        now + RECEIPT_TTL_SECS - 60,
    );
    registry.receipts.get_mut(&key).unwrap().digest = "digest-0123456789abcdef-tail".into();
    assert!(compact_finished(&mut registry, now));
    assert!(registry.receipts.is_empty());

    let replay = |registry: &Registry, digest: &str| {
        super::super::idempotency_replay(
            registry,
            "retry-key-0001",
            PRINCIPAL,
            "v1",
            "operation",
            digest,
        )
    };
    assert_eq!(
        replay(&registry, "digest-0123456789abcdef-tail").unwrap(),
        Some(json!({"message_id": "acked-old", "receipt_compacted": true}))
    );
    assert_eq!(
        replay(&registry, "another-request-digest")
            .unwrap_err()
            .code(),
        "idempotency-key-reused"
    );
    registry
        .receipt_fences
        .get_mut(&key)
        .unwrap()
        .expires_at_epoch = now - 1;
    assert_eq!(
        replay(&registry, "digest-0123456789abcdef-tail").unwrap(),
        None
    );
    assert!(
        compact_finished(&mut registry, now),
        "expired fences are pruned"
    );
    assert!(registry.receipt_fences.is_empty());
}

#[test]
fn auth_incident_resend_after_runtime_replacement_replays_the_fenced_message() {
    let temporary = tempfile::TempDir::new().unwrap();
    let context = crate::CliContext {
        state_dir: temporary.path().join("state"),
        host: None,
    };
    let now = super::super::now_epoch();
    let key = "auth:incident-0001:observed";
    let digest = "digest-0123456789abcdef-tail";
    // Runtime A stored the owner notice; the owner acknowledged it six minutes ago.
    let mut locked = super::super::lock_registry(&context).unwrap();
    locked.registry.messages.push(message(
        "notice-0001",
        "acknowledged",
        Some(now - TERMINAL_RETENTION_SECS - 60),
    ));
    super::super::store_receipt(
        &mut locked.registry,
        key.into(),
        "session".into(),
        "incarnation-a".into(),
        "message-send".into(),
        digest.into(),
        json!({"message_id": "notice-0001", "state": "unread"}),
        now,
    )
    .unwrap();
    locked.save().unwrap();
    drop(locked);
    // Full maintenance compacts the receipt.
    let locked = super::super::lock_registry(&context).unwrap();
    assert!(locked.registry.receipts.is_empty());
    drop(locked);

    // Runtime B retries the same notice under the stable key.
    let replay = super::super::auth_incident_receipt(&context, "session", key, digest).unwrap();
    assert_eq!(
        replay,
        Some(json!({"message_id": "notice-0001", "receipt_compacted": true}))
    );
    let conflict = super::super::auth_incident_receipt(&context, "session", key, "another-digest")
        .unwrap_err();
    assert_eq!(conflict.code(), "idempotency-key-conflict");
    assert_eq!(
        super::super::auth_incident_receipt(&context, "other-session", key, digest).unwrap(),
        None
    );
}
