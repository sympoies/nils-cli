//! Scoped controls apply only to this module's waiter threads, never shipped code.
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

const WATCHDOG: Duration = Duration::from_secs(30);
const TOKEN: &str = "synthetic-mailbox-wait-recipient-capability";
const BODY: &str = "MAILBOX-WAIT-CONTENTION-BODY-CANARY";

#[derive(Debug)]
enum Event {
    Polling(usize),
    Contended(usize),
    DeadlineRead(usize),
}

struct Control {
    id: usize,
    acquisitions: usize,
    failures: usize,
    events: mpsc::Sender<Event>,
    start_polling: Option<mpsc::Receiver<()>>,
    after_failure: Option<mpsc::Receiver<()>>,
    lock_budget: Option<Duration>,
    park_deadline_read: Option<mpsc::Receiver<()>>,
}

thread_local! {
    static CONTROL: RefCell<Option<Control>> = const { RefCell::new(None) };
}

struct Scope;
impl Scope {
    fn install(control: Control) -> Self {
        CONTROL.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(control);
        });
        Self
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        CONTROL.with_borrow_mut(|slot| *slot = None);
    }
}

pub(super) fn before_lock(timeout: Duration) -> Duration {
    CONTROL.with_borrow_mut(|slot| {
        let Some(control) = slot else { return timeout };
        control.acquisitions += 1;
        // Authentication is acquisition 1. Park only the first polling read,
        // after authentication and (for any-unread) watcher installation.
        if control.acquisitions == 2
            && let Some(start) = &control.start_polling
        {
            control.events.send(Event::Polling(control.id)).unwrap();
            start.recv_timeout(WATCHDOG).expect("release first poll");
        }
        // The deadline read is the only acquisition at timeout ZERO on an
        // uncontended wait: park there so a test can change authority at the
        // exact point the deadline read begins, after every loop iteration
        // has already passed its own revalidation.
        if timeout.is_zero()
            && let Some(gate) = &control.park_deadline_read
        {
            control
                .events
                .send(Event::DeadlineRead(control.id))
                .unwrap();
            gate.recv_timeout(WATCHDOG).expect("release deadline read");
        }
        if control.acquisitions > 1 {
            timeout.min(control.lock_budget.unwrap_or(timeout))
        } else {
            timeout
        }
    })
}

pub(super) fn lock_failed(error: &CliError) {
    CONTROL.with_borrow_mut(|slot| {
        let Some(control) = slot else { return };
        if (control.start_polling.is_some() && control.acquisitions < 2)
            || error.code() != "coordination-lock-timeout"
        {
            return;
        }
        control.failures += 1;
        control.events.send(Event::Contended(control.id)).unwrap();
        if control.failures == 1
            && let Some(resume) = &control.after_failure
        {
            resume
                .recv_timeout(WATCHDOG)
                .expect("release failed attempt");
        }
    });
}

struct Fixture {
    _temp: tempfile::TempDir,
    context: CliContext,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: temp.path().join("state"),
            host: None,
        };
        let record: SessionRecord = serde_json::from_value(json!({
            "schema_version": crate::SESSION_DOCUMENT_VERSION,
            "id": "recipient", "agent": "codex", "mode": "interactive",
            "cwd": "/fixture/repository", "tmux_session": "fixture-session",
            "created_at": "2030-01-01T00:00:00Z", "updated_at": "2030-01-01T00:00:00Z",
            "runtime": { "kind": "tmux", "tmux_session": "fixture-session", "generation": 1,
                "started_at": "2030-01-01T00:00:00Z", "launch_id": "recipient-incarnation" }
        }))
        .unwrap();
        crate::write_session_record(&context, &record).unwrap();
        broker::test_support::seed_live_broker(
            &context,
            "recipient",
            "recipient-incarnation",
            json!({}),
        );
        write_atomic(
            &capability_path(&context, "recipient", "recipient-incarnation"),
            TOKEN.as_bytes(),
            SECRET_FILE_MODE,
        )
        .unwrap();
        let mut locked = lock_registry(&context).unwrap();
        locked
            .registry
            .brokers
            .get_mut("recipient")
            .unwrap()
            .capability_digest = digest_bytes(TOKEN.as_bytes());
        locked.registry.messages.push(serde_json::from_value(json!({
            "schema_version": "agent-session.message.v1", "message_id": "storm-arrival",
            "sender_session_id": "sender", "sender_incarnation": "sender-incarnation",
            "recipient_session_id": "recipient", "recipient_incarnation": "recipient-incarnation",
            "state": "read", "revision": 1, "reply_to": null, "reply_depth": 0,
            "created_at": timestamp(now_epoch()), "created_at_epoch": now_epoch(),
            "created_at_epoch_millis": now_epoch() * 1000,
            "expires_at": timestamp(now_epoch() + 3600), "expires_at_epoch": now_epoch() + 3600,
            "body_bytes": BODY.len(), "body": BODY
        })).unwrap());
        locked.save().unwrap();
        drop(locked);
        Self {
            _temp: temp,
            context,
        }
    }

    fn args(&self, any_unread: bool, timeout: &str) -> cli::MessageWaitArgs {
        cli::MessageWaitArgs {
            session: "recipient".into(),
            message: (!any_unread).then(|| "storm-arrival".into()),
            if_revision: (!any_unread).then_some(1),
            any_unread,
            newer_than: None,
            timeout: timeout.into(),
            capability_file: Some(capability_path(
                &self.context,
                "recipient",
                "recipient-incarnation",
            )),
            format: nils_common::cli_contract::OutputFormat::Json,
        }
    }
}

