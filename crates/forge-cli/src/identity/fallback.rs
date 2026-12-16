//! The single read fallback attempt of a rate-limited `api_read`.
//!
//! A thread-local flag marks the attempt so that `prepare_api` authorizes the fallback
//! principal instead of the primary. It is set only around the one backend call and
//! restored on drop, so it cannot outlive that call even when it panics.
use super::{api_authority, error};
use crate::backend::BackendCall;
use crate::error::ForgeError;
use nils_common::forge_identity::{self as identity, Operation};
use std::cell::Cell;

thread_local! { static ATTEMPT: Cell<bool> = const { Cell::new(false) }; }

/// Whether the current backend call is the fallback attempt.
pub(crate) fn active() -> bool {
    ATTEMPT.with(Cell::get)
}

/// A planned fallback attempt; its backend call runs inside [`Attempt::scope`].
pub(crate) struct Attempt {
    fallback_principal: String,
    primary: identity::Selection,
    policy: identity::LoadedPolicy,
}

impl Attempt {
    fn new(
        policy: identity::LoadedPolicy,
        primary: identity::Selection,
        fallback_principal: String,
    ) -> Self {
        Self {
            fallback_principal,
            primary,
            policy,
        }
    }

    /// Record that the fallback was throttled as well.
    pub(crate) fn limited(&self) {
        let _ = self.policy.audit_read_fallback(
            &self.primary,
            &self.fallback_principal,
            None,
            "fallback_limited",
        );
    }
}

/// Restores the flag when the scoped call ends, also on unwind.
struct Marked(bool);

impl Drop for Marked {
    fn drop(&mut self) {
        ATTEMPT.with(|a| a.set(self.0));
    }
}

impl Attempt {
    /// Run `f` with the backend calls of this thread marked as the fallback attempt.
    pub(crate) fn scope<T>(&self, f: impl FnOnce() -> T) -> T {
        let _marked = Marked(ATTEMPT.with(|a| a.replace(true)));
        f()
    }
}

pub(crate) enum Plan {
    /// No fallback applies to this call; behaviour is unchanged.
    NotConfigured,
    /// A fallback is configured but cannot be used for this target.
    Skipped,
    Attempt(Box<Attempt>),
}

/// Decide, and audit, the fallback of a rate-limited `call`. Only an `api_read` whose
/// principal declares a `read_fallback` is ever planned; a write never is.
pub(crate) fn plan(call: &BackendCall) -> Plan {
    let Ok(Some(authority)) = api_authority(call) else {
        return Plan::NotConfigured;
    };
    if authority.operation != Operation::ApiRead || active() {
        return Plan::NotConfigured;
    }
    let (policy, target, path) = (authority.policy, authority.target, authority.path);
    let Ok(primary) = policy.select(&target, path.as_deref(), Operation::ApiRead) else {
        return Plan::NotConfigured;
    };
    let Some(fallback) = policy
        .policy
        .principals
        .get(&primary.principal)
        .and_then(|p| p.read_fallback.clone())
    else {
        return Plan::NotConfigured;
    };
    let Some(selected) =
        policy
            .policy
            .resolve_read_fallback(&primary.principal, &target, path.as_deref())
    else {
        let covered = policy
            .policy
            .resolve(&fallback, &target, path.as_deref(), Operation::ApiRead)
            .is_ok();
        let result = if covered {
            "skipped_same_credential"
        } else {
            "skipped_unresolved"
        };
        let _ = policy.audit_read_fallback(&primary, &fallback, None, result);
        return Plan::Skipped;
    };
    // The decision is recorded before the attempt; without a record there is none.
    if policy
        .audit_read_fallback(&primary, &fallback, Some(&selected.profile_id), "attempted")
        .is_err()
    {
        return Plan::Skipped;
    }
    Plan::Attempt(Box::new(Attempt::new(policy, primary, fallback)))
}

/// Authorize the fallback of the active attempt.
pub(super) fn authorize(call: &BackendCall) -> Result<identity::Authorization, ForgeError> {
    let unavailable = || error(identity::Error::new("identity_read_fallback_unavailable"));
    let authority = api_authority(call)?.ok_or_else(unavailable)?;
    if authority.operation != Operation::ApiRead {
        return Err(unavailable());
    }
    let primary = authority
        .policy
        .select(
            &authority.target,
            authority.path.as_deref(),
            Operation::ApiRead,
        )
        .map_err(error)?;
    authority
        .policy
        .authorize_read_fallback(
            &authority.target,
            authority.path.as_deref(),
            &call.program.executable(),
            &primary,
        )
        .map_err(error)?
        .ok_or_else(unavailable)
}

/// The quota identity of the fallback, while it is the one being called.
pub(super) fn quota_scope(call: &BackendCall) -> Option<identity::QuotaScope> {
    let authority = api_authority(call).ok()??;
    let primary = authority
        .policy
        .select(
            &authority.target,
            authority.path.as_deref(),
            Operation::ApiRead,
        )
        .ok()?;
    authority.policy.fallback_quota_scope(
        &authority.target,
        authority.path.as_deref(),
        &call.program.executable(),
        &primary,
    )
}
