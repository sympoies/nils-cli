//! A conversation switch typed in the provider TUI.
use super::*;
use crate::provider_continuity::Kind;

/// Bind the new conversation of a `SessionStart(source=clear)` hook and record
/// it as a `clear` continuity link, as `agent-session clear` does. The hook
/// must come from the session's own live runtime, so the runtime identity is
/// unchanged and only the provider conversation is new.
pub(crate) fn observe_clear_hook(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    session_id: &str,
) -> Result<(), CliError> {
    let record = load_session_record(context, id)?;
    if record.agent != "claude"
        || record
            .runtime
            .as_ref()
            .is_none_or(|runtime| runtime.launch_id != runtime_id)
    {
        return Err(CliError::data(
            "provider-hook-runtime-mismatch",
            "provider hook runtime does not match the active session runtime",
            None,
        ));
    }
    observe(context, &record, session_id, Some(Kind::Clear))
}

/// Follow a `SessionStart(source=resume)` hook. The start of a relaunched
/// runtime names the bound conversation and changes nothing. Another
/// conversation is a `/resume` in the running provider: the runtime stays and
/// the conversation changes, so it is recorded as a `clear` link.
pub(crate) fn observe_resume_hook(
    context: &CliContext,
    record: &SessionRecord,
    session_id: &str,
) -> Result<(), CliError> {
    if record.provider_resume.is_none() {
        return Ok(());
    }
    if crate::session_model::provider_session_matches(record, session_id) {
        return unfollowed::settle(context, record);
    }
    match reported_by_managed_provider(record) {
        Some(false) => Ok(()),
        Some(true) if valid_id(session_id) => follow(context, record, session_id).map(drop),
        _ => unfollowed::retain(context, record, session_id),
    }
}

/// A primary conversation that the Codex TUI created with `/new` or `/clear`.
pub(crate) fn observe_codex_start(
    context: &CliContext,
    record: &SessionRecord,
    thread_id: &str,
) -> Result<(), CliError> {
    unfollowed::retain(context, record, thread_id)?;
    observe(context, record, thread_id, Some(Kind::Clear))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Switch {
    /// The provider is on the bound conversation.
    Bound,
    /// The binding moved to the conversation the provider shows.
    Followed,
    /// The binding stays, and the session view shows the switch.
    Unfollowed,
}

/// Bind the conversation that the managed provider switched to, unless another
/// session that is not proven stopped is bound to it. Two sessions must not
/// own one conversation; both running sessions stay as they are.
pub(crate) fn follow(
    context: &CliContext,
    expected: &SessionRecord,
    session_id: &str,
) -> Result<Switch, CliError> {
    let record = load_session_record(context, &expected.id)?;
    ensure_same_session_identity(expected, &record)?;
    if crate::session_model::provider_session_matches(&record, session_id) {
        return unfollowed::settle(context, &record).map(|()| Switch::Bound);
    }
    // The scan and the record lock below can take long, and `agent-hook` stops
    // its helper after two seconds. Show the switch before them.
    unfollowed::retain(context, &record, session_id)?;
    let owner =
        unfollowed::live_owner(context, &record, session_id, &crate::resolve_tmux_bin(None));
    if matches!(owner, Ok(None)) {
        observe(context, &record, session_id, Some(Kind::Clear)).map(|()| Switch::Followed)
    } else {
        Ok(Switch::Unfollowed)
    }
}

/// The provider refused to open a conversation and shows it read-only when
/// another process has it open. Show the managed session that owns it.
pub(crate) fn observe_refused_resume(
    context: &CliContext,
    expected: &SessionRecord,
    session_id: &str,
) -> Result<(), CliError> {
    let record = load_session_record(context, &expected.id)?;
    ensure_same_session_identity(expected, &record)?;
    if crate::session_model::provider_session_matches(&record, session_id) {
        return Ok(());
    }
    let tmux = crate::resolve_tmux_bin(None);
    match unfollowed::live_owner(context, &record, session_id, &tmux)? {
        Some(_) => unfollowed::retain(context, &record, session_id),
        None => Ok(()),
    }
}

/// Whether the Claude process that runs this hook is the one in the managed
/// pane. A `claude --resume` inside a tool call inherits the managed identity
/// but runs in its own terminal session. `None` when either side is unknown.
fn reported_by_managed_provider(record: &SessionRecord) -> Option<bool> {
    let pane = crate::persisted_tmux_runtime_identity(record)
        .ok()??
        .pane_pid;
    let provider: libc::pid_t = std::env::var("CLAUDE_PID").ok()?.parse().ok()?;
    // SAFETY: getsid only reads the session id of a process.
    let session = unsafe { libc::getsid(provider) };
    (session > 0).then_some(session == pane)
}
