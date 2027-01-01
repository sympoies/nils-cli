//! Provider evidence that arrives after a mailbox wake stopped waiting.

use super::super::send_tests::late;
use super::*;
use pretty_assertions::assert_eq;
use std::time::Instant;

const ID: &str = "agy-wake";

/// One notification scan. It keeps no state between calls, so each one is
/// also the first scan of a restarted daemon.
fn scan(h: &Harness) {
    crate::serve::reconcile_notifications(&h.context);
}

fn scan_until(h: &Harness, settled: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        scan(h);
        let receipt = receipt(h);
        if settled(&receipt) || Instant::now() >= deadline {
            return receipt;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn unconfirmed() -> (Harness, NotificationCandidate) {
    let h = late::harness();
    h.start_idle(ID);
    let candidate = queue_wake(&h, ID);
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_millis(300));
    assert_eq!(wake(&h, ID, &candidate), Outcome::Retained);
    scan(&h);
    let waiting = receipt(&h);
    assert_eq!(waiting["state"], "attempt_unknown");
    assert_eq!(waiting["last_reason"], "submission-outcome-unknown");
    (h, candidate)
}

#[test]
fn work_after_the_wait_submits_the_wake_without_a_second_prompt() {
    let (h, candidate) = unconfirmed();
    late::release(&h, &[late::text("working")]);
    let submitted = scan_until(&h, |receipt| receipt["state"] == "prompt_submitted");
    assert_eq!(submitted["state"], "prompt_submitted");
    assert_eq!(submitted["notified_generation"], 1);
    late::release(&h, &[late::end()]);
    h.wait_phase(ID, "waiting");
    scan(&h);
    assert_eq!(receipt(&h), submitted);
    assert!(
        crate::coordination::pending_notifications(&h.context)
            .unwrap()
            .is_empty()
    );
    assert_eq!(wake(&h, ID, &candidate), Outcome::Deferred);
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn a_quota_ending_after_the_wait_names_the_reason_once() {
    let (h, _) = unconfirmed();
    let (attempt, _) = crate::coordination::unresolved_notification_attempts(&h.context)
        .unwrap()
        .pop()
        .unwrap();
    // Evidence of an earlier attempt does not settle this one.
    let waiting = receipt(&h);
    let mut stale = attempt.clone();
    stale.attempted_at_epoch -= 1;
    let reason = "agy-no-provider-work";
    assert!(
        !crate::coordination::reconcile_notification_without_work(&h.context, &stale, reason, None)
            .unwrap()
    );
    assert_eq!(receipt(&h), waiting);
    late::release(&h, &[late::text(late::BANNER), late::end()]);
    let failed = scan_until(&h, |receipt| {
        receipt["last_reason"] == "agy-quota-exhausted"
    });
    assert_eq!(failed["state"], "attempt_unknown");
    assert_eq!(failed["last_reason"], "agy-quota-exhausted");
    let state = h.wait_next_result(ID, &Value::Null);
    assert_eq!(
        failed["last_reason_detail"],
        state["last_turn"]["usage_resets_at"]
    );
    assert_eq!(failed["notified_generation"], 0);
    // Further scans, a stale deadline and a sender that stopped waiting after
    // the scan change nothing, and the unread message stays unread.
    scan(&h);
    assert!(!crate::coordination::expire_notification_attempt(&h.context, &attempt).unwrap());
    let late = crate::coordination::mark_notification_unknown(
        &h.context,
        &attempt,
        "submission-outcome-unknown",
    );
    assert!(!late.unwrap());
    assert_eq!(receipt(&h), failed);
    let registry: Value = serde_json::from_slice(&fs::read(registry_path(&h)).unwrap()).unwrap();
    assert_eq!(registry["messages"][0]["state"], "unread");
    assert_eq!(prompts(&h).len(), 1);
}

#[test]
fn late_work_never_acknowledges_a_newer_generation() {
    let (h, candidate) = unconfirmed();
    let path = registry_path(&h);
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let rows = registry["notifications"].as_object_mut().unwrap();
    rows.values_mut().next().unwrap()["generation"] = json!(2);
    fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
    late::release(&h, &[late::text("working"), late::end()]);
    h.wait_next_result(ID, &Value::Null);
    scan(&h);
    let pending = crate::coordination::pending_notifications(&h.context)
        .unwrap()
        .pop()
        .expect("the newer generation still wakes");
    assert_eq!(pending.generation, candidate.generation + 1);
    assert_eq!(receipt(&h)["state"], "queued");
}
