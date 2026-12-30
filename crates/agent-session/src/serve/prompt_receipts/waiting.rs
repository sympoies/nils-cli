//! A keyed attempt that waits, unpasted, for Claude compaction to end or for a
//! pending provider event to be written.
//!
//! The wait runs detached from the HTTP request, so a client that disconnects
//! cannot strand the claim. A durable marker beside the claim records that the
//! prompt has not been pasted yet: a lookup or retry reports `pending` while it
//! exists, and a restart turns it into a terminal refusal. The marker is removed
//! under the session record lock immediately before the paste, so a marker
//! without a result always means nothing was pasted.
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::{Outcome, Receipt, ResultRecord, store};
use crate::CliContext;

/// Detached attempts one session may hold at once. Each is a bounded wait.
const MAX_ATTEMPTS_PER_SESSION: usize = 8;
pub(super) const ABANDONED_CODE: &str = "prompt-attempt-abandoned";
pub(super) const SATURATED_CODE: &str = "prompt-attempts-saturated";

/// Identifies this process: a marker written by another boot has no live owner.
fn boot_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

static ACTIVE: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// One detached attempt's place in its session's bounded set.
pub(in crate::serve) struct Slot(String);

pub(in crate::serve) fn acquire(session: &str) -> Option<Slot> {
    let mut active = ACTIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let count = active.entry(session.to_string()).or_default();
    if *count >= MAX_ATTEMPTS_PER_SESSION {
        return None;
    }
    *count += 1;
    Some(Slot(session.to_string()))
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut active = ACTIVE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = active.get_mut(&self.0) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                active.remove(&self.0);
            }
        }
    }
}

fn marker_path(context: &CliContext, receipt: &Receipt) -> PathBuf {
    store::path(context, receipt).with_extension("waiting")
}

/// Whether the claim for this receipt is waiting and has not been pasted.
pub(super) fn active(context: &CliContext, receipt: &Receipt) -> bool {
    fs::symlink_metadata(marker_path(context, receipt)).is_ok()
}

/// The keyed attempt's marker, handed to the wait before the paste.
#[derive(Clone)]
pub(in crate::serve) struct Marker {
    context: CliContext,
    receipt: Receipt,
    /// Shared by every clone: once the wait was recorded, a missing marker
    /// means the attempt was abandoned and must not paste.
    begun: Arc<AtomicBool>,
}

impl Marker {
    pub(in crate::serve) fn new(
        context: &CliContext,
        session_id: &str,
        incarnation: &str,
        request_id: &str,
    ) -> Self {
        Self {
            context: context.clone(),
            receipt: Receipt::unknown(
                session_id.to_string(),
                incarnation.to_string(),
                request_id.to_string(),
            ),
            begun: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Idempotent: every refused attempt keeps the wait recorded.
    pub(in crate::serve) fn begin(&self) -> io::Result<()> {
        let path = marker_path(&self.context, &self.receipt);
        // Once the wait is recorded, later polls must stay the
        // cheap, failure-free no-ops the pre-atomic-publish create-once
        // guard provided. The receipt is boot-specific, so an existing
        // marker is this attempt's own recording; re-staging on every poll
        // would multiply fsyncs and let a transient ENOSPC/EMFILE/EIO abort
        // an attempt whose marker is already in place.
        if fs::symlink_metadata(&path).is_ok() {
            self.begun.store(true, Ordering::SeqCst);
            return Ok(());
        }
        // The marker must appear atomically with its token: a boot sweep reads
        // markers in the background while the listener already serves, and a
        // marker without this boot's token ends the claim as abandoned. Stage
        // the token in a temporary file in the same directory and rename it
        // into place, so no read ever sees a live attempt's marker without
        // its token. The staged name keeps the sweep away until the rename.
        let staged = path.with_extension(format!("waiting-{}", uuid::Uuid::new_v4().simple()));
        let result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&staged)?;
            file.write_all(boot_token().as_bytes())?;
            file.sync_all()?;
            fs::rename(&staged, &path)
        })();
        if result.is_err() {
            // A failed publish leaves no staged file behind; when staging
            // never produced it, the removal is a no-op.
            let _ = fs::remove_file(&staged);
        }
        result?;
        self.begun.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Called under the record lock right before the paste. Removing the marker
    /// is the single decision point: if the attempt was abandoned meanwhile the
    /// marker is gone, and the paste must not happen.
    pub(in crate::serve) fn end(&self) -> io::Result<()> {
        match fs::remove_file(marker_path(&self.context, &self.receipt)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if self.begun.load(Ordering::SeqCst) {
                    Err(io::Error::other(
                        "the attempt was abandoned while it waited",
                    ))
                } else {
                    Ok(())
                }
            }
            Err(error) => Err(error),
            Ok(()) => Ok(()),
        }
    }
}