fn receive(events: &mpsc::Receiver<Event>) -> Event {
    events.recv_timeout(WATCHDOG).expect("waiter checkpoint")
}

#[test]
fn mailbox_write_storm_all_twenty_waiters_observe_arrival() {
    let fixture = Fixture::new();
    let (events, checkpoints) = mpsc::channel();
    let (results, completed) = mpsc::channel();
    let mut starts = Vec::new();
    let mut resumes = Vec::new();
    let mut threads = Vec::new();
    for id in 0..20 {
        let (start, started) = mpsc::channel();
        let (resume, resumed) = mpsc::channel();
        starts.push(start);
        resumes.push(resume);
        let control = Control {
            id,
            acquisitions: 0,
            failures: 0,
            events: events.clone(),
            start_polling: Some(started),
            after_failure: Some(resumed),
            lock_budget: Some(Duration::ZERO),
            park_deadline_read: None,
        };
        let context = fixture.context.clone();
        let args = fixture.args(id % 2 == 0, "60s");
        let results = results.clone();
        threads.push(thread::spawn(move || {
            let _scope = Scope::install(control);
            let result = mailbox::wait_with_cancellation(&context, args, None);
            results.send((id, result)).unwrap();
        }));
    }
    let mut ready = std::collections::BTreeSet::new();
    for _ in 0..20 {
        let Event::Polling(id) = receive(&checkpoints) else {
            panic!("poll before contention")
        };
        assert!(ready.insert(id));
    }
    let mut holder = lock_registry(&fixture.context).unwrap();
    for start in starts {
        start.send(()).unwrap();
    }
    let mut contended = std::collections::BTreeSet::new();
    for _ in 0..20 {
        let Event::Contended(id) = receive(&checkpoints) else {
            panic!("failed acquisition")
        };
        assert!(contended.insert(id));
    }
    assert_eq!(contended, ready);
    // The real atomic registry writer publishes while holding the same flock.
    // No sleep selects a race: every waiter has already failed acquisition.
    holder.registry.messages[0].state = "unread".into();
    holder.registry.messages[0].revision = 2;
    holder.save().unwrap();
    drop(holder);
    for resume in resumes {
        resume.send(()).unwrap();
    }
    let mut failures = Vec::new();
    for _ in 0..20 {
        let (id, result) = completed.recv_timeout(WATCHDOG).unwrap();
        match result {
            Err(error) => failures.push((id, error.code().to_owned())),
            Ok(value) if id % 2 == 0 => {
                assert_eq!(value["status"], "arrived");
                assert_eq!(value["messages"][0]["message_id"], "storm-arrival");
                assert!(!value.to_string().contains(BODY));
            }
            Ok(value) => {
                assert_eq!(value["revision"], 2);
                assert_eq!(value["body"]["text"], BODY);
            }
        }
    }
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(
        failures,
        Vec::<(usize, String)>::new(),
        "every eligible waiter must recover"
    );
}

