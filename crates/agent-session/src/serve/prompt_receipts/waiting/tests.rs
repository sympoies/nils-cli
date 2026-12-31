use super::*;
use crate::session_dir;
use pretty_assertions::assert_eq;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::AtomicUsize;

/// Marker creations raced by the boot sweep; each round exposes one creation.
const RACE_ROUNDS: usize = 300;

fn context(temp: &tempfile::TempDir) -> CliContext {
    CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    }
}

/// A marker as another boot left it.
fn from_previous_boot(context: &CliContext, receipt: &Receipt) {
    fs::write(marker_path(context, receipt), "previous-boot").unwrap();
}

fn claim(context: &CliContext, key: &str) -> Receipt {
    fs::create_dir_all(session_dir(context, "waiting-session")).unwrap();
    let receipt = Receipt::unknown("waiting-session".into(), "launch-1".into(), key.into());
    let payload = store::Payload::new("prompt text", false, None);
    store::claim(context, receipt.clone(), &payload).unwrap();
    receipt
}

#[test]
fn restart_turns_a_waiting_claim_into_a_terminal_refusal_without_a_paste() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "restarted");
    Marker::new(&context, "waiting-session", "launch-1", "restarted")
        .begin()
        .unwrap();
    from_previous_boot(&context, &receipt);
    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Pending
    );

    assert_eq!(abandon_unfinished(&context), 1);

    let result = store::lookup(&context, &receipt).unwrap().unwrap();
    assert_eq!(result.receipt.outcome, Outcome::Refused);
    assert_eq!(result.receipt.code.as_deref(), Some(ABANDONED_CODE));
    assert!(!active(&context, &receipt));
}

#[test]
fn a_claim_without_a_marker_stays_unknown_after_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "dispatching");

    assert_eq!(abandon_unfinished(&context), 0);

    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Unknown,
        "a prompt that may have been pasted is never reported as refused"
    );
}

#[test]
fn a_session_holds_a_bounded_number_of_detached_attempts() {
    let slots: Vec<_> = (0..MAX_ATTEMPTS_PER_SESSION)
        .map(|_| acquire("bounded-session").expect("within the bound"))
        .collect();
    assert!(acquire("bounded-session").is_none());
    assert!(acquire("another-session").is_some());
    drop(slots);
    assert!(acquire("bounded-session").is_some());
}

#[test]
fn a_marker_of_this_boot_belongs_to_a_live_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "live");
    Marker::new(&context, "waiting-session", "launch-1", "live")
        .begin()
        .unwrap();

    assert_eq!(abandon_unfinished(&context), 0);

    assert!(active(&context, &receipt));
}

#[test]
fn an_unreadable_marker_stays_pending_until_its_boot_can_be_identified() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "unreadable");
    // Invalid UTF-8 forces a read error even when file permissions are ignored.
    fs::write(marker_path(&context, &receipt), [0xff]).unwrap();

    assert_eq!(abandon_unfinished(&context), 0);
    assert!(active(&context, &receipt));
    let pending = store::lookup(&context, &receipt).unwrap().unwrap();
    assert_eq!(pending.receipt.outcome, Outcome::Pending);

    from_previous_boot(&context, &receipt);
    assert_eq!(abandon_unfinished(&context), 1);
    let result = store::lookup(&context, &receipt).unwrap().unwrap();
    assert_eq!(result.receipt.outcome, Outcome::Refused);
    assert_eq!(result.receipt.code.as_deref(), Some(ABANDONED_CODE));
}

