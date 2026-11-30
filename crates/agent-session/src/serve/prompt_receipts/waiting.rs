//! A keyed attempt that waits, unpasted, for Claude compaction to end.
//!
//! The wait runs detached from the HTTP request, so a client that disconnects
//! cannot strand the claim. A durable marker beside the claim records that the
//! prompt has not been pasted yet: a lookup or retry reports `pending` while it
//! exists, and a restart turns it into a terminal refusal. The marker is removed
//! under the session record lock immediately before the paste, so a marker
//! without a result always means nothing was pasted.
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use super::{Outcome, Receipt, ResultRecord, store};
use crate::{CliContext, session_dir};

/// Detached attempts one session may hold at once. Each is a bounded wait.
const MAX_ATTEMPTS_PER_SESSION: usize = 8;
pub(super) const ABANDONED_CODE: &str = "prompt-attempt-abandoned";
pub(super) const SATURATED_CODE: &str = "prompt-attempts-saturated";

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

/// The keyed attempt's marker, handed to the compaction wait.
#[derive(Clone)]
pub(in crate::serve) struct Marker {
    context: CliContext,
    receipt: Receipt,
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
        }
    }

    /// Idempotent: the first compaction sighting records the wait.
    pub(in crate::serve) fn begin(&self) -> io::Result<()> {
        let path = marker_path(&self.context, &self.receipt);
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
        {
            Ok(file) => file.sync_all(),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Called under the record lock right before the paste.
    pub(in crate::serve) fn end(&self) -> io::Result<()> {
        match fs::remove_file(marker_path(&self.context, &self.receipt)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Ends the attempt's marker on every exit path. A published result only needs
/// the marker removed. An attempt that stops without one (panic, runtime
/// shutdown) while the marker still proves nothing was pasted is finished as a
/// terminal refusal instead of staying pending until the next restart.
pub(super) struct AttemptGuard {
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
        let marker = marker_path(&self.context, &self.receipt);
        if !self.published
            && fs::symlink_metadata(&marker).is_ok()
            && store::lookup_finished(&self.context, &self.receipt).is_none()
        {
            let _ = store::finish_at(
                &store::path(&self.context, &self.receipt),
                &refusal(self.receipt.clone(), ABANDONED_CODE, 409),
            );
        }
        let _ = fs::remove_file(marker);
    }
}

fn refusal(receipt: Receipt, code: &str, status: u16) -> ResultRecord {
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
    }
}

pub(super) fn saturated(receipt: Receipt) -> ResultRecord {
    refusal(receipt, SATURATED_CODE, 429)
}

/// Boot recovery: no daemon owns a marker that survived a restart, and a marker
/// means nothing was pasted, so the claim ends as a terminal refusal. Only
/// markers written before `boot` qualify; a newer one belongs to a live attempt,
/// so the walk can run in the background while the listener already serves.
pub(in crate::serve) fn abandon_unfinished(context: &CliContext, boot: SystemTime) -> usize {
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
            let stale = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| modified < boot);
            if !stale {
                continue;
            }
            let claim = marker.with_extension("json");
            if let Some(receipt) = store::claimed_receipt(&claim)
                && store::lookup_finished(context, &receipt).is_none()
                && store::finish_at(&claim, &refusal(receipt, ABANDONED_CODE, 409)).is_ok()
            {
                abandoned += 1;
            }
            let _ = fs::remove_file(&marker);
        }
    }
    abandoned
}

#[cfg(test)]
mod tests;
