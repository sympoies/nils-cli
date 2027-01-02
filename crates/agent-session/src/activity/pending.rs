//! Advertise ingress before waiting for the record lock. Guard probes are brief;
//! writers share this lock and wait for a probe rather than dropping an event.
use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use super::ActivityLockMode;
use crate::{CliContext, CliError, SessionRecordLock, session_dir};

const INTENT_FILE: &str = ".activity-ingress.lock";

thread_local! {
    static HELD: RefCell<Vec<(PathBuf, File)>> = const { RefCell::new(Vec::new()) };
}

/// One exclusive ingress fence kept by a delivery across its paste and Enter.
/// While it lives, this thread's own probes see the fence as theirs, so the
/// delivery's guards do not mistake its own hold for a pending hook event.
pub(crate) struct Hold(PathBuf);

/// Writers wait on the fence instead of taking the record lock the delivery
/// holds, so a hook cannot appear between the paste and its Enter.
pub(crate) fn hold(context: &CliContext, id: &str, fence: File) -> Hold {
    let dir = session_dir(context, id);
    HELD.with(|held| held.borrow_mut().push((dir.clone(), fence)));
    Hold(dir)
}

impl Drop for Hold {
    fn drop(&mut self) {
        HELD.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(index) = held.iter().rposition(|(dir, _)| *dir == self.0) {
                held.remove(index);
            }
        });
    }
}

pub(super) struct IngressRecordLock {
    _record: SessionRecordLock,
    _intent: Option<File>,
}

fn open(context: &CliContext, id: &str) -> Result<File, CliError> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(session_dir(context, id).join(INTENT_FILE))
        .map_err(lock_error)
}

pub(super) fn acquire_record(
    context: &CliContext,
    id: &str,
    mode: ActivityLockMode,
    admission: super::EventAdmission,
) -> Result<IngressRecordLock, CliError> {
    // A private bridge projection is an ordered copy of a transition that
    // the single writer already admitted. Advertising it as new provider
    // ingress races the next guarded send after the bridge proved idle.
    let intent = match admission {
        super::EventAdmission::Structured(_) => None,
        super::EventAdmission::Generic | super::EventAdmission::CodexProtocol => {
            Some(ingress_intent(context, id)?)
        }
    };
    let record = match mode {
        ActivityLockMode::Blocking => crate::acquire_session_record_lock(context, id)?,
        ActivityLockMode::NonBlocking => crate::try_acquire_session_record_lock(context, id)?
            .ok_or_else(|| {
                CliError::runtime(
                    "activity-lock-busy",
                    "activity state is busy",
                    Some(serde_json::json!({"id": id})),
                )
            })?,
        ActivityLockMode::Timed(timeout) => {
            crate::acquire_session_record_lock_timed(context, id, timeout)?
        }
    };
    Ok(IngressRecordLock {
        _record: record,
        _intent: intent,
    })
}

fn ingress_intent(context: &CliContext, id: &str) -> Result<File, CliError> {
    let intent = open(context, id)?;
    loop {
        // SAFETY: intent owns this valid file descriptor.
        if unsafe { libc::flock(intent.as_raw_fd(), libc::LOCK_SH) } == 0 {
            break;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(lock_error(err));
        }
    }
    Ok(intent)
}

pub(crate) fn probe_lock(context: &CliContext, id: &str) -> Result<Option<File>, CliError> {
    let dir = session_dir(context, id);
    let held = HELD.with(|held| {
        held.borrow()
            .iter()
            .find(|(held_dir, _)| *held_dir == dir)
            .map(|(_, fence)| fence.try_clone())
    });
    if let Some(shared) = held {
        // A duplicate descriptor shares the lock owned by the retained fence.
        return shared.map(Some).map_err(lock_error);
    }
    let file = open(context, id)?;
    // SAFETY: file owns this valid descriptor. Never wait behind an ingress.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(file));
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(lock_error(err))
    }
}

pub(crate) fn event_pending(context: &CliContext, id: &str) -> Result<bool, CliError> {
    // Closing this temporary descriptor releases the probe before any pane I/O.
    Ok(probe_lock(context, id)?.is_none())
}

/// Detect a provider event that still owns a durable activity transaction.
pub(crate) fn unsettled(context: &CliContext, record: &crate::SessionRecord) -> Option<bool> {
    let path = session_dir(context, &record.id).join(super::ACTIVITY_FILE);
    let document = super::read_document(&path).ok()?;
    super::activity_matches_runtime(&document, record).then_some(
        document.pending_journal.is_some()
            || document.pending_completion.is_some()
            || !document.pending_attention.is_empty()
            || document.overflow_attention.is_some(),
    )
}

/// Why a Claude session's durable activity transaction is not yet settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaudeUnsettled {
    /// A provider event still owns a journal or attention transaction.
    ProviderEvent,
    /// A Stop was accepted but no native idle proof was observed after it.
    CompletionEvidence,
}

fn provider_event_pending(document: &super::ActivityDocument) -> bool {
    document.pending_journal.is_some()
        || !document.pending_attention.is_empty()
        || document.overflow_attention.is_some()
}

fn claude_activity(
    context: &CliContext,
    record: &crate::SessionRecord,
) -> Option<super::ActivityDocument> {
    let path = session_dir(context, &record.id).join(super::ACTIVITY_FILE);
    let mut document = super::read_document(&path).ok()?;
    if !super::activity_matches_runtime(&document, record) {
        return None;
    }
    // Completion clears attention. Check the durable transaction first so
    // projecting a Stop cannot erase a question that still blocks admission.
    if !provider_event_pending(&document) {
        super::claude_completion::settle_claude_completion(context, record, &mut document);
    }
    Some(document)
}

pub(crate) fn clear_needs_claude_sample(
    context: &CliContext,
    record: &crate::SessionRecord,
) -> bool {
    claude_activity(context, record).is_some_and(|document| {
        !provider_event_pending(&document)
            && (document.pending_completion.is_some()
                || super::claude_completion::idle_after_stop(&document).is_some())
    })
}

/// Like [`unsettled`], but a Stop whose post-Stop idle proof is already
/// observed counts as settled. Reads never write activity, so such a Stop keeps
/// its `pending_completion` until the next accepted event materializes it; the
/// status view projects it as completed, and so must a guard reading it.
pub(crate) fn claude_unsettled(
    context: &CliContext,
    record: &crate::SessionRecord,
) -> Option<Option<ClaudeUnsettled>> {
    let document = claude_activity(context, record)?;
    if provider_event_pending(&document) {
        return Some(Some(ClaudeUnsettled::ProviderEvent));
    }
    Some(
        document
            .pending_completion
            .is_some()
            .then_some(ClaudeUnsettled::CompletionEvidence),
    )
}

/// Detect unmatched Claude tool starts in the current runtime.
pub(crate) fn open_claude_tools(
    context: &CliContext,
    record: &crate::SessionRecord,
) -> Option<bool> {
    let document = claude_activity(context, record)?;
    Some(!document.open_tool_calls.is_empty())
}

fn lock_error(err: io::Error) -> CliError {
    CliError::runtime(
        "activity-ingress-lock-failed",
        format!("provider ingress locking failed: {err}"),
        None,
    )
}
