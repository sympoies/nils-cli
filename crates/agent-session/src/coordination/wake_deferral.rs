//! Per-session deferral of every mailbox wake notice.
//!
//! A pending `clear --wait-idle` must reach its idle window; a wake notice
//! starts a new turn and would postpone that window indefinitely. While a
//! deferral is recorded for a session, mail is still accepted and retained,
//! but no wake notice (queued, hook-claimed) is released for that session.
//! Ending the deferral lets the single coalesced generation deliver once.
//!
//! The registry lock is the only writer. Every deferral carries the deadline of
//! the operation that set it, so a crashed holder cannot defer wakes past it.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Registry, lock_registry, now_epoch};
use crate::{CliContext, CliError};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct WakeDeferral {
    pub deadline_epoch: i64,
}

/// Whether wake notices for `session` are held back at `now`.
pub(crate) fn is_deferred(
    deferrals: &BTreeMap<String, WakeDeferral>,
    session: &str,
    now: i64,
) -> bool {
    deferrals
        .get(session)
        .is_some_and(|deferral| now < deferral.deadline_epoch)
}

pub(crate) fn defer(registry: &mut Registry, session: &str, deadline_epoch: i64) {
    registry
        .wake_deferrals
        .insert(session.to_string(), WakeDeferral { deadline_epoch });
}

pub(crate) fn release(registry: &mut Registry, session: &str) -> bool {
    registry.wake_deferrals.remove(session).is_some()
}

/// Drop deferrals whose deadline has passed; the caller holds the registry lock.
pub(crate) fn expire(registry: &mut Registry, now: i64) {
    registry
        .wake_deferrals
        .retain(|_, deferral| now < deferral.deadline_epoch);
}

#[cfg(test)]
pub(crate) fn active(context: &CliContext, session: &str) -> bool {
    lock_registry(context)
        .is_ok_and(|locked| is_deferred(&locked.registry.wake_deferrals, session, now_epoch()))
}

/// Holds a deferral for its lifetime and always releases it, whether the
/// operation completes, fails, is cancelled or times out.
pub(crate) struct Guard<'a> {
    context: &'a CliContext,
    session: String,
}

impl<'a> Guard<'a> {
    pub(crate) fn acquire(
        context: &'a CliContext,
        session: &str,
        deadline_epoch: i64,
    ) -> Result<Self, CliError> {
        let mut locked = lock_registry(context)?;
        expire(&mut locked.registry, now_epoch());
        defer(&mut locked.registry, session, deadline_epoch);
        locked.save()?;
        Ok(Self {
            context,
            session: session.to_string(),
        })
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        // Best effort: the deadline bounds the deferral if this cannot save.
        if let Ok(mut locked) = lock_registry(self.context)
            && release(&mut locked.registry, &self.session)
        {
            let _ = locked.save();
        }
    }
}

#[cfg(test)]
#[path = "wake_deferral_tests.rs"]
mod tests;
