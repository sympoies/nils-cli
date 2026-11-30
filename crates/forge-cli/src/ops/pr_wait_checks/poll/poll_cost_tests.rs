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

    fn sleeps_secs(&self) -> Vec<f64> {
        self.sleeps
            .borrow()
            .iter()
            .map(|d| d.as_secs_f64())
            .collect()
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

/// GitHub fake that records every call. `runs[n]` lists the `(name, finished)`
/// check runs served by the n-th check-runs read (the last entry repeats), and
/// `heads` the head SHA served by the n-th `pr view` (the last entry repeats).
struct CountingGithub {
    calls: RefCell<Vec<String>>,
    runs: Vec<Vec<(&'static str, bool)>>,
    heads: Vec<&'static str>,
    /// Base branch served by the n-th `pr view` (the last entry repeats).
    bases: Vec<&'static str>,
    /// Required contexts served by the n-th requirements read (last repeats).
    required: Vec<&'static [&'static str]>,
    requirement_reads: Cell<usize>,
    run_reads: Cell<usize>,
    head_reads: Cell<usize>,
}

impl CountingGithub {
    fn new(runs: Vec<Vec<(&'static str, bool)>>) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            runs,
            heads: vec!["head1"],
            bases: vec!["main"],
            required: vec![&["build"]],
            requirement_reads: Cell::new(0),
            run_reads: Cell::new(0),
            head_reads: Cell::new(0),
        }
    }

    fn count(&self, needle: &str) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|call| call.contains(needle))
            .count()
    }
}

fn nth<T>(rows: &[T], index: usize) -> &T {
    &rows[index.min(rows.len() - 1)]
}