fn exhausted_deadline(any_unread: bool) {
    let fixture = Fixture::new();
    let (events, checkpoints) = mpsc::channel();
    let (start, started) = mpsc::channel();
    let (result, completed) = mpsc::channel();
    let context = fixture.context.clone();
    let args = fixture.args(any_unread, "1s");
    let thread = thread::spawn(move || {
        let _scope = Scope::install(Control {
            id: 0,
            acquisitions: 0,
            failures: 0,
            events,
            start_polling: Some(started),
            after_failure: None,
            lock_budget: None,
            park_deadline_read: None,
        });
        let outcome = mailbox::wait_with_cancellation(&context, args, None);
        let failures = CONTROL.with_borrow(|slot| slot.as_ref().unwrap().failures);
        result.send((outcome, failures)).unwrap();
    });
    assert!(matches!(receive(&checkpoints), Event::Polling(0)));
    let holder = lock_private_store(&fixture.context, REGISTRY_LOCK).unwrap();
    start.send(()).unwrap();
    // Keep the holder until completion: a reset deadline never finishes. This
    // watchdog detects a hang; it does not choose when contention or expiry occurs.
    let (outcome, attempts) = completed
        .recv_timeout(WATCHDOG)
        .expect("original deadline must exhaust");
    drop(holder);
    thread.join().unwrap();
    let error = outcome.unwrap_err().into_inner();
    assert_eq!(error.code, "wait-timeout");
    assert_eq!(error.exit_code, if any_unread { 69 } else { 1 });
    assert!(
        attempts > 1,
        "contention must retry without restarting the deadline"
    );
    if any_unread {
        assert_eq!(error.details.unwrap()["recovery"]["kind"], "same_cursor");
    }
}

#[test]
fn mailbox_revision_contention_preserves_original_deadline() {
    exhausted_deadline(false);
}

#[test]
fn mailbox_any_unread_contention_preserves_original_deadline() {
    exhausted_deadline(true);
}

#[test]
fn mailbox_contention_cancellation_is_not_retried_as_contention() {
    for any_unread in [false, true] {
        let fixture = Fixture::new();
        let (events, checkpoints) = mpsc::channel();
        let (start, started) = mpsc::channel();
        let (resume, resumed) = mpsc::channel();
        let (result, completed) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let context = fixture.context.clone();
        let args = fixture.args(any_unread, "60s");
        let thread = thread::spawn(move || {
            let _scope = Scope::install(Control {
                id: 0,
                acquisitions: 0,
                failures: 0,
                events,
                start_polling: Some(started),
                after_failure: Some(resumed),
                lock_budget: Some(Duration::ZERO),
                park_deadline_read: None,
            });
            result
                .send(mailbox::wait_with_cancellation(&context, args, Some(&flag)))
                .unwrap();
        });
        assert!(matches!(receive(&checkpoints), Event::Polling(0)));
        let holder = lock_private_store(&fixture.context, REGISTRY_LOCK).unwrap();
        start.send(()).unwrap();
        assert!(matches!(receive(&checkpoints), Event::Contended(0)));
        cancelled.store(true, Ordering::Release);
        resume.send(()).unwrap();
        let error = completed.recv_timeout(WATCHDOG).unwrap().unwrap_err();
        drop(holder);
        thread.join().unwrap();
        assert_eq!(error.code(), "wait-cancelled");
    }
}

