//! Per-invocation provider call ceiling and GitHub core-budget floor
//! (sympoies/nils-cli#4568).
//!
//! Gates that read a whole pull request (`pr review-handoff check|inspect`,
//! the `pr merge` review gate, and the `pr deliver` macro) opt in through
//! [`super::RateLimitedRunner::with_call_budget`], or — for `pr deliver`, which
//! legitimately waits on CI for minutes — through
//! [`super::RateLimitedRunner::with_call_budget_no_deadline`], which counts
//! calls against the ceiling and the core floor but leaves the wall clock
//! unbounded. Every provider call the runner issues, including REST passthrough
//! calls and the single reactive retry, then counts against one shared ceiling:
//!
//!   - `FORGE_CLI_MAX_PROVIDER_CALLS` (default 2000) caps the calls of one
//!     invocation. The next call is refused with
//!     `provider_call_budget_exhausted` (exit 69).
//!   - `FORGE_CLI_MAX_PROVIDER_SECONDS` (default 90) caps the wall-clock time
//!     of the gate (sympoies/nils-cli#4592). Once it elapsed, the next call is
//!     refused with `provider_time_budget_exhausted` (exit 69), so a slow
//!     provider ends with a typed refusal before a caller's external timeout
//!     instead of silence. A call already in flight is not interrupted. The
//!     `pr deliver` no-deadline budget leaves this unset: deliver waits for CI
//!     up to its own `--timeout`, so a wall-clock cutoff would misread a slow
//!     but healthy provider as exhausted.
//!   - `FORGE_CLI_CORE_MIN_REMAINING` (default 1000) is the floor for the
//!     GitHub core budget, read from the free `gh api rate_limit` endpoint
//!     before the first counted call and after every
//!     [`CORE_PROBE_INTERVAL`] counted calls. At or below the floor the call is
//!     refused with `provider_rate_limit_low` (exit 69) without waiting,
//!     because the budget is shared. An unreadable probe never blocks; the
//!     ceiling is the backstop. `FORGE_CLI_RATE_LIMIT_GATE=off` turns the floor
//!     off together with the GraphQL gate.
//!
//! A refusal is sticky: once one call is refused every later call is refused
//! too, so a caller that tolerates one failed read can never go on to a
//! provider write. The budget bounds a gate's reads: once `pr merge` passed
//! every gate it releases the budget, so the merge mutation and the reads that
//! report it (merge commit, merge-queue wait) are not counted and a sent merge
//! is reported rather than refused. Ops check [`crate::backend::BackendRunner::call_budget_refusal`]
//! before they report success, so a run that hit the budget never succeeds.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::backend::{BackendCall, BackendProgram, BackendRunner};
use crate::error::ForgeError;

pub const CALL_BUDGET_EXHAUSTED_KIND: &str = "provider_call_budget_exhausted";
pub const TIME_BUDGET_EXHAUSTED_KIND: &str = "provider_time_budget_exhausted";
pub const RATE_LIMIT_LOW_KIND: &str = "provider_rate_limit_low";
const MAX_CALLS_ENV: &str = "FORGE_CLI_MAX_PROVIDER_CALLS";
const MAX_SECONDS_ENV: &str = "FORGE_CLI_MAX_PROVIDER_SECONDS";
const CORE_FLOOR_ENV: &str = "FORGE_CLI_CORE_MIN_REMAINING";
const DEFAULT_MAX_CALLS: u64 = 2000;
/// Below the 115 s timeout delivery callers commonly wrap gates in, with room
/// for one in-flight call and the refusal envelope.
const DEFAULT_MAX_SECONDS: u64 = 90;
const DEFAULT_CORE_FLOOR: u64 = 1000;
/// Counted calls between two core-budget probes.
pub const CORE_PROBE_INTERVAL: u64 = 50;

/// `resources.core` of a `gh api rate_limit` document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreReading {
    pub remaining: u64,
    pub reset: Option<u64>,
}

/// Extract `resources.core` from a `gh api rate_limit` document, or `None`
/// when it is missing or malformed.
pub fn parse_core_reading(json: &str) -> Option<CoreReading> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let core = value.get("resources")?.get("core")?;
    Some(CoreReading {
        remaining: core.get("remaining")?.as_u64()?,
        reset: core.get("reset").and_then(serde_json::Value::as_u64),
    })
}

