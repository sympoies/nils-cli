//! Busy-host registry fixture: thousands of finished idempotency receipts, a
//! `serve`-like discovery and write loop, and a concurrent CLI caller with the
//! normal lock timeout. All data is synthetic.
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

const FINISHED_RECEIPTS: usize = 10_000;
const IN_FLIGHT_RECEIPTS: usize = 600;
const NON_MESSAGE_RECEIPTS: usize = 300;
const ACKNOWLEDGED_MESSAGES: usize = 400;
const PRINCIPALS: usize = 8;
const SERVE_WINDOW: Duration = Duration::from_secs(4);
const SERVE_PERIOD: Duration = Duration::from_millis(100);

fn context(temporary: &tempfile::TempDir) -> CliContext {
    CliContext {
        state_dir: temporary.path().join("state"),
        host: None,
    }
}

fn message(id: &str, state: &str, terminal_at: Option<i64>) -> mailbox::StoredMessage {
    let now = now_epoch();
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
        "created_at_epoch": now - 7_200,
        "expires_at": "1970-01-01T00:00:00Z",
        "expires_at_epoch": now + 86_400,
        "terminal_at_epoch": terminal_at,
        "body": "m".repeat(1_700),
        "body_bytes": 1_700
    }))
    .expect("message fixture")
}

fn receipt(index: usize, outcome: Value) -> (String, IdempotencyReceipt) {
    let principal = format!("fixture-principal-{}", index % PRINCIPALS);
    let key = receipt_key(
        &principal,
        "fixture",
        "message-send",
        &format!("seed-key-{index:05}"),
    );
    (
        key,
        IdempotencyReceipt {
            principal,
            incarnation: "fixture".into(),
            operation: "message-send".into(),
            digest: "fixture-digest".into(),
            outcome,
            // Created two hours ago.
            expires_at_epoch: now_epoch() + RECEIPT_TTL_SECS - 7_200,
        },
    )
}

fn outcome(message_id: &str) -> Value {
    json!({"message_id": message_id, "state": "delivered", "detail": "d".repeat(560)})
}

/// Seed a registry shaped like a busy host and return the key of one in-flight
/// receipt, one finished receipt, and one non-message receipt.
fn seed_busy_host(context: &CliContext) -> (String, String, String) {
    let now = now_epoch();
    let mut locked = lock_registry_observational(context).expect("fixture registry");
    for index in 0..ACKNOWLEDGED_MESSAGES {
        locked.registry.messages.push(message(
            &format!("acked-{index:05}"),
            "acknowledged",
            Some(now - 3_600),
        ));
    }
    for index in 0..IN_FLIGHT_RECEIPTS {
        locked
            .registry
            .messages
            .push(message(&format!("unread-{index:05}"), "unread", None));
    }
    let mut index = 0;
    let mut insert = |registry: &mut Registry, outcome: Value| {
        let (key, receipt) = receipt(index, outcome);
        registry.receipts.insert(key.clone(), receipt);
        index += 1;
        key
    };
    let mut finished = String::new();
    for finished_index in 0..FINISHED_RECEIPTS {
        // A third name acknowledged messages that are still retained; the rest
        // name messages the mailbox already pruned.
        let id = if finished_index % 3 == 0 {
            format!("acked-{:05}", finished_index % ACKNOWLEDGED_MESSAGES)
        } else {
            format!("pruned-{finished_index:05}")
        };
        finished = insert(&mut locked.registry, outcome(&id));
    }
    let mut in_flight = String::new();
    for in_flight_index in 0..IN_FLIGHT_RECEIPTS {
        in_flight = insert(
            &mut locked.registry,
            outcome(&format!("unread-{in_flight_index:05}")),
        );
    }
    let mut non_message = String::new();
    for _ in 0..NON_MESSAGE_RECEIPTS {
        non_message = insert(
            &mut locked.registry,
            json!({"claim_id": "claim", "pad": "p"}),
        );
    }
    locked.save().expect("seed registry");
    (in_flight, finished, non_message)
}

fn registry_bytes(context: &CliContext) -> u64 {
    fs::metadata(coordination_root(context).unwrap().join(REGISTRY_FILE))
        .unwrap()
        .len()
}

fn percentile(samples: &mut [Duration], quantile: f64) -> Duration {
    samples.sort();
    samples[((samples.len() - 1) as f64 * quantile).round() as usize]
}

#[test]
fn one_write_compacts_finished_receipts_and_keeps_in_flight_replay() {
    let temporary = tempfile::TempDir::new().unwrap();
    let context = context(&temporary);
    let (in_flight, finished, non_message) = seed_busy_host(&context);
    let before_bytes = registry_bytes(&context);

    let mut locked = lock_registry(&context).expect("registry");
    store_receipt(
        &mut locked.registry,
        "fresh-key".into(),
        "fixture-principal-0".into(),
        "fixture".into(),
        "message-send".into(),
        "fixture-digest".into(),
        json!({"message_id": "unread-00000"}),
        now_epoch(),
    )
    .expect("fresh receipt");
    locked.save().expect("write");
    drop(locked);

    let after = read_registry_snapshot(&context).expect("snapshot");
    assert!(
        registry_bytes(&context) < before_bytes / 2,
        "registry should shrink: {before_bytes} -> {}",
        registry_bytes(&context)
    );
    assert!(!after.receipts.contains_key(&finished));
    // A late retry of a compacted request still replays instead of delivering twice.
    assert!(after.receipt_fences.contains_key(&finished));
    assert!(after.receipts.contains_key(&in_flight));
    assert!(after.receipts.contains_key(&non_message));
    assert_eq!(
        after.receipts.len(),
        IN_FLIGHT_RECEIPTS + NON_MESSAGE_RECEIPTS + 1
    );
}