#[test]
fn a_sweep_racing_marker_creation_never_abandons_the_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "racing");
    let marker = Marker::new(&context, "waiting-session", "launch-1", "racing");

    // The boot sweep walks the state directory in the background while the
    // listener already serves, so it can read a marker a live attempt is
    // still creating. Creation publishes the token atomically with the file,
    // so no sweep read can mistake a live attempt's marker for a token-less
    // remnant of a previous boot and abandon the attempt.
    let stop = Arc::new(AtomicBool::new(false));
    let abandoned = Arc::new(AtomicUsize::new(0));
    let sweeper = {
        let context = context.clone();
        let stop = stop.clone();
        let abandoned = abandoned.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                abandoned.fetch_add(abandon_unfinished(&context) as usize, Ordering::SeqCst);
            }
        })
    };
    for _ in 0..RACE_ROUNDS {
        // Each round re-creates the marker, exposing a fresh creation to the
        // sweep exactly as the boot walk races the first compaction sighting.
        fs::remove_file(marker_path(&context, &receipt)).ok();
        marker.begin().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    sweeper.join().unwrap();

    assert_eq!(
        abandoned.load(Ordering::SeqCst),
        0,
        "a sweep racing marker creation must never abandon the attempt"
    );
    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Pending
    );
    assert!(active(&context, &receipt));
}

#[test]
fn a_second_begin_on_a_recorded_wait_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "repeat");
    let marker = Marker::new(&context, "waiting-session", "launch-1", "repeat");
    marker.begin().unwrap();
    let path = marker_path(&context, &receipt);
    let published = fs::symlink_metadata(&path).unwrap();

    // Every compaction poll calls begin() again while the wait is recorded.
    // The receipt is boot-specific, so an existing marker is this attempt's
    // own recording: the repeated call must stay the cheap, failure-free
    // no-op the pre-atomic-publish create-once guard provided, leaving the
    // marker active with this boot's token and writing nothing.
    marker.begin().unwrap();
    let repeated = fs::symlink_metadata(&path).unwrap();

    assert!(active(&context, &receipt));
    assert_eq!(fs::read_to_string(&path).unwrap(), boot_token());
    assert_eq!(
        published.ino(),
        repeated.ino(),
        "the repeated call must not republish the marker"
    );
    assert_eq!(
        published.mtime(),
        repeated.mtime(),
        "the repeated call must not touch the marker"
    );
}

#[test]
fn an_abandoned_attempt_never_pastes() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "abandoned-before-paste");
    let marker = Marker::new(
        &context,
        "waiting-session",
        "launch-1",
        "abandoned-before-paste",
    );
    marker.begin().unwrap();

    // The attempt future is dropped while its delivery is already in flight.
    drop(AttemptGuard::new(&context, receipt.clone()));

    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Refused
    );
    assert!(
        marker.end().is_err(),
        "the delivery must not paste after the receipt became a refusal"
    );
}

#[test]
fn an_attempt_that_never_waited_may_paste() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let marker = Marker::new(&context, "waiting-session", "launch-1", "never-waited");

    assert!(marker.end().is_ok());
}

#[test]
fn an_attempt_that_stops_while_waiting_is_finished_as_abandoned() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "stopped");
    Marker::new(&context, "waiting-session", "launch-1", "stopped")
        .begin()
        .unwrap();

    drop(AttemptGuard::new(&context, receipt.clone()));

    let result = store::lookup(&context, &receipt).unwrap().unwrap();
    assert_eq!(result.receipt.outcome, Outcome::Refused);
    assert_eq!(result.receipt.code.as_deref(), Some(ABANDONED_CODE));
    assert!(!active(&context, &receipt));
}

#[test]
fn a_stopped_attempt_that_already_pasted_stays_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "pasted");

    drop(AttemptGuard::new(&context, receipt.clone()));

    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Unknown,
        "without a marker the prompt may have been pasted"
    );
}

#[test]
fn a_published_attempt_only_clears_its_marker() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "published");
    Marker::new(&context, "waiting-session", "launch-1", "published")
        .begin()
        .unwrap();
    let mut guard = AttemptGuard::new(&context, receipt.clone());
    guard.published();
    drop(guard);

    assert!(!active(&context, &receipt));
    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Unknown,
        "the guard publishes nothing for an attempt that finished on its own"
    );
}
