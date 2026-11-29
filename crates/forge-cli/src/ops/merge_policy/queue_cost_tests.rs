//! Provider cost of a merge-queue wait, with a fake provider and a fake clock.
use super::*;
use crate::backend::BackendSuccess;
use crate::provider::{DetectionSource, Provider};
use pretty_assertions::assert_eq;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

/// A typical queue wait: the entry sits unchanged for 30 minutes, then merges.
const WAIT: Duration = Duration::from_secs(30 * 60);
/// Provider calls allowed for that wait; the fixed 15-second poll made 121, the
/// idle back-off makes 20.
const CALL_BUDGET: usize = 20;

#[derive(Clone)]
struct FakeClock {
    start: Instant,
    elapsed: Rc<Cell<Duration>>,
    sleeps: Rc<RefCell<Vec<Duration>>>,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            elapsed: Rc::default(),
            sleeps: Rc::default(),
        }
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        self.start + self.elapsed.get()
    }
    fn sleep(&self, dur: Duration) {
        self.elapsed.set(self.elapsed.get() + dur);
        self.sleeps.borrow_mut().push(dur);
    }
}

/// Answers each queue read from the fake clock and records every call.
struct FakeProvider {
    clock: FakeClock,
    calls: RefCell<Vec<Vec<String>>>,
    /// Queue entry position for the elapsed time.
    position: Box<dyn Fn(Duration) -> u32>,
    /// Elapsed time from which the pull request reads as merged.
    merged_at: Duration,
    /// Every read answers this instead when set: an open pull request with no
    /// queue entry.
    left_queue: bool,
    throttles: RefCell<Vec<ForgeError>>,
}

impl FakeProvider {
    fn new(clock: &FakeClock, merged_at: Duration) -> Self {
        Self {
            clock: clock.clone(),
            calls: RefCell::default(),
            position: Box::new(|_| 1),
            merged_at,
            left_queue: false,
            throttles: RefCell::default(),
        }
    }
}

impl BackendRunner for FakeProvider {
    fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        self.calls.borrow_mut().push(
            call.argv
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
        );
        if !self.throttles.borrow().is_empty() {
            return Err(self.throttles.borrow_mut().remove(0));
        }
        let now = self.clock.elapsed.get();
        let stdout = if self.left_queue {
            r#"{"data":{"repository":{"pullRequest":{"state":"OPEN","mergeCommit":null,"mergeQueueEntry":null}}}}"#.to_string()
        } else if now >= self.merged_at {
            r#"{"data":{"repository":{"pullRequest":{"state":"MERGED","mergeCommit":{"oid":"abc"},"mergeQueueEntry":null}}}}"#.to_string()
        } else {
            let position = (self.position)(now);
            format!(
                r#"{{"data":{{"repository":{{"pullRequest":{{"state":"OPEN","mergeCommit":null,"mergeQueueEntry":{{"state":"QUEUED","position":{position}}}}}}}}}}}"#
            )
        };
        Ok(BackendSuccess {
            stdout,
            stderr: String::new(),
        })
    }
}

fn github() -> ProviderContext {
    ProviderContext {
        provider: Provider::GitHub,
        host: "github.com".into(),
        source: DetectionSource::Flag,
        repo: Some("acme/widgets".into()),
    }
}

fn wait(provider: &FakeProvider, timeout: Duration) -> Result<Option<String>, ForgeError> {
    wait_for_merge(
        provider,
        &provider.clock,
        &github(),
        "acme",
        "widgets",
        7,
        timeout,
    )
}

fn throttled(detail: Option<&str>) -> ForgeError {
    ForgeError::unavailable(
        schema_err(),
        crate::rate_limit::RATE_LIMITED_KIND,
        "backend reports the GitHub API rate limit is exhausted",
        detail.map(str::to_owned),
    )
}

#[test]
fn a_thirty_minute_queue_wait_makes_few_read_only_provider_calls() {
    let clock = FakeClock::new();
    let provider = FakeProvider::new(&clock, WAIT);
    assert_eq!(
        wait(&provider, DEFAULT_QUEUE_TIMEOUT).unwrap().as_deref(),
        Some("abc")
    );
    let calls = provider.calls.borrow();
    assert!(
        calls.len() <= CALL_BUDGET,
        "{} provider calls for a 30-minute wait (budget {CALL_BUDGET})",
        calls.len()
    );
    // Only queue reads: the wait after the single enqueue never mutates.
    for call in calls.iter() {
        assert_eq!(&call[..2], ["api", "graphql"]);
        assert!(call.iter().all(|arg| !arg.contains("mutation")), "{call:?}");
    }
}

