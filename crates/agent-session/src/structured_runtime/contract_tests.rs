//! The fake controls provider behavior and observes writes. The assertions
//! use the same session, delivery and bridge interfaces as production.
use pretty_assertions::assert_eq;
use std::path::Path;
use std::sync::Barrier;
use std::time::{Duration, Instant};

use super::turn::{Confirmation, Outcome};
use super::{Readiness, SendRefusal, for_record};
use crate::send_guard::key::{self, Composer, Evidence};
use crate::{CliContext, CliError, SessionRecord};

pub(crate) trait Fake: Sized {
    fn start() -> Self;
    fn refuse_after_claim() -> Self;
    fn recover(&self);
    fn context(&self) -> &CliContext;
    fn record(&self) -> SessionRecord;
    fn tmux(&self) -> &Path;
    fn writes(&self) -> usize;
    fn guarded(&self, key: &str) -> Result<(), CliError>;
    fn withhold_work(&self);
    fn exit_on_interrupt(&self);
    fn second_bridge(&self) -> Result<(), CliError>;
    const RESTART_REFUSAL: &'static str;
}

fn refused<P: Fake>() -> P {
    let fake = P::refuse_after_claim();
    let failure = fake.guarded("retry").unwrap_err();
    let details = failure.details().unwrap();
    assert_eq!(details["stage"], "claimed");
    assert_eq!(details["dispatched"], false);
    assert_eq!(fake.writes(), 0);
    assert!(matches!(
        key::load(fake.context(), &fake.record(), "retry")
            .unwrap()
            .unwrap()
            .evidence,
        Evidence::NotSubmitted {
            composer: Composer::Absent
        }
    ));
    fake.recover();
    fake
}

pub(crate) fn retry_after_refusal<P: Fake>() {
    let fake = refused::<P>();
    fake.guarded("retry").expect("a refused key is reusable");
    assert_eq!(fake.writes(), 1);
    assert!(matches!(
        key::load(fake.context(), &fake.record(), "retry")
            .unwrap()
            .unwrap()
            .evidence,
        Evidence::Submitted
    ));
    assert_eq!(
        fake.guarded("retry").unwrap_err().code(),
        "send-idempotency-key-used"
    );
    assert_eq!(fake.writes(), 1);
}

pub(crate) fn concurrent_retries<P: Fake>() {
    let fake = refused::<P>();
    let (context, record, tmux) = (fake.context(), fake.record(), fake.tmux());
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let retry = || {
            let mut args = crate::send::unguarded_args(
                record.id.clone(),
                Some("contract prompt".into()),
                vec![crate::SpecialKey::Enter],
                false,
                tmux.to_owned(),
            );
            args.guards = crate::send_guard::GuardArgs {
                require_idle: true,
                require_empty_composer: true,
                expect_runtime: Some(record.runtime.as_ref().unwrap().launch_id.clone()),
                idempotency_key: Some("retry".into()),
                ..Default::default()
            };
            barrier.wait();
            crate::send::send_to_session(context, args).map(drop)
        };
        let other = scope.spawn(retry);
        [retry(), other.join().unwrap()]
    });
    assert_eq!(
        results.iter().filter(|result| result.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(
        results.into_iter().find_map(Result::err).unwrap().code(),
        "send-idempotency-key-used"
    );
    assert_eq!(fake.writes(), 1);
}

/// The bridge answers an interrupt before activity records the end of the
/// turn. Until then a guarded send correctly refuses the pending event.
fn wait_turn_recorded(context: &CliContext, record: &SessionRecord) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let view = crate::activity::activity_status_for_record(context, record).unwrap();
        let state = serde_json::to_value(view.turn_state).unwrap();
        if state["current_turn"].is_null()
            && state["last_turn"].is_object()
            && !crate::activity::pending::event_pending(context, &record.id).unwrap()
        {
            return;
        }
        assert!(Instant::now() < deadline, "turn end not recorded: {state}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub(crate) fn admission<P: Fake>() {
    let fake = P::start();
    let context = fake.context();
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let send = || {
            barrier.wait();
            runtime.send(context, &record, "race", Duration::from_secs(3), None)
        };
        let other = scope.spawn(send);
        [send(), other.join().unwrap()]
    });
    assert!(
        matches!(
            results,
            [Ok(Confirmation::ProviderWork), Err(SendRefusal::Busy)]
                | [Err(SendRefusal::Busy), Ok(Confirmation::ProviderWork)]
        ),
        "{results:?}"
    );
    assert_eq!(fake.writes(), 1);
    assert_eq!(
        fake.guarded("retry").unwrap_err().code(),
        "send-session-not-idle"
    );
    assert_eq!(fake.writes(), 1);
    // The fake completes normally in response to cancellation.
    assert!(runtime.controls(&record).interrupt);
    assert_eq!(runtime.interrupt(context, &record), Ok(Outcome::Completed));
    wait_turn_recorded(context, &record);
    fake.guarded("retry").unwrap();
    assert_eq!(fake.writes(), 2);
}