#[test]
fn mailbox_polling_preserves_non_contention_errors_without_retry() {
    for any_unread in [false, true] {
        for case in [
            "capability",
            "incarnation",
            "corrupt",
            "unavailable",
            "untrusted",
        ] {
            let fixture = Fixture::new();
            let (events, checkpoints) = mpsc::channel();
            let (start, started) = mpsc::channel();
            let (result, completed) = mpsc::channel();
            let context = fixture.context.clone();
            let args = fixture.args(any_unread, "60s");
            let thread = thread::spawn(move || {
                let _scope = Scope::install(Control {
                    id: 0,
                    acquisitions: 0,
                    failures: 0,
                    events,
                    start_polling: Some(started),
                    after_failure: None,
                    lock_budget: None,
                    park_deadline_read: None,
                });
                let outcome = mailbox::wait_with_cancellation(&context, args, None);
                let acquisitions = CONTROL.with_borrow(|slot| slot.as_ref().unwrap().acquisitions);
                result.send((outcome, acquisitions)).unwrap();
            });
            assert!(matches!(receive(&checkpoints), Event::Polling(0)));
            let root = coordination_root(&fixture.context).unwrap();
            let expected = match case {
                "capability" => {
                    write_atomic(
                        &capability_path(&fixture.context, "recipient", "recipient-incarnation"),
                        b"synthetic-wrong-recipient-capability",
                        SECRET_FILE_MODE,
                    )
                    .unwrap();
                    "coordination-unauthorized"
                }
                "incarnation" => {
                    let mut locked = lock_registry(&fixture.context).unwrap();
                    locked
                        .registry
                        .brokers
                        .get_mut("recipient")
                        .unwrap()
                        .incarnation = "replacement".into();
                    locked.save().unwrap();
                    "coordination-unauthorized"
                }
                "corrupt" => {
                    fs::write(root.join(REGISTRY_FILE), b"{").unwrap();
                    "coordination-store-corrupt"
                }
                "unavailable" => {
                    fs::remove_file(root.join(REGISTRY_FILE)).unwrap();
                    fs::create_dir(root.join(REGISTRY_FILE)).unwrap();
                    "coordination-unavailable"
                }
                "untrusted" => {
                    fs::remove_file(root.join(REGISTRY_LOCK)).unwrap();
                    std::os::unix::fs::symlink(root.join(REGISTRY_FILE), root.join(REGISTRY_LOCK))
                        .unwrap();
                    "coordination-store-untrusted"
                }
                _ => unreachable!(),
            };
            start.send(()).unwrap();
            let (outcome, acquisitions) = completed.recv_timeout(WATCHDOG).unwrap();
            thread.join().unwrap();
            let error = outcome.unwrap_err();
            assert_eq!(error.code(), expected, "{case}, any_unread={any_unread}");
            assert_eq!(acquisitions, 2, "permanent errors must not retry");
            if matches!(case, "capability" | "incarnation") {
                assert_eq!(
                    error.details().unwrap()["reason_code"],
                    if case == "capability" {
                        "capability-mismatch"
                    } else {
                        "runtime-incarnation-mismatch"
                    }
                );
            }
        }
    }
}

#[test]
fn mailbox_authentication_recovers_from_registry_contention() {
    let fixture = Fixture::new();
    let (events, checkpoints) = mpsc::channel();
    thread::scope(|scope| {
        let mut holder = lock_registry(&fixture.context).unwrap();
        let mut resumes = Vec::new();
        let waiters = [(0, false), (1, true)].map(|(id, any_unread)| {
            let (resume, resumed) = mpsc::channel();
            resumes.push(resume);
            let control = Control {
                id,
                acquisitions: 0,
                failures: 0,
                events: events.clone(),
                start_polling: None,
                after_failure: Some(resumed),
                lock_budget: None,
                park_deadline_read: None,
            };
            let context = &fixture.context;
            let args = fixture.args(any_unread, "60s");
            scope.spawn(move || {
                let _scope = Scope::install(control);
                mailbox::wait_with_cancellation(context, args, None)
            })
        });

        let mut contended = std::collections::BTreeSet::new();
        for _ in &waiters {
            let Event::Contended(id) = receive(&checkpoints) else {
                panic!("authentication must contend before polling");
            };
            assert!(contended.insert(id));
        }
        holder.registry.messages[0].state = "unread".into();
        holder.registry.messages[0].revision = 2;
        holder.save().unwrap();
        drop(holder);
        for resume in resumes {
            resume.send(()).unwrap();
        }

        let [revision, unread] = waiters.map(|waiter| {
            waiter
                .join()
                .unwrap()
                .map_err(|error| error.code().to_owned())
        });
        let failures: Vec<_> = [&revision, &unread]
            .into_iter()
            .filter_map(|result| result.as_ref().err())
            .collect();
        assert!(
            failures.is_empty(),
            "revision and any-unread authentication must recover: {failures:?}"
        );
        assert_eq!(revision.unwrap()["revision"], 2);
        let unread = unread.unwrap();
        assert_eq!(unread["status"], "arrived");
        assert_eq!(unread["messages"][0]["message_id"], "storm-arrival");
        assert!(!unread.to_string().contains(BODY));
    });
}

