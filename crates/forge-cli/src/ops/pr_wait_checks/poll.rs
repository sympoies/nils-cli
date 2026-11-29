//! A single budget follows every backend invocation in the polling operation.
use super::*;
use crate::backend::{BackendOutput, BackendSuccess};
use crate::ops::pr_checks::github_gate::{self, RequirementsMemo};
#[cfg(test)]
mod deadline_tests;
pub(crate) mod idle_backoff;
#[cfg(test)]
mod poll_cost_tests;
pub(crate) mod rate_limit_backoff;
#[cfg(test)]
mod rate_limit_tests;

struct DeadlineRunner<'a, R, C> {
    inner: &'a R,
    clock: &'a C,
    deadline: Instant,
}

impl<R: BackendRunner, C: Clock> DeadlineRunner<'_, R, C> {
    fn remaining(&self) -> Result<Duration, ForgeError> {
        let remaining = self.deadline.saturating_duration_since(self.clock.now());
        if remaining.is_zero() {
            Err(ForgeError::unavailable(
                pr_checks::schema_err(),
                "backend_timeout",
                "checks operation exhausted its timeout budget",
                None,
            ))
        } else {
            Ok(remaining)
        }
    }
}

impl<R: BackendRunner, C: Clock> BackendRunner for DeadlineRunner<'_, R, C> {
    fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        self.run_with_timeout(call, None)
    }
    fn run_with_timeout(
        &self,
        call: &BackendCall,
        timeout: Option<Duration>,
    ) -> Result<BackendSuccess, ForgeError> {
        let remaining = self.remaining()?;
        let output = self
            .inner
            .run_with_timeout(call, Some(timeout.map_or(remaining, |t| t.min(remaining))))?;
        self.remaining()?;
        Ok(output)
    }
    fn run_raw(&self, call: &BackendCall) -> Result<BackendOutput, ForgeError> {
        self.run_raw_with_timeout(call, None)
    }
    fn run_raw_with_timeout(
        &self,
        call: &BackendCall,
        timeout: Option<Duration>,
    ) -> Result<BackendOutput, ForgeError> {
        let remaining = self.remaining()?;
        let output = self
            .inner
            .run_raw_with_timeout(call, Some(timeout.map_or(remaining, |t| t.min(remaining))))?;
        self.remaining()?;
        Ok(output)
    }
}

