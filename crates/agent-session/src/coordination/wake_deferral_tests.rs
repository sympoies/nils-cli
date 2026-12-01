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
        expires_at_epoch: i64::MAX / 2,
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
    defer(&mut registry, SESSION, INCARNATION, "a", 500);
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
    defer(&mut registry, SESSION, INCARNATION, "a", 500);
    receive(&mut registry, "m1", 101);
    receive(&mut registry, "m2", 102);
    assert_eq!(candidates(&mut registry, 103), 0);
    assert!(release(&mut registry, "a"));
    let pending = deliverable_candidates(&mut registry, 104);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].generation, 2);
}

#[test]
fn mail_arriving_after_the_idle_check_is_deferred_not_lost() {
    // The deferral is recorded before the clear starts waiting, so a message
    // admitted between the idle check and the clear execution is already held.
    let mut registry = Registry::default();
    defer(&mut registry, SESSION, INCARNATION, "a", 500);
    receive(&mut registry, "late", 200);
    assert_eq!(candidates(&mut registry, 201), 0);
    release(&mut registry, "a");
    assert_eq!(candidates(&mut registry, 202), 1);
}

#[test]
fn hook_claim_is_refused_while_deferred() {
    let context = ctx(std::path::Path::new("/nonexistent"));
    let mut registry = Registry::default();
    receive(&mut registry, "m1", 101);
    defer(&mut registry, SESSION, INCARNATION, "a", 500);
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
    defer(&mut registry, SESSION, INCARNATION, "a", 150);
    receive(&mut registry, "m1", 101);
    assert_eq!(candidates(&mut registry, 149), 0);
    assert_eq!(candidates(&mut registry, 150), 1);
}

#[test]
fn other_sessions_are_not_deferred() {
    let mut registry = Registry::default();
    defer(&mut registry, "someone-else", INCARNATION, "a", 500);
    receive(&mut registry, "m1", 101);
    assert_eq!(candidates(&mut registry, 102), 1);
}

fn deferred(context: &CliContext) -> bool {
    active(context, SESSION, INCARNATION)
}

#[test]
fn guard_releases_the_deferral_on_drop_even_after_failure() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    {
        let _guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
        assert!(deferred(&context));
    }
    assert!(!deferred(&context));
}

#[test]
fn concurrent_clears_hold_independent_deferrals() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let first = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    let second = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 900).unwrap();
    drop(first);
    assert!(
        deferred(&context),
        "the first clear must not release the second"
    );
    drop(second);
    assert!(!deferred(&context));
}

#[test]
fn a_deferral_never_covers_another_incarnation() {
    let mut registry = Registry::default();
    defer(&mut registry, SESSION, "previous-incarnation", "a", 500);
    receive(&mut registry, "m1", 101);
    assert_eq!(candidates(&mut registry, 102), 1);
}

#[test]
fn mail_racing_a_clear_is_deferred_then_announced_once() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    let sender = {
        let context = context.clone();
        std::thread::spawn(move || {
            for index in 0..5 {
                let mut locked = lock_registry(&context).unwrap();
                receive(&mut locked.registry, &format!("m{index}"), now_epoch());
                locked.save().unwrap();
            }
        })
    };
    let mut announced = 0;
    while !sender.is_finished() {
        let mut locked = lock_registry(&context).unwrap();
        announced += deliverable_candidates(&mut locked.registry, now_epoch() + 1).len();
    }
    sender.join().unwrap();
    assert_eq!(
        announced, 0,
        "no wake may start a turn while the clear waits"
    );
    drop(guard);
    let mut locked = lock_registry(&context).unwrap();
    assert_eq!(
        deliverable_candidates(&mut locked.registry, now_epoch() + 1).len(),
        1
    );
    assert_eq!(
        locked
            .registry
            .messages
            .iter()
            .filter(|m| m.state == "unread")
            .count(),
        5
    );
}

const OLDEST_TO_V7: [&str; 7] = [
    "agent-session.coordination-registry.v1",
    "agent-session.coordination-registry.v2",
    "agent-session.coordination-registry.v3",
    "agent-session.coordination-registry.v4",
    "agent-session.coordination-registry.v5",
    "agent-session.coordination-registry.v6",
    "agent-session.coordination-registry.v7",
];

fn stored_version(context: &CliContext) -> String {
    let bytes = std::fs::read(
        super::super::coordination_root(context)
            .unwrap()
            .join("registry.json"),
    )
    .unwrap();
    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["schema_version"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn an_active_deferral_raises_the_fence_so_a_binary_without_it_refuses_the_store() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let _guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();

    let version = stored_version(&context);

    assert_eq!(
        version,
        nils_common::coordination_projection::WAKE_DEFERRAL_REGISTRY_VERSION
    );
    assert!(
        !OLDEST_TO_V7.contains(&version.as_str()),
        "a binary that predates wake deferrals must refuse before it rewrites the store"
    );
    // The current projection reader accepts the new version.
    assert!(!matches!(
        nils_common::coordination_projection::load(&context.state_dir),
        Err(nils_common::coordination_projection::ReadError::Incompatible)
    ));
}

#[test]
fn the_fence_drops_back_once_no_deferral_remains() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    drop(Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap());

    assert_eq!(
        stored_version(&context),
        "agent-session.coordination-registry.v1"
    );
}

fn store_at(context: &CliContext, version: &str) {
    let mut locked = lock_registry(context).unwrap();
    locked.registry.schema_version = version.to_string();
    locked.save().unwrap();
}

#[test]
fn a_registry_returns_to_its_fence_after_a_deferral() {
    for version in [
        "agent-session.coordination-registry.v1",
        "agent-session.coordination-registry.v3",
        "agent-session.coordination-registry.v4",
        "agent-session.coordination-registry.v5",
        "agent-session.coordination-registry.v6",
        "agent-session.coordination-registry.v7",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let context = ctx(&temp.path().join("state"));
        store_at(&context, version);
        let guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
        assert_eq!(
            stored_version(&context),
            nils_common::coordination_projection::WAKE_DEFERRAL_REGISTRY_VERSION
        );
        drop(guard);
        assert_eq!(stored_version(&context), version, "the floor is restored");
    }
}

#[test]
fn the_fence_follows_the_deadline_not_the_record() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    {
        let mut locked = lock_registry(&context).unwrap();
        defer(
            &mut locked.registry,
            SESSION,
            INCARNATION,
            "expired",
            now_epoch() - 10,
        );
        locked.save().unwrap();
    }
    assert_eq!(
        stored_version(&context),
        "agent-session.coordination-registry.v1",
        "an expired deferral must not raise the fence"
    );
}

#[test]
fn every_writer_path_keeps_the_fence_while_a_deferral_is_active() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let _guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    let mut observational = super::super::lock_registry_observational(&context).unwrap();
    observational.save().unwrap();
    drop(observational);
    let mut lifecycle = super::super::lock_registry_for_lifecycle(&context).unwrap();
    lifecycle.save().unwrap();
    drop(lifecycle);

    assert_eq!(
        stored_version(&context),
        nils_common::coordination_projection::WAKE_DEFERRAL_REGISTRY_VERSION
    );
}