/// Ends the attempt's marker on every exit path. A published result only needs
/// the marker removed. An attempt that stops without one (panic, runtime
/// shutdown) while the marker still proves nothing was pasted is finished as a
/// terminal refusal instead of staying pending until the next restart.
pub(in crate::serve) struct AttemptGuard {
    context: CliContext,
    receipt: Receipt,
    published: bool,
}

impl AttemptGuard {
    pub(super) fn new(context: &CliContext, receipt: Receipt) -> Self {
        Self {
            context: context.clone(),
            receipt,
            published: false,
        }
    }

    pub(super) fn published(&mut self) {
        self.published = true;
    }
}

impl Drop for AttemptGuard {
    fn drop(&mut self) {
        // Removing the marker decides who owns the attempt's end: if the
        // delivery already took it to paste, this guard wins nothing.
        let owned = fs::remove_file(marker_path(&self.context, &self.receipt)).is_ok();
        if owned
            && !self.published
            && store::lookup_finished(&self.context, &self.receipt).is_none()
        {
            let _ = store::finish_at(
                &store::path(&self.context, &self.receipt),
                &refusal(self.receipt.clone(), ABANDONED_CODE, 409),
            );
        }
    }
}

pub(super) fn refusal(receipt: Receipt, code: &str, status: u16) -> ResultRecord {
    ResultRecord {
        receipt: Receipt {
            outcome: Outcome::Refused,
            code: Some(code.into()),
            confirmation_diagnostic: None,
            ..receipt
        },
        status,
        queued: false,
        history_turn_id: None,
        history_session_id: None,
        native_confirmation: None,
        agy_baseline: None,
    }
}

pub(super) fn saturated(receipt: Receipt) -> ResultRecord {
    refusal(receipt, SATURATED_CODE, 429)
}

/// Boot recovery: a marker written by another boot has no live owner, and a
/// marker means nothing was pasted, so the claim ends as a terminal refusal.
/// A marker carrying this boot's token belongs to a live attempt, so the walk
/// can run in the background while the listener already serves.
pub(in crate::serve) fn abandon_unfinished(context: &CliContext) -> usize {
    let Ok(sessions) = fs::read_dir(context.state_dir.join("sessions")) else {
        return 0;
    };
    let mut abandoned = 0;
    for session in sessions.flatten() {
        let Ok(entries) = fs::read_dir(session.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let marker = entry.path();
            if marker.extension().and_then(|ext| ext.to_str()) != Some("waiting") {
                continue;
            }
            // A failed read proves no ownership. Even a missing marker can
            // be replaced by a live one before removal.
            let Ok(token) = fs::read_to_string(&marker) else {
                continue;
            };
            if token == boot_token() {
                continue;
            }
            let claim = marker.with_extension("json");
            // Winning the removal is what makes the refusal safe to write.
            if fs::remove_file(&marker).is_ok()
                && let Some(receipt) = store::claimed_receipt(&claim)
                && store::lookup_finished(context, &receipt).is_none()
                && store::finish_at(&claim, &refusal(receipt, ABANDONED_CODE, 409)).is_ok()
            {
                abandoned += 1;
            }
        }
    }
    abandoned
}

#[cfg(test)]
mod tests;