#[derive(Debug, Clone, Copy)]
enum Stop {
    Exhausted {
        calls: u64,
        ceiling: u64,
    },
    Elapsed {
        calls: u64,
        elapsed: Duration,
        budget: Duration,
    },
    Low {
        reading: CoreReading,
        floor: u64,
    },
}

impl Stop {
    fn error(self) -> ForgeError {
        let schema = nils_common::cli_contract::schema_version_for(crate::cli::BINARY, "error", 1);
        match self {
            Stop::Exhausted { calls, ceiling } => ForgeError::unavailable(
                schema,
                CALL_BUDGET_EXHAUSTED_KIND,
                "provider call budget exhausted before the command reached a decision",
                Some(format!(
                    "calls={calls}; ceiling={ceiling}; env={MAX_CALLS_ENV}; retryable=false"
                )),
            ),
            Stop::Elapsed {
                calls,
                elapsed,
                budget,
            } => ForgeError::unavailable(
                schema,
                TIME_BUDGET_EXHAUSTED_KIND,
                "provider time budget elapsed before the command reached a decision",
                Some(format!(
                    "calls={calls}; elapsed_s={}; budget_s={}; env={MAX_SECONDS_ENV}; retryable=false",
                    elapsed.as_secs(),
                    budget.as_secs()
                )),
            ),
            Stop::Low { reading, floor } => ForgeError::unavailable(
                schema,
                RATE_LIMIT_LOW_KIND,
                "provider core rate-limit budget is at or below the configured floor",
                Some(format!(
                    "remaining={}; floor={floor}; reset={}; env={CORE_FLOOR_ENV}; retryable=true",
                    reading.remaining,
                    reading
                        .reset
                        .map_or_else(|| "unknown".to_string(), |reset| reset.to_string()),
                )),
            ),
        }
    }
}

/// Shared, thread-safe call counter for one invocation.
#[derive(Debug)]
pub struct CallBudget {
    ceiling: u64,
    /// `None` when the core floor is off (rate-limit gate disabled).
    core_floor: Option<u64>,
    calls: AtomicU64,
    started: Instant,
    /// `None` leaves the wall clock unbounded.
    deadline: Option<Duration>,
    stop: OnceLock<Stop>,
    released: AtomicBool,
}

/// Read a non-negative integer environment variable, or `None` when it is
/// unset, blank, or not a `u64`.
fn env_u64(key: &str) -> Option<u64> {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
}

impl CallBudget {
    pub fn new(ceiling: u64, core_floor: Option<u64>) -> Self {
        Self {
            ceiling,
            core_floor,
            calls: AtomicU64::new(0),
            started: Instant::now(),
            deadline: None,
            stop: OnceLock::new(),
            released: AtomicBool::new(false),
        }
    }

    /// Refuse every call once `deadline` elapsed since the budget was made.
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Resolve the ceiling and the core floor from the environment, with no
    /// wall-clock deadline. `gate_enabled` carries `FORGE_CLI_RATE_LIMIT_GATE`,
    /// which also switches the floor. Gates that wait on a provider for minutes
    /// — `pr deliver` waits for CI up to its `--timeout` — count calls against
    /// the ceiling and the floor but must not be cut off by the wall clock, so
    /// they use this constructor instead of [`CallBudget::from_env`].
    pub fn from_env_counting(gate_enabled: bool) -> Self {
        Self::new(
            env_u64(MAX_CALLS_ENV).unwrap_or(DEFAULT_MAX_CALLS),
            gate_enabled.then(|| env_u64(CORE_FLOOR_ENV).unwrap_or(DEFAULT_CORE_FLOOR)),
        )
    }

    /// Resolve the ceiling, deadline and floor from the environment. `gate_enabled`
    /// carries `FORGE_CLI_RATE_LIMIT_GATE`, which also switches the floor.
    pub fn from_env(gate_enabled: bool) -> Self {
        Self::from_env_counting(gate_enabled).with_deadline(Duration::from_secs(
            env_u64(MAX_SECONDS_ENV).unwrap_or(DEFAULT_MAX_SECONDS),
        ))
    }

