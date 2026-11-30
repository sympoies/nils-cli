use pretty_assertions::assert_eq;

use super::super::mailbox::StoredMessage;
use super::super::notification::{claim_hook_reminder, deliverable_candidates, schedule};
use super::*;

fn ctx(state_dir: &std::path::Path) -> CliContext {
    CliContext {
        state_dir: state_dir.to_path_buf(),
        host: None,
    }
}

const SESSION: &str = "target";
const INCARNATION: &str = "target-incarnation";

fn unread(id: &str) -> StoredMessage {
    StoredMessage {
        schema_version: String::new(),
        message_id: id.to_string(),
        sender_session_id: "sender".to_string(),
        sender_incarnation: "sender-incarnation".to_string(),
        recipient_session_id: SESSION.to_string(),
        recipient_incarnation: INCARNATION.to_string(),
        state: "unread".to_string(),
        revision: 1,
        reply_to: None,
        reply_by_epoch: None,
        reply_sent_at_epoch: None,
        reply_depth: 0,
        created_at: String::new(),
        created_at_epoch: 100,
        created_at_epoch_millis: 100_000,
        expires_at: String::new(),
        expires_at_epoch: 10_000,
        terminal_at_epoch: None,
        remote_created_at_epoch: None,
        forwarded_from_incarnation: None,
        forwarded_at_epoch: None,
        category: None,
        notification_suppressed: false,
        forwarding: None,
        resume_carry: None,
        body_bytes: 0,
        body: String::new(),
    }
}

/// Mail arrives for the session: stored unread and a wake generation queued.
fn receive(registry: &mut Registry, id: &str, now: i64) {
    registry.messages.push(unread(id));
    schedule(registry, SESSION, INCARNATION, now);
}

fn candidates(registry: &mut Registry, now: i64) -> usize {
    deliverable_candidates(registry, now).len()
}

#[test]
fn deferred_session_gets_no_wake_but_keeps_its_mail() {
    let mut registry = Registry::default();
    defer(&mut registry, SESSION, 500);
    receive(&mut registry, "m1", 101);
    assert_eq!(candidates(&mut registry, 102), 0);
    assert_eq!(
        registry
            .messages
            .iter()
            .filter(|m| m.state == "unread")
            .count(),
        1
    );
}

#[test]
fn release_delivers_exactly_one_notice_for_all_retained_mail() {
    let mut registry = Registry::default();
    defer(&mut registry, SESSION, 500);
    receive(&mut registry, "m1", 101);
    receive(&mut registry, "m2", 102);
    assert_eq!(candidates(&mut registry, 103), 0);
    assert!(release(&mut registry, SESSION));
    let pending = deliverable_candidates(&mut registry, 104);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].generation, 2);
}

#[test]
fn mail_arriving_after_the_idle_check_is_deferred_not_lost() {
    // The deferral is recorded before the clear starts waiting, so a message
    // admitted between the idle check and the clear execution is already held.
    let mut registry = Registry::default();
    defer(&mut registry, SESSION, 500);
    receive(&mut registry, "late", 200);
    assert_eq!(candidates(&mut registry, 201), 0);
    release(&mut registry, SESSION);
    assert_eq!(candidates(&mut registry, 202), 1);
}

#[test]
fn hook_claim_is_refused_while_deferred() {
    let context = ctx(std::path::Path::new("/nonexistent"));
    let mut registry = Registry::default();
    receive(&mut registry, "m1", 101);
    defer(&mut registry, SESSION, 500);
    assert!(claim_hook_reminder(&context, &mut registry, SESSION, INCARNATION, 102).is_none());
    assert_eq!(
        registry.notifications.values().next().unwrap().state,
        "queued"
    );
    assert_eq!(
        registry
            .notifications
            .values()
            .next()
            .unwrap()
            .notified_generation,
        0
    );
}

#[test]
fn stale_deferral_stops_blocking_at_its_deadline() {
    let mut registry = Registry::default();
    defer(&mut registry, SESSION, 150);
    receive(&mut registry, "m1", 101);
    assert_eq!(candidates(&mut registry, 149), 0);
    assert_eq!(candidates(&mut registry, 150), 1);
}

#[test]
fn other_sessions_are_not_deferred() {
    let mut registry = Registry::default();
    defer(&mut registry, "someone-else", 500);
    receive(&mut registry, "m1", 101);
    assert_eq!(candidates(&mut registry, 102), 1);
}

#[test]
fn guard_releases_the_deferral_on_drop_even_after_failure() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    {
        let _guard = Guard::acquire(&context, SESSION, now_epoch() + 600).unwrap();
        assert!(is_deferred(
            &lock_registry(&context).unwrap().registry.wake_deferrals,
            SESSION,
            now_epoch()
        ));
    }
    assert!(!is_deferred(
        &lock_registry(&context).unwrap().registry.wake_deferrals,
        SESSION,
        now_epoch()
    ));
}
