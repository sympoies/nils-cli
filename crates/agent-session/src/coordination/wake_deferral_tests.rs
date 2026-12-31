use pretty_assertions::assert_eq;

use super::super::mailbox::StoredMessage;
use super::super::notification::{claim_hook_reminder, deliverable_candidates, schedule};
use super::super::{REGISTRY_FILE, coordination_root};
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
        published_at_epoch_millis: None,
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
        transfer: None,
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
    let (sent_tx, sent_rx) = std::sync::mpsc::channel::<usize>();
    let (next_tx, next_rx) = std::sync::mpsc::channel::<()>();
    let sender = {
        let context = context.clone();
        std::thread::spawn(move || -> Result<(), String> {
            for index in 0..5 {
                let mut locked = lock_registry(&context).map_err(|err| {
                    format!("sender failed to lock registry for m{index}: {err:?}")
                })?;
                receive(&mut locked.registry, &format!("m{index}"), now_epoch());
                locked
                    .save()
                    .map_err(|err| format!("sender failed to save m{index}: {err:?}"))?;
                drop(locked);
                if sent_tx.send(index).is_err() {
                    return Ok(());
                }
                if next_rx.recv().is_err() {
                    return Ok(());
                }
            }
            Ok(())
        })
    };
    let mut announced = 0;
    let mut turns = 0;
    let mut main_error = None;
    for expected in 0..5 {
        match sent_rx.recv() {
            Ok(index) => {
                assert_eq!(index, expected);
                turns += 1;
            }
            Err(_) => {
                main_error = Some(format!(
                    "sender ended before delivering message m{expected}"
                ));
                break;
            }
        }
        match lock_registry(&context) {
            Ok(mut locked) => {
                announced += deliverable_candidates(&mut locked.registry, now_epoch() + 1).len();
                drop(locked);
            }
            Err(err) => {
                main_error = Some(format!(
                    "main failed to lock registry after m{expected}: {err:?}"
                ));
                break;
            }
        }
        if next_tx.send(()).is_err() {
            main_error = Some(format!("sender ended before acknowledging turn {expected}"));
            break;
        }
    }
    drop(next_tx);
    drop(sent_rx);
    match sender.join() {
        Ok(Ok(())) => {}
        Ok(Err(err)) => panic!("sender thread failed: {err}"),
        Err(payload) => std::panic::resume_unwind(payload),
    }
    if let Some(err) = main_error {
        panic!("{err}");
    }
    assert_eq!(turns, 5);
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

fn stored_registry(context: &CliContext) -> serde_json::Value {
    let bytes = std::fs::read(coordination_root(context).unwrap().join(REGISTRY_FILE)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn a_deferral_survives_a_registry_save_that_drops_the_field() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    // An older writer does not know the field, so its save strips the mirror.
    let path = coordination_root(&context).unwrap().join(REGISTRY_FILE);
    let mut stored = stored_registry(&context);
    stored.as_object_mut().unwrap().remove("wake_deferrals");
    std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
    assert!(deferred(&context), "the side file is the truth");
    drop(guard);
    assert!(!deferred(&context));
}

#[test]
fn a_registry_save_never_resurrects_a_released_deferral_from_the_mirror() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    let stale = stored_registry(&context);
    drop(guard);
    let path = coordination_root(&context).unwrap().join(REGISTRY_FILE);
    std::fs::write(&path, serde_json::to_vec(&stale).unwrap()).unwrap();
    assert!(!deferred(&context), "a stale mirror is never read as truth");
}

#[test]
fn an_active_deferral_does_not_raise_the_registry_version() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let _guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    assert_eq!(
        stored_registry(&context)["schema_version"],
        "agent-session.coordination-registry.v1",
        "an older binary must not be refused"
    );
}

#[test]
fn the_mirror_carries_the_active_deferral() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let guard = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    assert_eq!(
        stored_registry(&context)["wake_deferrals"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(guard);
    assert!(
        stored_registry(&context)["wake_deferrals"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn an_expired_deferral_is_dropped_by_the_next_clear() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let _stale = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() - 1).unwrap();
    let _fresh = Guard::acquire(&context, SESSION, INCARNATION, now_epoch() + 600).unwrap();
    assert_eq!(
        read_side_file(&coordination_root(&context).unwrap()).len(),
        1
    );
}

#[test]
fn wake_regression_discovers_one_generation_after_stale_mirror_release() {
    let temp = tempfile::tempdir().unwrap();
    let context = ctx(&temp.path().join("state"));
    let now = now_epoch();
    let guard = Guard::acquire(&context, SESSION, INCARNATION, now + 600).unwrap();
    let mut locked = lock_registry(&context).unwrap();
    receive(&mut locked.registry, "m1", now - 2);
    receive(&mut locked.registry, "m2", now - 1);
    locked.save().unwrap();
    // Prevent the release from refreshing the mirror.
    drop(guard);
    drop(locked);
    assert_eq!(
        stored_registry(&context)["wake_deferrals"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let pending = super::super::notification::pending(&context).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].generation, 2);
}
