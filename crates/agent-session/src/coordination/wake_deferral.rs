//! Per-session deferral of every mailbox wake notice.
//!
//! A pending `clear --wait-idle` must reach its idle window; a wake notice
//! starts a new turn and would postpone that window indefinitely. While a
//! deferral is recorded for a session incarnation, mail is still accepted and
//! retained, but no wake notice is released for it: not a queued generation,
//! not a hook claim, and not an attempt claimed under the quiescence guard.
//! Ending the last deferral lets the single coalesced generation deliver once.
//!
//! The registry lock is the only writer. Each holder owns its own record, so
//! concurrent holders cannot release one another, and every record carries the
//! deadline of the operation that set it, so a crashed holder cannot defer
//! wakes past it.
use serde::{Deserialize, Serialize};

use super::{Registry, lock_registry, now_epoch};
use crate::{CliContext, CliError};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct WakeDeferral {
    pub session_id: String,
    pub incarnation: String,
    pub owner: String,
    pub deadline_epoch: i64,
}

/// Whether wake notices for the session incarnation are held back at `now`.
pub(crate) fn is_deferred(
    deferrals: &[WakeDeferral],
    session: &str,
    incarnation: &str,
    now: i64,
) -> bool {
    deferrals.iter().any(|deferral| {
        deferral.session_id == session
            && deferral.incarnation == incarnation
            && now < deferral.deadline_epoch
    })
}

pub(crate) fn defer(
    registry: &mut Registry,
    session: &str,
    incarnation: &str,
    owner: &str,
    deadline_epoch: i64,
) {
    registry.wake_deferrals.retain(|d| d.owner != owner);
    registry.wake_deferrals.push(WakeDeferral {
        session_id: session.to_string(),
        incarnation: incarnation.to_string(),
        owner: owner.to_string(),
        deadline_epoch,
    });
}

pub(crate) fn release(registry: &mut Registry, owner: &str) -> bool {
    let before = registry.wake_deferrals.len();
    registry.wake_deferrals.retain(|d| d.owner != owner);
    registry.wake_deferrals.len() != before
}

/// Drop deferrals whose deadline has passed; the caller holds the registry lock.
pub(crate) fn expire(registry: &mut Registry, now: i64) {
    registry.wake_deferrals.retain(|d| now < d.deadline_epoch);
}

#[cfg(test)]
pub(crate) fn active(context: &CliContext, session: &str, incarnation: &str) -> bool {
    lock_registry(context).is_ok_and(|locked| {
        is_deferred(
            &locked.registry.wake_deferrals,
            session,
            incarnation,
            now_epoch(),
        )
    })
}

/// Holds a deferral for its lifetime and always releases it, whether the
/// operation completes, fails, is cancelled or times out.
pub(crate) struct Guard<'a> {
    context: &'a CliContext,
    owner: String,
}

impl<'a> Guard<'a> {
    pub(crate) fn acquire(
        context: &'a CliContext,
        session: &str,
        incarnation: &str,
        deadline_epoch: i64,
    ) -> Result<Self, CliError> {
        let owner = uuid::Uuid::new_v4().to_string();
        let mut locked = lock_registry(context)?;
        expire(&mut locked.registry, now_epoch());
        defer(
            &mut locked.registry,
            session,
            incarnation,
            &owner,
            deadline_epoch,
        );
        locked.save()?;
        Ok(Self { context, owner })
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        // Best effort: the deadline bounds the deferral if this cannot save.
        if let Ok(mut locked) = lock_registry(self.context)
            && release(&mut locked.registry, &self.owner)
        {
            let _ = locked.save();
        }
    }
}

#[cfg(test)]
#[path = "wake_deferral_tests.rs"]
mod tests;
