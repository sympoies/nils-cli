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