pub(crate) fn uncertain<P: Fake>() {
    let fake = P::start();
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    fake.withhold_work();
    let _budget = crate::send::test_budget::Scope::enter(Duration::from_millis(900));
    let failure = fake.guarded("uncertain").unwrap_err();
    assert_eq!(failure.code(), "send-native-unconfirmed");
    assert_eq!(failure.details().unwrap()["dispatched"], true);
    assert_eq!(
        runtime.interrupt(fake.context(), &record),
        Ok(Outcome::Completed)
    );
    // Idle again: only the consumed claim can stop this replay.
    assert_eq!(runtime.readiness(fake.context(), &record), Readiness::Idle);
    assert_eq!(
        fake.guarded("uncertain").unwrap_err().code(),
        "send-idempotency-key-used"
    );
    assert_eq!(fake.writes(), 1);
}

pub(crate) fn identity<P: Fake>() {
    let fake = P::start();
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    let mut stale = record.clone();
    stale.runtime.as_mut().unwrap().launch_id.push_str("-stale");
    let mut foreign = record.clone();
    foreign.provider_resume.as_mut().unwrap().session_id =
        "00000000-0000-4000-8000-000000000001".into();
    for invalid in [stale, foreign] {
        assert!(matches!(
            runtime.send(
                fake.context(),
                &invalid,
                "foreign",
                Duration::from_secs(3),
                None
            ),
            Err(SendRefusal::Unavailable | SendRefusal::TargetChanged)
        ));
    }
    assert_eq!(fake.writes(), 0);
    assert!(fake.second_bridge().is_err());
    assert_eq!(
        runtime.send(
            fake.context(),
            &record,
            "original",
            Duration::from_secs(3),
            None
        ),
        Ok(Confirmation::ProviderWork)
    );
    assert_eq!(fake.writes(), 1);
}

pub(crate) fn exit<P: Fake>() {
    let fake = P::start();
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    fake.exit_on_interrupt();
    fake.guarded("first").unwrap();
    assert!(runtime.interrupt(fake.context(), &record).is_err());
    assert_eq!(
        runtime.readiness(fake.context(), &record),
        Readiness::Unobservable
    );
    assert_eq!(
        runtime.send(
            fake.context(),
            &record,
            "after exit",
            Duration::from_secs(3),
            None
        ),
        Err(SendRefusal::Unavailable)
    );
    assert_eq!(fake.writes(), 1);
}

pub(crate) fn controls<P: Fake>() {
    let fake = P::start();
    let record = fake.record();
    let view = serde_json::to_value(crate::session_mode::View::for_record(
        fake.context(),
        &record,
    ))
    .unwrap();
    assert_eq!(view["session_controls"]["restart"], false);
    let _lock = crate::acquire_session_record_lock(fake.context(), &record.id).unwrap();
    let refusal = crate::resume_session::resume_session_with_kind(
        fake.context(),
        record,
        fake.tmux(),
        crate::provider_continuity::Kind::Restart,
    )
    .err()
    .expect("restart withheld");
    assert_eq!(refusal.code(), P::RESTART_REFUSAL);
    assert_eq!(fake.writes(), 0);
}

#[path = "../claude_structured/tests.rs"]
mod claude;
