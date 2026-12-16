//! Reaction to a `backend_rate_limited` failure other than the same-credential retry.
use super::RATE_LIMITED_KIND;
use crate::backend::BackendCall;
use crate::error::ForgeError;
use crate::identity::fallback::{self, Plan};

/// What became of a rate-limited call once the read fallback had its say.
pub(super) enum Reaction<T> {
    /// No fallback is configured for the call; the caller keeps its own policy.
    Unconfigured(ForgeError),
    /// The call is settled: the fallback's success, or the original error unchanged.
    Settled(Result<T, ForgeError>),
}

/// Make the one read fallback attempt of `call`, which failed with `original`. The
/// attempt is the only one: when it fails, is limited itself or is skipped the original
/// error is returned, byte for byte. `admit` counts the attempt against the call budget
/// as the primary identity; only `run` is the fallback. `forget_quota` drops the quota
/// reading of the identity that is current while it runs, which is the fallback's.
pub(super) fn read_fallback<T>(
    call: &BackendCall,
    original: ForgeError,
    admit: impl FnOnce() -> Result<(), ForgeError>,
    run: impl FnOnce() -> Result<T, ForgeError>,
    forget_quota: impl FnOnce(),
) -> Reaction<T> {
    match fallback::plan(call) {
        Plan::NotConfigured => Reaction::Unconfigured(original),
        Plan::Skipped => Reaction::Settled(Err(original)),
        Plan::Attempt(attempt) => {
            if admit().is_err() {
                return Reaction::Settled(Err(original));
            }
            match attempt.scope(|| {
                let result = run();
                if result
                    .as_ref()
                    .is_err_and(|err| err.kind() == RATE_LIMITED_KIND)
                {
                    attempt.limited();
                    forget_quota();
                }
                result
            }) {
                Ok(value) => Reaction::Settled(Ok(value)),
                Err(_) => Reaction::Settled(Err(original)),
            }
        }
    }
}

/// The reset time of the quota that throttled `call`, in Unix seconds, read from the
/// free rate-limit probe under the call's own identity, within what is left of the
/// caller's `timeout`. `None` when it cannot be read.
pub(super) fn reset_time<R: crate::backend::BackendRunner>(
    inner: &R,
    call: &BackendCall,
    left: Option<std::time::Duration>,
) -> Option<i64> {
    let timeout = left.map_or(super::PROBE_TIMEOUT, |left| left.min(super::PROBE_TIMEOUT));
    if timeout.is_zero() {
        return None;
    }
    let host = call.resolved_host().unwrap_or("github.com");
    let output = inner
        .run_with_timeout(&super::probe_call(host), Some(timeout))
        .ok()?;
    let value: serde_json::Value = serde_json::from_str(&output.stdout).ok()?;
    let resource = if super::is_graphql_backed(call) {
        "graphql"
    } else {
        "core"
    };
    value
        .get("resources")?
        .get(resource)?
        .get("reset")?
        .as_i64()
        .filter(|reset| *reset > 0)
}

/// Queue the rate-limited write `call` instead of retrying it, when an enforced
/// policy classifies it as a write. A write that cannot be queued returns its
/// original error with `details.queue` saying why.
pub(super) fn queue_write<T>(
    call: &BackendCall,
    original: ForgeError,
    reset: impl FnOnce() -> Option<i64>,
    fallback_wait: std::time::Duration,
) -> Reaction<T> {
    use crate::identity::write_authority;
    use crate::write_queue::{self, Actor, Refusal};
    if crate::write_queue::replaying() {
        return Reaction::Settled(Err(original));
    }
    let Some(authority) = write_authority::of(call) else {
        return Reaction::Unconfigured(original);
    };
    let not_before = reset().unwrap_or_else(|| {
        jiff::Timestamp::now().as_second() + i64::try_from(fallback_wait.as_secs()).unwrap_or(0)
    });
    let actor = Actor {
        principal: &authority.principal,
        target: &authority.target,
    };
    let queued = write_queue::enqueue(call, &actor, not_before, |job| {
        authority
            .policy
            .audit_write_job(&nils_common::forge_identity::WriteJobEvent {
                outcome: "write_queued",
                principal: &job.principal,
                target: &authority.target,
                job_id: &job.id,
                reason: RATE_LIMITED_KIND,
                not_before: Some(job.not_before),
                result: None,
            })
            .is_ok()
    });
    Reaction::Settled(Err(match queued {
        Ok(job) => ForgeError::unavailable_with_details(
            nils_common::cli_contract::schema_version_for(crate::cli::BINARY, "identity", 1),
            "write_queued",
            format!(
                "the write was rate limited and queued as job {}; the operation stopped at this call, and any earlier write of it was applied",
                job.id
            ),
            serde_json::json!({
                "job_id": job.id,
                "not_before": job.not_before,
                "command": job.command,
            }),
        ),
        Err(refusal) => {
            let provider_detail = original.detail().map(str::to_owned);
            original.with_details(serde_json::json!({
                "queue": match refusal {
                    Refusal::Unsupported => "unsupported",
                    Refusal::Unavailable => "unavailable",
                },
                "detail": provider_detail,
            }))
        }
    }))
}