fn authentication_deadline(any_unread: bool) {
    let fixture = Fixture::new();
    let (events, checkpoints) = mpsc::channel();
    let (result, completed) = mpsc::channel();
    thread::scope(|scope| {
        let holder = lock_private_store(&fixture.context, REGISTRY_LOCK).unwrap();
        let context = &fixture.context;
        let args = fixture.args(any_unread, "1s");
        scope.spawn(move || {
            let _scope = Scope::install(Control {
                id: 0,
                acquisitions: 0,
                failures: 0,
                events,
                start_polling: None,
                after_failure: None,
                lock_budget: None,
                park_deadline_read: None,
            });
            let outcome = mailbox::wait_with_cancellation(context, args, None);
            let failures = CONTROL.with_borrow(|slot| slot.as_ref().unwrap().failures);
            result.send((outcome, failures)).unwrap();
        });
        assert!(matches!(receive(&checkpoints), Event::Contended(0)));
        let (outcome, attempts) = completed.recv_timeout(WATCHDOG).expect("wait deadline");
        drop(holder);
        let error = outcome.unwrap_err().into_inner();
        assert_eq!(error.code, "wait-timeout");
        assert_eq!(error.exit_code, if any_unread { 69 } else { 1 });
        assert!(
            attempts > 1,
            "authentication must retry within the original budget"
        );
        if any_unread {
            assert_eq!(error.details.unwrap()["recovery"]["kind"], "same_cursor");
        }
    });
}

#[test]
fn mailbox_authentication_revision_preserves_original_deadline() {
    authentication_deadline(false);
}

#[test]
fn mailbox_authentication_any_unread_preserves_original_deadline() {
    authentication_deadline(true);
}

// Review of #4863 (F1): the deadline read must not carry weaker authority
// than a loop iteration. Production revocation stops the broker, clears its
// capability digest, and removes the recipient's capability file while
// retaining the recipient's unread rows. The loop's own revalidation refuses
// a revoked session on its next iteration, so the deadline read is the only
// read that can observe a loss no registry write wakes the loop for. Park the
// deadline read before its lock acquisition — after every loop iteration has
// passed its own revalidation — revoke exactly as production does, and
// release: the deadline read must refuse instead of draining retained mail.
#[test]
fn mailbox_any_unread_deadline_read_refuses_broker_revoked_during_wait() {
    let fixture = Fixture::new();
    let (events, checkpoints) = mpsc::channel();
    let (released, gate) = mpsc::channel();
    let (result, completed) = mpsc::channel();
    let thread_context = fixture.context.clone();
    let args = fixture.args(true, "1s");
    let thread = thread::spawn(move || {
        let _scope = Scope::install(Control {
            id: 0,
            acquisitions: 0,
            failures: 0,
            events,
            start_polling: None,
            after_failure: None,
            lock_budget: None,
            park_deadline_read: Some(gate),
        });
        let outcome = mailbox::wait_with_cancellation(&thread_context, args, None);
        result.send(outcome).unwrap();
    });
    // Let the empty inbox checks exhaust the budget, then revoke at the
    // deadline read so no earlier revalidation can observe revocation.
    assert!(matches!(receive(&checkpoints), Event::DeadlineRead(0)));
    let record = crate::load_session_record(&fixture.context, "recipient").unwrap();
    broker::revoke(&fixture.context, &record).unwrap();
    // Revocation retains unread rows; leave the recipient mail to drain so a
    // weaker deadline read would deliver it.
    let mut locked = lock_registry(&fixture.context).unwrap();
    locked.registry.messages[0].state = "unread".into();
    locked.save().unwrap();
    drop(locked);
    released.send(()).unwrap();
    let outcome = completed.recv_timeout(WATCHDOG).unwrap();
    thread.join().unwrap();
    let refusal_code = outcome.as_ref().err().map(|error| error.code().to_owned());
    assert_eq!(
        refusal_code.as_deref(),
        Some("coordination-unauthorized"),
        "the deadline read must refuse the revoked session instead of delivering its retained mail: {outcome:?}"
    );
    let error = outcome.unwrap_err();
    let details = error.details().unwrap();
    assert_eq!(
        details["reason_code"], "capability-file-invalid",
        "the refusal must name the lost capability file: {details}"
    );
}