    /// The sticky refusal, once any call was refused.
    pub fn refusal(&self) -> Option<ForgeError> {
        self.stop.get().map(|stop| stop.error())
    }

    /// Stop counting: later calls are admitted uncounted and unprobed unless a
    /// call was already refused.
    pub fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }

    fn refuse(&self, stop: Stop) -> ForgeError {
        self.stop.get_or_init(|| stop).error()
    }

    /// Admit one provider call or refuse it. `inner` serves the free core
    /// probe, which is never counted.
    pub fn admit<R: BackendRunner>(&self, inner: &R, call: &BackendCall) -> Result<(), ForgeError> {
        if call.program == BackendProgram::Local {
            return Ok(());
        }
        if let Some(stop) = self.stop.get() {
            return Err(stop.error());
        }
        if self.released.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(budget) = self.deadline {
            let elapsed = self.started.elapsed();
            if elapsed >= budget {
                let calls = self.calls.load(Ordering::SeqCst);
                return Err(self.refuse(Stop::Elapsed {
                    calls,
                    elapsed,
                    budget,
                }));
            }
        }
        let ceiling = self.ceiling;
        let previous = match self
            .calls
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |calls| {
                (calls < ceiling).then_some(calls + 1)
            }) {
            Ok(previous) => previous,
            Err(calls) => return Err(self.refuse(Stop::Exhausted { calls, ceiling })),
        };
        if let Some(floor) = self.core_floor
            && call.program == BackendProgram::Gh
            && previous.is_multiple_of(CORE_PROBE_INTERVAL)
            && let Some(reading) = inner
                .run_with_timeout(
                    &super::probe_call(call.resolved_host().unwrap_or("github.com")),
                    Some(super::PROBE_TIMEOUT),
                )
                .ok()
                .and_then(|output| parse_core_reading(&output.stdout))
            && reading.remaining <= floor
        {
            return Err(self.refuse(Stop::Low { reading, floor }));
        }
        Ok(())
    }
}