pub(super) fn poll_until_terminal_or_timeout<R: BackendRunner, C: Clock>(
    runner: &R,
    clock: &C,
    global: &GlobalFlags,
    ctx: &ProviderContext,
    args: &PrWaitChecksArgs,
    snapshot_args: &PrChecksArgs,
) -> Result<WaitOutcome, ForgeError> {
    let start = discovery::start().unwrap_or_else(|| clock.now());
    let deadline = discovery::deadline().unwrap_or(start + args.timeout);
    let runner = DeadlineRunner {
        inner: runner,
        clock,
        deadline,
    };
    let presence = CheckPresence::from_allow_no_checks(args.allow_no_checks);
    let mut ever_saw_a_check = false;
    let mut workflows_probed = false;
    // Incomplete snapshots cannot replace the last fully observed state.
    let mut last = pr_checks::aggregate(ctx, Vec::new(), args.required_only, None);
    last.state = "pending";
    let memo = RequirementsMemo::default();
    let mut previous_fingerprint: Option<String> = None;
    let mut unchanged_polls: u32 = 0;
    let mut throttled_streak: u32 = 0;
    let mut first_poll = true;
    loop {
        // The first GitHub poll is a complete read that fills the memo. Later
        // polls read cheaply while the wait is undecided, and anything that
        // would end the wait is re-collected completely before it is admitted.
        let mut complete = ctx.provider != Provider::GitHub || first_poll;
        first_poll = false;
        let snapshot = loop {
            let result = if complete && ctx.provider == Provider::GitHub {
                github_gate::snapshot_remembering(&runner, ctx, snapshot_args, &memo)
            } else if complete {
                pr_checks::snapshot_for_gate(&runner, global, ctx, snapshot_args)
            } else {
                github_gate::snapshot_polling(&runner, ctx, snapshot_args, &memo)
            };
            let snapshot = match result {
                Ok(snapshot) => {
                    throttled_streak = 0;
                    snapshot
                }
                Err(error) if error.kind() == crate::rate_limit::RATE_LIMITED_KIND => {
                    // Transient: back off (bounded by the budget) and re-read in
                    // the same mode. A throttle that outlasts the budget is
                    // reported as itself, not as a head whose checks never
                    // registered.
                    if clock.now() >= deadline {
                        return Err(error);
                    }
                    throttled_streak = throttled_streak.saturating_add(1);
                    let wait =
                        rate_limit_backoff::delay(error.detail(), throttled_streak, args.interval);
                    let remaining = deadline.saturating_duration_since(clock.now());
                    clock.sleep(wait.min(remaining));
                    if clock.now() >= deadline {
                        return Err(error);
                    }
                    continue;
                }
                Err(error) if error.kind() == "backend_timeout" || clock.now() >= deadline => {
                    // Classify every expiry from admitted history. A partial read
                    // must not turn a never-observed check into a registered one.
                    return Ok(expired(last, start, clock.now(), ever_saw_a_check));
                }
                Err(error) => return Err(error),
            };
            // Backends in tests may not implement timeouts; terminal results still
            // need the same deadline check before they can be admitted.
            let snapshot = gate_visible_checks_when_none_required(ctx, snapshot_args, snapshot);
            if !complete && is_terminal(&snapshot, presence) {
                complete = true;
                continue;
            }
            break snapshot;
        };
        let admitted_at = clock.now();
        if admitted_at >= deadline {
            return Ok(expired(last, start, admitted_at, ever_saw_a_check));
        }
        last = with_duration(snapshot, ms_between(start, admitted_at));
        ever_saw_a_check |= !crate::ops::required_check_gate::nothing_was_checked(&last);
        if is_terminal(&last, presence) {
            // Reaching here with `no-checks` means the caller opted out of
            // check presence, so the empty set is an accepted terminal result.
            return Ok(if matches!(last.state, "success" | pr_checks::NO_CHECKS) {
                WaitOutcome::Success(last)
            } else {
                WaitOutcome::Failed(last)
            });
        }
        let now = clock.now();
        if !ever_saw_a_check
            && !workflows_probed
            && presence == CheckPresence::Required
            && ctx.provider == Provider::GitHub
            && now.saturating_duration_since(start) >= NO_CI_GRACE_PERIOD
        {
            workflows_probed = true;
            let no_workflows = github_repo_has_no_workflows(&runner, ctx);
            if clock.now() >= deadline {
                return Ok(expired(last, start, clock.now(), ever_saw_a_check));
            }
            if no_workflows {
                return Ok(WaitOutcome::NotRegistered(
                    with_duration(last, ms_between(start, clock.now())),
                    NotRegisteredCause::NoWorkflows,
                ));
            }
        }
        let fingerprint = idle_backoff::fingerprint(&last);
        if previous_fingerprint.as_deref() == Some(fingerprint.as_str()) {
            unchanged_polls = unchanged_polls.saturating_add(1);
        } else {
            unchanged_polls = 0;
        }
        previous_fingerprint = Some(fingerprint);
        let remaining = deadline.saturating_duration_since(clock.now());
        let pause = idle_backoff::delay(args.interval, unchanged_polls);
        // Keep a last poll one interval before the deadline, so a long idle
        // pause cannot skip the final reads of the budget.
        let pause = if pause >= remaining && remaining > args.interval {
            remaining - args.interval
        } else {
            pause.min(remaining)
        };
        clock.sleep(pause);
        if clock.now() >= deadline {
            return Ok(expired(last, start, clock.now(), ever_saw_a_check));
        }
    }
}

fn expired(
    snapshot: PrChecksPayload,
    start: Instant,
    now: Instant,
    ever_saw_a_check: bool,
) -> WaitOutcome {
    let snapshot = with_duration(snapshot, ms_between(start, now));
    if !ever_saw_a_check {
        WaitOutcome::NotRegistered(snapshot, NotRegisteredCause::BudgetExpired)
    } else {
        WaitOutcome::TimedOut(snapshot)
    }
}
