//! Per-session deferral of every mailbox wake notice.
//!
//! A pending `clear --wait-idle` must reach its idle window; a wake notice
//! starts a new turn and would postpone that window indefinitely. While a
//! deferral is recorded for a session incarnation, mail is still accepted and
//! retained, but no wake notice is released for it: not a queued generation,
//! not a hook claim, and not an attempt claimed under the quiescence guard.
//! Ending the last deferral lets the single coalesced generation deliver once.
//!
//! The truth lives in a side file (`wake-deferrals.json`) written atomically
//! under its own lock, not in the registry: a registry saved by a binary that
//! predates deferrals drops unknown fields, and a registry fence would refuse
//! every such binary, hooks included. `lock_registry` overlays the side file
//! onto the in-memory registry, so the gates read it unchanged. The registry
//! JSON keeps a best-effort mirror for older hook binaries, never read back.
//! Each holder owns its own record, so concurrent holders cannot release one
//! another, and every record carries the deadline of the operation that set
//! it, so a crashed holder cannot defer wakes past it.
use std::path::Path;

use nils_common::fs::{SECRET_FILE_MODE, write_atomic};
use serde::{Deserialize, Serialize};

use super::{Registry, coordination_root, lock_private_store, lock_registry, now_epoch};
use crate::{CliContext, CliError};

const SIDE_FILE: &str = "wake-deferrals.json";
const SIDE_LOCK: &str = "wake-deferrals.lock";
const MAX_SIDE_FILE_BYTES: u64 = 1 << 20;

#[derive(Default, Deserialize, Serialize)]
struct SideFile {
    #[serde(default)]
    deferrals: Vec<WakeDeferral>,
}

/// Lock-free read: the file is replaced atomically. Unreadable means none.
pub(super) fn read_side_file(root: &Path) -> Vec<WakeDeferral> {
    try_read_side_file(root).unwrap_or_default()
}

// A mutation must never replace an unreadable store with an empty one.
fn try_read_side_file(root: &Path) -> Result<Vec<WakeDeferral>, CliError> {
    let path = root.join(SIDE_FILE);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(super::store_unavailable()),
    };
    if !metadata.is_file() || metadata.len() > MAX_SIDE_FILE_BYTES {
        return Err(super::store_unavailable());
    }
    let bytes = std::fs::read(path).map_err(|_| super::store_unavailable())?;
    serde_json::from_slice::<SideFile>(&bytes)
        .map(|side| side.deferrals)
        .map_err(|_| super::store_corrupt())
}

/// The side file wins over whatever the registry JSON carried.
pub(super) fn overlay(root: &Path, registry: &mut Registry) {
    registry.wake_deferrals = read_side_file(root);
}

fn update_side_file<T>(
    context: &CliContext,
    change: impl FnOnce(&mut Vec<WakeDeferral>) -> T,
) -> Result<T, CliError> {
    let _lock = lock_private_store(context, SIDE_LOCK)?;
    let root = coordination_root(context)?;
    let mut deferrals = try_read_side_file(&root)?;
    let result = change(&mut deferrals);
    let bytes = serde_json::to_vec(&SideFile { deferrals }).map_err(|_| super::store_corrupt())?;
    if bytes.len() as u64 > MAX_SIDE_FILE_BYTES {
        return Err(super::store_unavailable());
    }
    write_atomic(&root.join(SIDE_FILE), &bytes, SECRET_FILE_MODE)
        .map_err(|_| super::store_unavailable())?;
    Ok(result)
}

/// Refresh the registry's mirror from the side file (best effort).
fn refresh_mirror(context: &CliContext) {
    if let Ok(mut locked) = lock_registry(context) {
        let _ = locked.save();
    }
}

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

#[cfg(test)]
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

#[cfg(test)]
pub(crate) fn release(registry: &mut Registry, owner: &str) -> bool {
    let before = registry.wake_deferrals.len();
    registry.wake_deferrals.retain(|d| d.owner != owner);
    registry.wake_deferrals.len() != before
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

fn insert(
    context: &CliContext,
    session: &str,
    incarnation: &str,
    owner: &str,
    deadline: impl FnOnce(i64) -> i64,
) -> Result<i64, CliError> {
    update_side_file(context, |deferrals| {
        let now = now_epoch();
        let deadline_epoch = deadline(now);
        deferrals.retain(|d| now < d.deadline_epoch && d.owner != owner);
        deferrals.push(WakeDeferral {
            session_id: session.to_string(),
            incarnation: incarnation.to_string(),
            owner: owner.to_owned(),
            deadline_epoch,
        });
        deadline_epoch
    })
}

pub(super) fn command(
    context: &CliContext,
    args: crate::cli::MessageDeferWakeArgs,
) -> Result<serde_json::Value, CliError> {
    if crate::non_empty_env("AGENT_SESSION_ID").is_some() {
        return Err(CliError::data(
            "message-defer-wake-forbidden",
            "wake deferral requires an operator outside a managed session",
            None,
        ));
    }
    let session = &args.session;
    let incarnation = &args.incarnation;
    let result = if let Some(ttl) = args.ttl_secs {
        let conflict = || {
            CliError::data(
                "session-incarnation-conflict",
                "expected runtime is not current",
                None,
            )
        };
        let authority =
            crate::lock_exact_session_authority(context, session)?.ok_or_else(conflict)?;
        if super::incarnation(&authority.record)? != *incarnation {
            return Err(conflict());
        }
        let holder = uuid::Uuid::new_v4().to_string();
        let deadline = insert(
            context,
            session,
            incarnation,
            &format!("external:{holder}"),
            |now| now + i64::from(ttl),
        )?;
        drop(authority);
        refresh_mirror(context);
        if now_epoch() >= deadline {
            return Err(CliError::runtime(
                "message-defer-wake-expired",
                "wake deferral expired during acquisition",
                None,
            ));
        }
        serde_json::json!({"holder": holder, "deadline_epoch": deadline})
    } else {
        // Cleanup can run after a relaunch. Never follow it or release a clear guard.
        let owner = format!(
            "external:{}",
            args.release.expect("clap requires an action")
        );
        let mut released = false;
        update_side_file(context, |deferrals| {
            let now = now_epoch();
            deferrals.retain(|d| {
                if d.deadline_epoch <= now {
                    return false;
                }
                if d.owner == owner && d.session_id == *session && d.incarnation == *incarnation {
                    released = true;
                    return false;
                }
                true
            });
        })?;
        refresh_mirror(context);
        serde_json::json!({"released": released})
    };
    Ok(result)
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
        insert(context, session, incarnation, &owner, |_| deadline_epoch)?;
        refresh_mirror(context);
        Ok(Self { context, owner })
    }

    /// Move only this clear's deferral, preserving its original expiry.
    pub(crate) fn retarget(&self, incarnation: &str) -> Result<(), CliError> {
        update_side_file(self.context, |deferrals| {
            if let Some(held) = deferrals.iter_mut().find(|d| d.owner == self.owner) {
                held.incarnation = incarnation.to_owned();
            }
        })?;
        refresh_mirror(self.context);
        Ok(())
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        // Best effort: the deadline bounds the deferral if this cannot write.
        let _ = update_side_file(self.context, |deferrals| {
            deferrals.retain(|d| d.owner != self.owner);
        });
        refresh_mirror(self.context);
    }
}

#[cfg(test)]
#[path = "wake_deferral_tests.rs"]
mod tests;