// Review of #4863 (F2-late): the deadline cutoff must bind to registry
// publication, not to the created-time sample taken before admission. Gate a
// real send after its created-time capture, let the deadline pass while the
// sender still holds the registry lock, then finish saving before releasing
// the deadline read: the row was published after expiry, so the deadline read
// must refuse it with `wait-timeout` instead of delivering it.
#[test]
fn mailbox_any_unread_deadline_read_refuses_mail_published_after_the_deadline() {
    let fixture = Fixture::new();
    let (events, checkpoints) = mpsc::channel();
    let (start, started) = mpsc::channel();
    let (released, gate) = mpsc::channel();
    let (gated, gated_rx) = mpsc::channel();
    let (proceed, proceed_rx) = mpsc::channel();
    let (send_outcome, sent) = mpsc::channel();
    let (result, completed) = mpsc::channel();
    let body = fixture._temp.path().join("late-publication-body.txt");
    fs::write(&body, "MAILBOX-LATE-PUBLICATION-BODY-CANARY").unwrap();
    let send_context = fixture.context.clone();
    let send_args = cli::MessageSendArgs {
        from_session: "recipient".into(),
        to_session: Some("recipient".into()),
        to_machine: None,
        expect_label: None,
        body_file: body,
        capability_file: Some(capability_path(
            &fixture.context,
            "recipient",
            "recipient-incarnation",
        )),
        idempotency_key: "late-publication-regression".into(),
        reply_to: None,
        reply_by: None,
        expires_in: None,
        category: None,
        format: nils_common::cli_contract::OutputFormat::Json,
    };
    let thread_context = fixture.context.clone();
    let args = fixture.args(true, "2s");
    let waiter = thread::spawn(move || {
        let _scope = Scope::install(Control {
            id: 0,
            acquisitions: 0,
            failures: 0,
            events,
            start_polling: Some(started),
            after_failure: None,
            lock_budget: None,
            park_deadline_read: Some(gate),
        });
        result
            .send(mailbox::wait_with_cancellation(&thread_context, args, None))
            .unwrap();
    });
    // The waiter authenticates and parks before its first polling read; the
    // sender then takes the registry lock, samples its created time, and
    // pauses before publication. Releasing the poll only after that pause
    // proves the created-time sample precedes the budget the contended wait
    // burns.
    assert!(matches!(receive(&checkpoints), Event::Polling(0)));
    let sender = thread::spawn(move || {
        mailbox::BEFORE_PUBLICATION.with(|hook| {
            hook.set(Some(Box::new(move || {
                gated.send(()).unwrap();
                proceed_rx.recv_timeout(WATCHDOG).expect("release sender");
            })));
        });
        send_outcome
            .send(mailbox::send(&send_context, send_args))
            .unwrap();
    });
    gated_rx
        .recv_timeout(WATCHDOG)
        .expect("sender paused before publication");
    start.send(()).unwrap();
    // The contended polling read retries inside the budget until expiry and
    // each failed acquisition reports contention. The deadline-read park
    // proves the budget is exhausted while the sender is still inside the
    // lock. A short margin keeps the publication stamp strictly past the
    // deadline millisecond; the event ordering already guarantees expiry,
    // so the margin widens that distance and selects no race.
    loop {
        match receive(&checkpoints) {
            Event::DeadlineRead(0) => break,
            Event::Contended(0) => continue,
            other => panic!("expected contention before the deadline read: {other:?}"),
        }
    }
    thread::sleep(Duration::from_millis(2));
    proceed.send(()).unwrap();
    let sent = sent.recv_timeout(WATCHDOG).unwrap();
    assert!(sent.is_ok(), "the gated send must complete: {sent:?}");
    sender.join().unwrap();
    released.send(()).unwrap();
    let outcome = completed.recv_timeout(WATCHDOG).unwrap();
    waiter.join().unwrap();
    let refusal_code = outcome.as_ref().err().map(|error| error.code().to_owned());
    assert_eq!(
        refusal_code.as_deref(),
        Some("wait-timeout"),
        "the deadline read must refuse mail published after the deadline: {outcome:?}"
    );
    let error = outcome.unwrap_err().into_inner();
    assert_eq!(error.code, "wait-timeout");
    assert_eq!(error.exit_code, 69);
    assert_eq!(error.details.unwrap()["recovery"]["kind"], "same_cursor");
}

