//! Load a stopped managed conversation in place or under a fresh ID.
//! Both paths use one ACP `session/load` and the same writer lock.

use std::fs::File;
use std::path::Path;

use crate::restart::LaunchPlan;
use crate::{AgentKind, CliContext, CliError, SessionRecord, SessionTerminationOperation};

use super::{control, protocol};

mod exact;
pub(super) use exact::{LOAD_KEY, requested};
pub(crate) use exact::{Load, admit, pending, prove_processes, start};

const CAPTURE_METHOD: &str = "agy-acp-session-new";

pub(super) fn conversation_mismatch() -> CliError {
    CliError::data(
        "agy-resume-conversation-mismatch",
        "agy did not resume the recorded conversation",
        None,
    )
}

pub(super) fn writer_live() -> CliError {
    CliError::data(
        "agy-resume-writer-live",
        "another writer holds the recorded agy conversation",
        None,
    )
}

/// The conversation a managed launch published, the only one resume loads.
pub(super) fn conversation(record: &SessionRecord) -> Result<&str, CliError> {
    record
        .provider_resume
        .as_ref()
        .filter(|resume| {
            resume.provider == AgentKind::Agy.as_str()
                && resume.capture_method == CAPTURE_METHOD
                && protocol::valid_conversation_id(&resume.session_id)
        })
        .map(|resume| resume.session_id.as_str())
        .ok_or_else(conversation_mismatch)
}

/// The cross-process writer lock of one conversation. The bridge holds it
/// for its lifetime; it is close-on-exec, so the provider child never does.
pub(super) fn writer_lock(context: &CliContext, id: &str) -> Result<File, CliError> {
    crate::start_resume::conversation_lock(context, AgentKind::Agy, id).map_err(|error| {
        if error.code() == "coordination-lock-timeout" {
            writer_live()
        } else {
            error
        }
    })
}

/// Whether a view may offer resume for this record: the same admission
/// `launch_plan` applies. View-only; the other resume paths keep their own
/// stricter rules.
pub(crate) fn resumable(record: &SessionRecord) -> bool {
    launch_plan(record).is_ok()
}

pub(crate) fn launch_plan(record: &SessionRecord) -> Result<LaunchPlan, CliError> {
    if record.mode != "interactive" {
        return Err(conversation_mismatch());
    }
    let session = conversation(record)?;
    Ok(LaunchPlan {
        agent: AgentKind::Agy,
        args: Vec::new(),
        conversation: Some(session.into()),
    })
}

pub(crate) fn configure_runtime(
    context: &CliContext,
    record: &mut SessionRecord,
) -> Result<(), CliError> {
    let nickname = super::bound(record).map(str::to_owned);
    super::configure_runtime(context, record, nickname.as_deref(), false, None)
}

/// Prove the prior launch's bridge and provider are gone and that no other
/// writer holds or runs the conversation. The writer lock is released again
/// before launch: the new bridge takes it before it spawns the provider.
pub(crate) fn guard_writers(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<Vec<File>, CliError> {
    control::verify_stopped(record).map_err(|reason| {
        crate::session_termination_error(record, reason, SessionTerminationOperation::Resume)
    })?;
    let id = conversation(record)?;
    let _probe = writer_lock(context, id)?;
    crate::start_resume::guard_other_writers(context, AgentKind::Agy, id, Some(record), tmux)
}

/// Wait for the resumed bridge, then publish its processes for this launch.
pub(crate) fn wait_resumed(
    context: &CliContext,
    record: &mut SessionRecord,
) -> Result<(), CliError> {
    if !super::is_ours(record) {
        return Ok(());
    }
    let status = super::wait_bridge(context, record, false)?;
    if status.conversation_id != conversation(record)? {
        return Err(conversation_mismatch());
    }
    control::publish(record, &status)?;
    crate::write_session_record(context, record)
}