#[test]
fn serve_discovery_polls_do_not_wait_for_the_registry_lock() {
    let temporary = tempfile::TempDir::new().unwrap();
    let context = context(&temporary);
    seed_busy_host(&context);
    // Model a writer holding the lock: unchanged discovery must still answer.
    let held = lock_private_store(&context, REGISTRY_LOCK).expect("hold registry lock");

    let started = Instant::now();
    let pending = pending_notifications(&context);
    let unresolved = unresolved_notifications(&context);

    assert!(pending.is_ok(), "pending: {:?}", pending.err());
    assert!(unresolved.is_ok(), "unresolved: {:?}", unresolved.err());
    assert!(started.elapsed() < LOCK_TIMEOUT);
    drop(held);
}

#[test]
fn a_write_removes_stale_registry_temp_files_only() {
    let temporary = tempfile::TempDir::new().unwrap();
    let context = context(&temporary);
    let root = coordination_root(&context).unwrap();
    let stale = root.join(".registry.json.tmp-1-1-0");
    let fresh = root.join(".registry.json.tmp-2-2-0");
    for (path, age) in [
        (&stale, Duration::from_secs(3_600)),
        (&fresh, Duration::ZERO),
    ] {
        fs::write(path, b"{}").unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    let mut locked = lock_registry(&context).expect("registry");
    locked.save().expect("write");
    drop(locked);

    assert!(!stale.exists(), "an orphaned temp file is cleaned up");
    assert!(fresh.exists(), "a recent temp file is left alone");
}

/// Report registry size and lock waits for the busy-host fixture. It races real
/// file I/O against a probe, so a host stall can fail it; run it explicitly:
/// `cargo nextest run -p nils-agent-session --lib busy_host_serve_loop --run-ignored all --no-capture`.
#[test]
#[ignore = "busy-host lock measurement; run explicitly with --run-ignored all --no-capture"]
fn busy_host_serve_loop_leaves_cli_callers_inside_the_lock_timeout() {
    let temporary = tempfile::TempDir::new().unwrap();
    let context = context(&temporary);
    seed_busy_host(&context);
    let seeded_bytes = registry_bytes(&context);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    let serve = {
        let (context, stop) = (context.clone(), stop.clone());
        thread::spawn(move || {
            let started = Instant::now();
            let mut operations = Vec::new();
            let mut iteration = 0usize;
            while started.elapsed() < SERVE_WINDOW {
                let tick = Instant::now();
                pending_notifications(&context).expect("pending");
                unresolved_notifications(&context).expect("unresolved");
                if iteration.is_multiple_of(2) {
                    // A serve-driven write: admit one receipt for an unread message.
                    let write = Instant::now();
                    let mut locked = lock_registry(&context).expect("serve write");
                    store_receipt(
                        &mut locked.registry,
                        format!("serve-key-{iteration}"),
                        "fixture-principal-1".into(),
                        "fixture".into(),
                        "message-send".into(),
                        "fixture-digest".into(),
                        json!({"message_id": "unread-00001"}),
                        now_epoch(),
                    )
                    .expect("serve receipt");
                    locked.save().expect("serve save");
                    drop(locked);
                    operations.push(write.elapsed());
                }
                iteration += 1;
                thread::sleep(SERVE_PERIOD.saturating_sub(tick.elapsed()));
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            operations
        })
    };
    let mut waits = Vec::new();
    let mut timeouts = 0;
    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
        let started = Instant::now();
        match lock_private_store(&context, REGISTRY_LOCK) {
            Ok(lock) => {
                waits.push(started.elapsed());
                drop(lock);
            }
            Err(error) => {
                assert_eq!(error.code(), "coordination-lock-timeout");
                timeouts += 1;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let writes = serve.join().expect("serve loop");
    let busy = waits
        .iter()
        .filter(|wait| **wait >= Duration::from_millis(1))
        .count();
    let mut steady = writes[1..].to_vec();
    eprintln!(
        "busy-host fixture: registry {seeded_bytes} -> {} bytes; first serve write {:?}; \
         steady serve write p95 {:?}; CLI lock probes {}: busy {:.0}%, wait p95 {:?}, max {:?}; \
         timeouts {timeouts}",
        registry_bytes(&context),
        writes[0],
        percentile(&mut steady, 0.95),
        waits.len(),
        busy as f64 * 100.0 / waits.len() as f64,
        percentile(&mut waits.clone(), 0.95),
        waits.iter().max().unwrap(),
    );

    assert_eq!(timeouts, 0, "a CLI caller timed out while serve was active");
}