/// Replace an op's outcome with the budget refusal once the budget refused a
/// call: a run that hit the budget is never reported as decided.
pub fn settle<T, R: BackendRunner + ?Sized>(
    runner: &R,
    outcome: Result<T, ForgeError>,
) -> Result<T, ForgeError> {
    match runner.call_budget_refusal() {
        Some(refusal) => Err(refusal),
        None => outcome,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    use pretty_assertions::assert_eq;

    use crate::backend::BackendSuccess;
    use crate::ops::pr_wait_checks::SystemClock;
    use crate::rate_limit::{GateConfig, RateLimitedRunner};

    /// A provider that never reaches a terminal state: every call succeeds and
    /// asks for more. Probes answer with the scripted core document.
    struct Endless {
        core: Option<&'static str>,
        calls: Mutex<Vec<String>>,
    }

    impl Endless {
        fn new(core: Option<&'static str>) -> Self {
            Self {
                core,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl BackendRunner for Endless {
        fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
            let argv: Vec<String> = call
                .argv
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let line = argv.join(" ");
            self.calls.lock().unwrap().push(line.clone());
            if line == "api rate_limit" {
                return match self.core {
                    Some(core) => Ok(BackendSuccess {
                        stdout: format!(r#"{{"resources":{{"core":{core}}}}}"#),
                        stderr: String::new(),
                    }),
                    None => Ok(BackendSuccess {
                        stdout: r#"{"resources":{"graphql":{"remaining":4000}}}"#.into(),
                        stderr: String::new(),
                    }),
                };
            }
            Ok(BackendSuccess {
                stdout: r#"{"hasNextPage":true}"#.into(),
                stderr: String::new(),
            })
        }

        fn run_with_timeout(
            &self,
            call: &BackendCall,
            _timeout: Option<Duration>,
        ) -> Result<BackendSuccess, ForgeError> {
            self.run(call)
        }
    }

    fn rest_page(page: u64) -> BackendCall {
        BackendCall::new(
            BackendProgram::Gh,
            [
                "api".to_string(),
                format!("repos/o/r/pulls/1/files?page={page}"),
            ],
        )
    }

    fn gate(enabled: bool) -> GateConfig {
        GateConfig {
            enabled,
            ..GateConfig::default()
        }
    }

    #[test]
    fn call_budget_refuses_after_ceiling() {
        let inner = Endless::new(None);
        let runner = RateLimitedRunner::new(&inner, SystemClock, gate(false))
            .with_budget(CallBudget::new(10, None));
        let mut refused = None;
        for page in 1..=100 {
            if let Err(err) = runner.run(&rest_page(page)) {
                refused = Some(err);
                break;
            }
        }
        let err = refused.expect("the ceiling refuses an endless provider");
        assert_eq!(err.kind(), CALL_BUDGET_EXHAUSTED_KIND);
        assert_eq!(err.exit_code(), 69);
        assert_eq!(inner.calls().len(), 10);
        // Sticky: no later call reaches the provider.
        assert!(runner.run(&rest_page(1)).is_err());
        assert_eq!(inner.calls().len(), 10);
        assert_eq!(
            runner.call_budget_refusal().map(|err| err.kind()),
            Some(CALL_BUDGET_EXHAUSTED_KIND)
        );
    }

    #[test]
    fn call_budget_counts_graphql_and_rest_passthrough() {
        let inner = Endless::new(None);
        let runner = RateLimitedRunner::new(&inner, SystemClock, gate(false))
            .with_budget(CallBudget::new(2, None));
        let graphql = BackendCall::new(BackendProgram::Gh, ["api", "graphql"]);
        assert!(runner.run(&graphql).is_ok());
        assert!(runner.run_raw(&rest_page(1)).is_ok());
        assert_eq!(
            runner.run(&graphql).unwrap_err().kind(),
            CALL_BUDGET_EXHAUSTED_KIND
        );
    }

    #[test]
    fn released_budget_admits_uncounted_calls_but_keeps_a_refusal() {
        let inner = Endless::new(None);
        let runner = RateLimitedRunner::new(&inner, SystemClock, gate(false))
            .with_budget(CallBudget::new(1, None));
        runner.run(&rest_page(1)).unwrap();
        runner.release_call_budget();
        for page in 2..=5 {
            runner.run(&rest_page(page)).unwrap();
        }
        assert_eq!(inner.calls().len(), 5);
        assert!(runner.call_budget_refusal().is_none());

        let refused = RateLimitedRunner::new(&inner, SystemClock, gate(false))
            .with_budget(CallBudget::new(1, None));
        refused.run(&rest_page(1)).unwrap();
        assert!(refused.run(&rest_page(2)).is_err());
        refused.release_call_budget();
        assert_eq!(
            refused.run(&rest_page(3)).unwrap_err().kind(),
            CALL_BUDGET_EXHAUSTED_KIND
        );
        assert_eq!(inner.calls().len(), 6);
    }

    #[test]
    fn core_floor_stops_before_call() {
        let inner = Endless::new(Some(r#"{"remaining":100,"reset":1767225600}"#));
        let runner = RateLimitedRunner::new(&inner, SystemClock, gate(true))
            .with_budget(CallBudget::new(10, Some(1000)));
        let err = runner.run(&rest_page(1)).unwrap_err();
        assert_eq!(err.kind(), RATE_LIMIT_LOW_KIND);
        assert_eq!(err.exit_code(), 69);
        assert_eq!(inner.calls(), ["api rate_limit"]);
    }

    #[test]
    fn core_floor_probe_without_core_proceeds_and_reprobes_on_interval() {
        let inner = Endless::new(None);
        let runner = RateLimitedRunner::new(&inner, SystemClock, gate(true))
            .with_budget(CallBudget::new(1000, Some(1000)));
        for page in 0..=CORE_PROBE_INTERVAL {
            runner.run(&rest_page(page)).unwrap();
        }
        let probes = inner
            .calls()
            .iter()
            .filter(|call| *call == "api rate_limit")
            .count();
        assert_eq!(probes, 2);
    }

    #[test]
    fn parse_core_reading_reads_remaining_and_reset() {
        assert_eq!(
            parse_core_reading(r#"{"resources":{"core":{"remaining":7,"reset":9}}}"#),
            Some(CoreReading {
                remaining: 7,
                reset: Some(9)
            })
        );
        assert_eq!(parse_core_reading(r#"{"resources":{}}"#), None);
        assert_eq!(parse_core_reading("not json"), None);
    }
}