// Review of #4863 (round 3): the publication bound must not over-exclude.
// The waiter is already running when the mail is published and the
// notification stays delayed through expiry: the deadline read must still
// return the row published within the budget.
#[test]
fn mailbox_any_unread_wait_returns_mail_published_within_the_budget() {
    let fixture = Fixture::new();
    let (events, checkpoints) = mpsc::channel();
    let (start, started) = mpsc::channel();
    let (send_outcome, sent) = mpsc::channel();
    let (result, completed) = mpsc::channel();
    let body = fixture._temp.path().join("in-budget-body.txt");
    fs::write(&body, "MAILBOX-IN-BUDGET-BODY-CANARY").unwrap();
    let send_context = fixture.context.clone();
    let send_args = cli::MessageSendArgs {
        from_session: "recipient".into(),
        to_session: Some("recipient".into()),
        to_machine: None,
        expect_label: None,
        body_file: body,
        capability_file: Some(capability_path(
            &fixture.context,
            "recipient",
            "recipient-incarnation",
        )),
        idempotency_key: "in-budget-publication-control".into(),
        reply_to: None,
        reply_by: None,
        expires_in: None,
        category: None,
        format: nils_common::cli_contract::OutputFormat::Json,
    };
    let thread_context = fixture.context.clone();
    let args = fixture.args(true, "2s");
    let waiter = thread::spawn(move || {
        let _scope = Scope::install(Control {
            id: 0,
            acquisitions: 0,
            failures: 0,
            events,
            start_polling: Some(started),
            after_failure: None,
            lock_budget: None,
            park_deadline_read: None,
        });
        result
            .send(mailbox::wait_with_cancellation(&thread_context, args, None))
            .unwrap();
    });
    // The waiter is already running: it authenticates, installs its watcher,
    // and parks before its first polling read. The real send then publishes
    // within the budget while the notification stream stays silent.
    assert!(matches!(receive(&checkpoints), Event::Polling(0)));
    let sender = thread::spawn(move || {
        send_outcome
            .send(mailbox::send(&send_context, send_args))
            .unwrap();
    });
    let sent = sent.recv_timeout(WATCHDOG).unwrap();
    let receipt = sent.expect("the send must complete within the budget");
    let message_id = receipt["message_id"]
        .as_str()
        .expect("the receipt carries the message id")
        .to_owned();
    // Cross the deadline with the notification still unprocessed: the parked
    // first read resumes only after expiry, so the deadline read must cover
    // the silent stream and return the in-budget row.
    thread::sleep(Duration::from_millis(2300));
    start.send(()).unwrap();
    let outcome = completed.recv_timeout(WATCHDOG).unwrap();
    sender.join().unwrap();
    waiter.join().unwrap();
    let value = outcome.expect("the in-budget arrival must be returned: {outcome:?}");
    assert_eq!(value["status"], "arrived");
    let messages = value["messages"].as_array().expect("arrival rows");
    assert_eq!(
        messages.len(),
        1,
        "only the in-budget send is unread: {value}"
    );
    assert_eq!(messages[0]["message_id"], message_id.as_str());
}

type WatchEvents = mpsc::Receiver<notify::Result<notify::Event>>;

thread_local! {
    static SILENT_WATCH: std::cell::Cell<Option<(mpsc::Sender<()>, WatchEvents)>> =
        const { std::cell::Cell::new(None) };
}

pub(super) fn install_silent_watcher(events: &mut WatchEvents) {
    if let Some((ready, silent)) = SILENT_WATCH.take() {
        *events = silent;
        ready.send(()).unwrap();
    }
}

#[test]
fn mailbox_any_unread_recovers_from_silent_watcher() {
    let fixture = Fixture::new();
    let context = fixture.context.clone();
    let args = fixture.args(true, "30s");
    let (ready, waiting) = mpsc::channel();
    let (result, completed) = mpsc::channel();
    let waiter = thread::spawn(move || {
        // Keep the channel connected but never deliver any filesystem events.
        let (_sender, silent) = mpsc::channel();
        SILENT_WATCH.set(Some((ready, silent)));
        let outcome = mailbox::wait_with_cancellation(&context, args, None);
        result.send(outcome).unwrap();
    });
    // Publish only after the first read found no unread mail.
    waiting.recv_timeout(WATCHDOG).unwrap();
    let mut locked = lock_registry(&fixture.context).unwrap();
    locked.registry.messages[0].state = "unread".into();
    locked.save().unwrap();
    drop(locked);

    let arrival = completed.recv_timeout(Duration::from_secs(5));
    assert!(arrival.is_ok());
    waiter.join().unwrap();
    assert_eq!(
        arrival.unwrap().unwrap()["messages"][0]["message_id"],
        "storm-arrival"
    );
}