#[test]
fn an_unchanged_entry_backs_off_to_the_cap_and_any_change_resets_it() {
    let clock = FakeClock::new();
    let mut provider = FakeProvider::new(&clock, Duration::from_secs(3600));
    // The entry advances once, ten minutes in.
    provider.position = Box::new(|now| if now < Duration::from_secs(600) { 3 } else { 2 });
    wait(&provider, Duration::from_secs(1200)).unwrap_err();
    let sleeps = clock.sleeps.borrow();
    assert_eq!(sleeps[0], QUEUE_POLL_INTERVAL);
    assert!(
        sleeps.iter().any(|s| *s == Duration::from_secs(120)),
        "{sleeps:?}"
    );
    assert!(
        sleeps.iter().all(|s| *s <= Duration::from_secs(120)),
        "{sleeps:?}"
    );
    // After the change seen at the first poll past 600 s the pause starts over.
    let mut at = Duration::ZERO;
    let mut reset = None;
    for (index, sleep) in sleeps.iter().enumerate() {
        at += *sleep;
        if at >= Duration::from_secs(600) {
            reset = sleeps.get(index + 1).copied();
            break;
        }
    }
    assert_eq!(reset, Some(QUEUE_POLL_INTERVAL), "{sleeps:?}");
}

#[test]
fn a_rate_limited_poll_is_transient_and_honours_the_retry_hint() {
    let clock = FakeClock::new();
    let provider = FakeProvider::new(&clock, Duration::from_secs(300));
    *provider.throttles.borrow_mut() = vec![throttled(Some("HTTP/2 403\nretry-after: 90"))];
    assert_eq!(
        wait(&provider, DEFAULT_QUEUE_TIMEOUT).unwrap().as_deref(),
        Some("abc")
    );
    assert_eq!(clock.sleeps.borrow()[0], Duration::from_secs(90));
}

#[test]
fn consecutive_rate_limits_double_the_pause() {
    let clock = FakeClock::new();
    let provider = FakeProvider::new(&clock, Duration::from_secs(300));
    *provider.throttles.borrow_mut() = vec![throttled(None), throttled(None)];
    wait(&provider, DEFAULT_QUEUE_TIMEOUT).unwrap();
    let sleeps = clock.sleeps.borrow();
    assert_eq!(sleeps[0], QUEUE_POLL_INTERVAL * 2);
    assert_eq!(sleeps[1], QUEUE_POLL_INTERVAL * 4);
}

#[test]
fn a_rate_limit_that_outlasts_the_wait_is_reported_as_itself() {
    let clock = FakeClock::new();
    let provider = FakeProvider::new(&clock, Duration::from_secs(3600));
    *provider.throttles.borrow_mut() = (0..100).map(|_| throttled(None)).collect();
    let err = wait(&provider, Duration::from_secs(600)).unwrap_err();
    assert_eq!(err.kind(), crate::rate_limit::RATE_LIMITED_KIND);
    assert!(err.message().contains("enqueued, still waiting"));
    assert!(clock.elapsed.get() <= Duration::from_secs(600));
}

#[test]
fn a_pull_request_merged_during_the_last_throttle_pause_reports_the_merge() {
    let clock = FakeClock::new();
    let provider = FakeProvider::new(&clock, Duration::from_secs(1));
    *provider.throttles.borrow_mut() = vec![throttled(Some("HTTP/2 403\nretry-after: 900"))];
    // The throttle pause is cut to the remaining wait; one last read still runs.
    let merged = wait(&provider, Duration::from_secs(600)).unwrap();
    assert_eq!(merged.as_deref(), Some("abc"));
    assert_eq!(provider.calls.borrow().len(), 2);
}

#[test]
fn the_exit_grace_stays_bounded() {
    let clock = FakeClock::new();
    let mut provider = FakeProvider::new(&clock, Duration::from_secs(3600));
    provider.left_queue = true;
    let err = wait(&provider, DEFAULT_QUEUE_TIMEOUT).unwrap_err();
    assert_eq!(err.kind(), "merge_queue_dequeued");
    assert!(
        provider.calls.borrow().len() <= 13,
        "{}",
        provider.calls.borrow().len()
    );
}

#[test]
fn the_default_queue_budget_covers_ninety_minutes_with_polling_margin() {
    assert_eq!(DEFAULT_QUEUE_TIMEOUT, Duration::from_secs(5700));
    let clock = FakeClock::new();
    // Land one idle pause beyond the declared 90-minute check window.
    let provider = FakeProvider::new(&clock, Duration::from_secs(90 * 60 + 120));
    assert_eq!(
        wait(&provider, DEFAULT_QUEUE_TIMEOUT).unwrap().as_deref(),
        Some("abc")
    );
}
