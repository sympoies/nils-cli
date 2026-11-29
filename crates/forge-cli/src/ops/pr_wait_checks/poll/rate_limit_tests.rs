use super::*;
use crate::provider::DetectionSource;
use pretty_assertions::assert_eq;
use std::cell::{Cell, RefCell};

struct RecordingClock {
    start: Instant,
    elapsed: Cell<Duration>,
    sleeps: RefCell<Vec<Duration>>,
}

impl RecordingClock {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            elapsed: Cell::new(Duration::ZERO),
            sleeps: RefCell::new(Vec::new()),
        }
    }
}

impl Clock for RecordingClock {
    fn now(&self) -> Instant {
        self.start + self.elapsed.get()
    }

    fn sleep(&self, duration: Duration) {
        self.elapsed.set(self.elapsed.get() + duration);
        self.sleeps.borrow_mut().push(duration);
    }
}

/// Serves the queued errors first, then a finished GitLab pipeline.
struct ThrottledThenReady {
    failures: RefCell<Vec<ForgeError>>,
    calls: Cell<usize>,
}

fn throttled(detail: Option<&str>) -> ForgeError {
    ForgeError::unavailable(
        pr_checks::schema_err(),
        crate::rate_limit::RATE_LIMITED_KIND,
        "backend reports the GitHub API rate limit is exhausted",
        detail.map(str::to_owned),
    )
}

impl BackendRunner for ThrottledThenReady {
    fn run(&self, _call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        self.calls.set(self.calls.get() + 1);
        let mut failures = self.failures.borrow_mut();
        if !failures.is_empty() {
            return Err(failures.remove(0));
        }
        Ok(BackendSuccess {
            stdout: r#"{"iid":1,"web_url":"https://gitlab.com/example/project/-/merge_requests/1","head_pipeline":{"status":"success"}}"#.into(),
            stderr: String::new(),
        })
    }
}

fn wait(
    failures: Vec<ForgeError>,
    timeout: Duration,
) -> (Result<WaitOutcome, ForgeError>, RecordingClock, usize) {
    let clock = RecordingClock::new();
    let runner = ThrottledThenReady {
        failures: RefCell::new(failures),
        calls: Cell::new(0),
    };
    let global = GlobalFlags {
        format: None,
        remote: "origin".into(),
        provider: None,
        host: None,
        repo: Some("example/project".into()),
        store_root: None,
        dry_run: false,
    };
    let ctx = ProviderContext {
        provider: Provider::GitLab,
        host: "gitlab.com".into(),
        source: DetectionSource::Flag,
        repo: global.repo.clone(),
    };
    let args = PrWaitChecksArgs {
        id: "1".into(),
        timeout,
        interval: Duration::from_secs(10),
        required_only: true,
        allow_no_checks: false,
    };
    let outcome = super::super::compute(&runner, &clock, &global, &ctx, &args);
    let calls = runner.calls.get();
    (outcome, clock, calls)
}

#[test]
fn rate_limited_reads_back_off_exponentially_and_then_succeed() {
    let (outcome, clock, calls) = wait(
        vec![throttled(None), throttled(None), throttled(None)],
        Duration::from_secs(600),
    );
    assert!(matches!(outcome, Ok(WaitOutcome::Success(_))));
    assert_eq!(calls, 4);
    assert_eq!(
        *clock.sleeps.borrow(),
        vec![
            Duration::from_secs(20),
            Duration::from_secs(40),
            Duration::from_secs(80)
        ]
    );
}

#[test]
fn rate_limited_reads_honour_retry_after() {
    let (outcome, clock, _) = wait(
        vec![throttled(Some("HTTP 403\nRetry-After: 90"))],
        Duration::from_secs(600),
    );
    assert!(matches!(outcome, Ok(WaitOutcome::Success(_))));
    assert_eq!(*clock.sleeps.borrow(), vec![Duration::from_secs(90)]);
}

#[test]
fn a_throttle_that_outlasts_the_budget_is_reported_as_a_rate_limit() {
    let (outcome, clock, _) = wait(
        vec![throttled(Some("Retry-After: 3600"))],
        Duration::from_secs(30),
    );
    // Never "checks_not_registered": the checks were not observable at all.
    assert_eq!(
        outcome.err().map(|e| e.kind()),
        Some(crate::rate_limit::RATE_LIMITED_KIND)
    );
    assert_eq!(*clock.sleeps.borrow(), vec![Duration::from_secs(30)]);
}

#[test]
fn a_zero_hint_cannot_spin_a_persistent_throttle() {
    let failures = (0..100)
        .map(|_| throttled(Some("Retry-After: 0")))
        .collect();
    let (outcome, clock, calls) = wait(failures, Duration::from_secs(30));
    assert_eq!(
        outcome.err().map(|e| e.kind()),
        Some(crate::rate_limit::RATE_LIMITED_KIND)
    );
    // The 10s poll interval is the shortest wait: 30s of budget, 3 reads.
    assert_eq!(calls, 3);
    assert_eq!(*clock.sleeps.borrow(), vec![Duration::from_secs(10); 3]);
}

#[test]
fn other_backend_errors_still_fail_the_wait() {
    let error =
        ForgeError::unavailable(pr_checks::schema_err(), "backend_unavailable", "down", None);
    let (outcome, clock, calls) = wait(vec![error], Duration::from_secs(600));
    assert_eq!(outcome.err().map(|e| e.kind()), Some("backend_unavailable"));
    assert_eq!(calls, 1);
    assert!(clock.sleeps.borrow().is_empty());
}