impl BackendRunner for CountingGithub {
    fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        let argv: Vec<_> = call
            .argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let line = argv.join(" ");
        self.calls.borrow_mut().push(line.clone());
        let stdout = if argv[0] == "pr" && argv[1] == "view" {
            let head = nth(&self.heads, self.head_reads.get());
            let base = nth(&self.bases, self.head_reads.get());
            self.head_reads.set(self.head_reads.get() + 1);
            format!(
                r#"{{"headRefOid":"{head}","baseRefName":"{base}","url":"https://github.com/acme/widgets/pull/1"}}"#
            )
        } else if line.contains("ForgeCheckPoll") {
            // The single-query poll read: head metadata, check runs and
            // statuses of the same commit in one response.
            let head = nth(&self.heads, self.head_reads.get());
            let base = nth(&self.bases, self.head_reads.get());
            self.head_reads.set(self.head_reads.get() + 1);
            let rows = nth(&self.runs, self.run_reads.get());
            self.run_reads.set(self.run_reads.get() + 1);
            let runs: Vec<_> = rows
                .iter()
                .map(|(name, finished)| {
                    let (status, conclusion) = if *finished {
                        ("COMPLETED", r#""SUCCESS""#)
                    } else {
                        ("IN_PROGRESS", "null")
                    };
                    format!(r#"{{"name":"{name}","status":"{status}","conclusion":{conclusion}}}"#)
                })
                .collect();
            format!(
                r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"{head}","baseRefName":"{base}","url":"https://github.com/acme/widgets/pull/1","commits":{{"nodes":[{{"commit":{{"oid":"{head}","checkSuites":{{"totalCount":1,"nodes":[{{"databaseId":9,"app":{{"databaseId":1}},"checkRuns":{{"totalCount":{n},"nodes":[{runs}]}}}}]}},"status":{{"contexts":[]}}}}}}]}}}}}}}}}}"#,
                n = runs.len(),
                runs = runs.join(",")
            )
        } else if argv[1] == "graphql" {
            let names = nth(&self.required, self.requirement_reads.get());
            self.requirement_reads.set(self.requirement_reads.get() + 1);
            let rows: Vec<_> = names
                .iter()
                .map(|name| format!(r#"{{"context":"{name}","app":null}}"#))
                .collect();
            format!(
                r#"{{"data":{{"repository":{{"ref":{{"branchProtectionRule":{{"requiredStatusChecks":[{}]}}}}}}}}}}"#,
                rows.join(",")
            )
        } else if line.contains("/rules/branches/") {
            "[]".into()
        } else if line.contains("/check-runs?") {
            let rows = nth(&self.runs, self.run_reads.get());
            self.run_reads.set(self.run_reads.get() + 1);
            let runs: Vec<_> = rows
                .iter()
                .map(|(name, finished)| {
                    let (status, conclusion) = if *finished {
                        ("completed", r#""success""#)
                    } else {
                        ("in_progress", "null")
                    };
                    format!(
                        r#"{{"name":"{name}","status":"{status}","conclusion":{conclusion},"app":{{"id":1}},"check_suite":{{"id":9}}}}"#
                    )
                })
                .collect();
            format!(
                r#"{{"total_count":{},"check_runs":[{}]}}"#,
                runs.len(),
                runs.join(",")
            )
        } else if line.contains("/status?") {
            r#"{"total_count":0,"statuses":[]}"#.into()
        } else if line.contains("/actions/runs?") {
            r#"{"total_count":0,"workflow_runs":[]}"#.into()
        } else {
            panic!("unexpected gh call: {line}");
        };
        Ok(BackendSuccess {
            stdout,
            stderr: String::new(),
        })
    }
}

fn wait(runner: &CountingGithub) -> (WaitOutcome, RecordingClock) {
    wait_for(runner, Duration::from_secs(3600))
}

fn wait_for(runner: &CountingGithub, timeout: Duration) -> (WaitOutcome, RecordingClock) {
    let clock = RecordingClock::new();
    let global = GlobalFlags {
        format: None,
        remote: "origin".into(),
        provider: None,
        host: None,
        repo: None,
        store_root: None,
        dry_run: false,
    };
    let ctx = ProviderContext {
        provider: Provider::GitHub,
        host: "github.com".into(),
        source: DetectionSource::Flag,
        repo: None,
    };
    let args = PrWaitChecksArgs {
        id: "1".into(),
        timeout,
        interval: Duration::from_secs(10),
        required_only: true,
        allow_no_checks: false,
    };
    let outcome = super::super::compute(runner, &clock, &global, &ctx, &args).unwrap();
    (outcome, clock)
}

#[test]
fn a_wait_decided_on_its_first_poll_costs_one_complete_read() {
    let runner = CountingGithub::new(vec![vec![("build", true)]]);
    let (outcome, clock) = wait(&runner);
    assert!(matches!(outcome, WaitOutcome::Success(_)));
    assert!(clock.sleeps.borrow().is_empty());
    // pr view, check runs, statuses, branch protection, rules, queued runs and
    // the trailing head re-read.
    assert_eq!(runner.calls.borrow().len(), 7);
}

#[test]
fn undecided_polls_skip_the_slow_reads_and_the_verdict_reads_everything() {
    // Three pending polls, then a finished check.
    let runner = CountingGithub::new(vec![
        vec![("build", false)],
        vec![("build", false)],
        vec![("build", false)],
        vec![("build", true)],
    ]);
    let (outcome, _) = wait(&runner);
    assert!(matches!(outcome, WaitOutcome::Success(_)));
    // The two complete reads (first poll and verdict) use the REST rows; the
    // three undecided polls between them are one GraphQL call each.
    assert_eq!(runner.count("ForgeCheckPoll"), 3);
    assert_eq!(runner.count("check-runs?"), 2);
    assert_eq!(runner.count("/status?"), 2);
    assert_eq!(runner.count("pr view"), 4);
    // Required checks and queued runs: read by the two complete reads only.
    assert_eq!(runner.count("ForgeCheckRequirements"), 2);
    assert_eq!(runner.count("/rules/branches/"), 2);
    assert_eq!(runner.count("/actions/runs?"), 2);
    assert_eq!(runner.calls.borrow().len(), 17);
}

#[test]
fn a_head_change_while_collecting_is_not_admitted_as_a_verdict() {
    let mut runner = CountingGithub::new(vec![vec![("build", true)]]);
    // The first poll reads head1, then the head moves before its trailing
    // re-read; the next poll and its confirming read see head2.
    runner.heads = vec!["head1", "head2"];
    let (outcome, clock) = wait(&runner);
    assert!(matches!(outcome, WaitOutcome::Success(_)));
    assert_eq!(clock.sleeps.borrow().len(), 1);
}

#[test]
fn quiet_polls_back_off_and_any_change_starts_the_schedule_over() {
    let mut runner = CountingGithub::new(vec![
        vec![("build", false)],
        vec![("build", false)],
        vec![("build", false)],
        // build finishes; lint is still unregistered
        vec![("build", true)],
        vec![("build", true)],
        vec![("build", true), ("lint", true)],
    ]);
    runner.required = vec![&["build", "lint"]];
    let (outcome, clock) = wait(&runner);
    assert!(matches!(outcome, WaitOutcome::Success(_)));
    assert_eq!(clock.sleeps_secs(), vec![10.0, 15.0, 22.5, 10.0, 15.0]);
}

#[test]
fn a_required_check_dropped_mid_wait_does_not_hold_the_wait_pending() {
    // lint is required when the first poll reads the set, then removed.
    let mut runner = CountingGithub::new(vec![vec![("build", true)]]);
    runner.required = vec![&["build", "lint"], &["build"]];
    let (outcome, clock) = wait(&runner);
    assert!(matches!(outcome, WaitOutcome::Success(_)));
    // One pause: the second poll refreshed the set and found nothing missing.
    assert_eq!(clock.sleeps.borrow().len(), 1);
}

#[test]
fn a_still_missing_required_check_reads_the_required_set_once_per_poll() {
    let mut runner = CountingGithub::new(vec![vec![("build", true)]]);
    // lint stays required and never registers; the wait runs out its budget.
    runner.required = vec![&["build", "lint"]];
    let (outcome, _) = wait_for(&runner, Duration::from_secs(30));
    assert!(matches!(outcome, WaitOutcome::TimedOut(_)));
    // Each undecided poll costs the single rows query plus one required-set
    // refresh (branch protection and rules); the first complete read reads the
    // set once more.
    let polls = runner.count("ForgeCheckPoll");
    assert!(polls > 0);
    assert_eq!(runner.count("ForgeCheckRequirements"), polls + 1);
    assert_eq!(runner.count("/rules/branches/"), polls + 1);
    assert_eq!(runner.count("check-runs?"), 1);
}

#[test]
fn a_last_poll_happens_one_interval_before_the_deadline() {
    let runner = CountingGithub::new(vec![vec![("build", false)]]);
    let (outcome, clock) = wait_for(&runner, Duration::from_secs(600));
    assert!(matches!(outcome, WaitOutcome::TimedOut(_)));
    let sleeps = clock.sleeps.borrow();
    // The budget is spent exactly, and the final pause is one interval long,
    // so the last poll started 10 s before the deadline rather than at the
    // end of a long idle pause.
    assert_eq!(sleeps.iter().sum::<Duration>(), Duration::from_secs(600));
    assert_eq!(*sleeps.last().unwrap(), Duration::from_secs(10));
}

#[test]
fn a_required_check_added_mid_wait_is_enforced_by_the_confirming_read() {
    let mut runner = CountingGithub::new(vec![
        vec![("build", false)],
        vec![("build", true)],
        vec![("build", true)],
        vec![("build", true), ("lint", true)],
    ]);
    // The first read sees only build; lint becomes required afterwards.
    runner.required = vec![&["build"], &["build", "lint"]];
    let (outcome, _) = wait(&runner);
    let WaitOutcome::Success(snapshot) = outcome else {
        panic!("expected success once lint registered and passed");
    };
    // The all-green poll on the stale set was not admitted: lint counts.
    assert_eq!(snapshot.required_count, 2);
}

#[test]
fn a_base_branch_change_reads_the_required_set_again() {
    let mut runner = CountingGithub::new(vec![vec![("build", false)], vec![("build", true)]]);
    // The first poll sees main; later reads see develop.
    runner.bases = vec!["main", "main", "develop"];
    let (outcome, _) = wait(&runner);
    assert!(matches!(outcome, WaitOutcome::Success(_)));
    // First poll, the polling read after the base moved, and the confirming read.
    assert_eq!(runner.count("ForgeCheckRequirements"), 3);
}

#[test]
fn a_steady_state_poll_is_one_provider_call() {
    // Three pending polls, then a finished check. After the first complete
    // read, each undecided poll must cost exactly one provider round trip.
    let runner = CountingGithub::new(vec![
        vec![("build", false)],
        vec![("build", false)],
        vec![("build", false)],
        vec![("build", true)],
    ]);
    let (outcome, _) = wait(&runner);
    assert!(matches!(outcome, WaitOutcome::Success(_)));
    // Complete first read (7), three single-call polls, complete confirming
    // read (7).
    assert_eq!(runner.calls.borrow().len(), 7 + 3 + 7);
    assert_eq!(runner.count("ForgeCheckPoll"), 3);
    assert_eq!(runner.count("check-runs?"), 2);
}
