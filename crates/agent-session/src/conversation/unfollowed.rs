//! A provider switch to another conversation that this session did not follow.
//!
//! The binding still names the previous conversation, so a relaunch would open
//! the wrong one. The switch is shown in the session view, and an operation
//! that relaunches the provider refuses while it lasts.
use super::*;
use crate::session_model::provider_session_matches;

/// The record entry with the conversation that the previous runtime showed and
/// the relaunch did not open. It ends when the session follows a switch, and
/// the next relaunch replaces or removes it.
const NOT_OPENED_KEY: &str = "conversation_not_opened";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct UnfollowedSwitch {
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed_provider_session_id: Option<String>,
    /// The other live managed session that owns the observed conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_session_id: Option<String>,
}

/// The conversation that a relaunch did not open, because the session was
/// bound to another one.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct NotOpened {
    #[serde(flatten)]
    conversation: UnfollowedSwitch,
    /// Opens the conversation. A `/resume` is typed in this session, and the
    /// session follows it. Absent while the identity is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    open_command: Option<String>,
}

/// The conversation facts of a session view.
#[derive(Debug, Serialize)]
pub(crate) struct ConversationView {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_continuity: Option<crate::provider_continuity::ProviderContinuity>,
    /// The provider shows another conversation than the bound one.
    #[serde(skip_serializing_if = "Option::is_none")]
    conversation_switch: Option<UnfollowedSwitch>,
    /// This runtime opened the bound conversation although the previous one
    /// had shown another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) conversation_not_opened: Option<NotOpened>,
}

pub(crate) fn view(
    context: &CliContext,
    record: &SessionRecord,
    status: &str,
    (tmux, inventory): (&Path, Option<&crate::TmuxSessionSnapshots>),
) -> ConversationView {
    ConversationView {
        provider_continuity: crate::provider_continuity::projection(record, status),
        conversation_switch: projection(
            context,
            record,
            tmux,
            status == "running"
                && inventory.is_none_or(|rows| rows.fork_candidate(&record.tmux_session)),
        ),
        conversation_not_opened: not_opened(context, record, tmux),
    }
}

impl UnfollowedSwitch {
    fn next_action(&self) -> &'static str {
        match self.reason {
            "conversation-live-elsewhere" | "conversation-owner-unknown" => {
                "resume the previous conversation in the provider, or stop the session that owns the current one and run `rebind`"
            }
            "conversation-identity-hidden" => {
                "resume the previous conversation in the provider, or leave the side chat and send a prompt in the main one; if neither applies, update agent-hook and resume the current one again"
            }
            _ => {
                "resume the previous conversation in the provider, or run `rebind` while the session is idle to follow the current one"
            }
        }
    }
}

/// Keep what `previous` showed in the record of its relaunch, which retires
/// the observation.
pub(crate) fn keep_not_opened(
    context: &CliContext,
    previous: &SessionRecord,
    next: &mut SessionRecord,
) {
    next.extra.remove(NOT_OPENED_KEY);
    if let Some(shown) = observed(context, previous) {
        next.extra
            .insert(NOT_OPENED_KEY.into(), json!(shown.session_id));
    }
}

/// The session follows another conversation, so the relaunch is history. This
/// also ends an entry with a hidden identity, which nothing can compare.
pub(crate) fn forget_not_opened(record: &mut SessionRecord) {
    record.extra.remove(NOT_OPENED_KEY);
}

/// The owner is read now, because it can start or stop after the relaunch.
pub(crate) fn not_opened(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Option<NotOpened> {
    let session_id = record.extra.get(NOT_OPENED_KEY)?.as_str()?;
    let conversation = describe(context, record, session_id, tmux);
    let open_command = match &conversation.owner_session_id {
        Some(owner) => Some(format!(
            "{} attach {owner}",
            crate::command_identity::executable()
        )),
        None => conversation
            .observed_provider_session_id
            .as_ref()
            .map(|id| format!("/resume {id}")),
    };
    Some(NotOpened {
        conversation,
        open_command,
    })
}

/// The warning for people about a conversation that was not opened.
pub(crate) fn not_opened_text(view: &crate::SessionView) -> Option<String> {
    let not_opened = view.conversation_view.conversation_not_opened.as_ref()?;
    let bound = &view.provider_resume.as_ref()?.session_id;
    let shown = not_opened
        .conversation
        .observed_provider_session_id
        .as_deref()
        .unwrap_or("identity unknown");
    let open = match &not_opened.open_command {
        Some(command) if command.starts_with('/') => {
            format!("; to open it, type `{command}` in this session")
        }
        Some(command) => format!("; to open it, run `{command}`"),
        None => String::new(),
    };
    Some(format!(
        "warning: opened the bound conversation {bound}; the conversation the provider showed before it stopped was not opened: {shown}{open}"
    ))
}

fn observed(context: &CliContext, record: &SessionRecord) -> Option<LiveConversation> {
    record.provider_resume.as_ref()?;
    live(context, record)
        .ok()
        .flatten()
        .filter(|observed| !provider_session_matches(record, &observed.session_id))
}

pub(crate) fn is_unfollowed(context: &CliContext, record: &SessionRecord) -> bool {
    observed(context, record).is_some()
}

pub(crate) fn projection(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    check_fork: bool,
) -> Option<UnfollowedSwitch> {
    if let Some(shown) = observed(context, record) {
        return Some(describe(context, record, &shown.session_id, tmux));
    }
    if !check_fork || record.agent != "claude" || record.mode != "interactive" {
        return None;
    }

    // Claude Code 2.1.354 keeps the main session ID while a /fork copy owns
    // the composer. Its label is not a provider ID and must stay out of the view.
    let target = crate::managed_tmux_pane_target(&record.tmux_session);
    let pane = crate::capture_visible_pane(tmux, &target)?;
    fork_composer(&pane).then_some(UnfollowedSwitch {
        reason: "conversation-identity-hidden",
        observed_provider_session_id: None,
        owner_session_id: None,
    })
}

pub(crate) fn fork_composer(pane: &str) -> bool {
    use nils_common::shell::{AnsiStripMode, strip_ansi};
    if !pane.contains('@') {
        return false;
    }
    let plain = strip_ansi(pane, AnsiStripMode::CsiAnyTerminator);
    let rows: Vec<_> = plain.lines().map(str::trim_end).collect();
    // A long title can consume all the dashes before the label.
    let Some(fork) = rows.iter().rposition(|row| {
        let title = row.trim_start().trim_start_matches('─').trim_start();
        title.starts_with('@') && title.ends_with(" ─")
    }) else {
        return false;
    };

    // A dialog can add rules and selection cursors below the input. Only a
    // separate, complete composer below the last fork proves it is history.
    // Never reuse the fork's closing rule as the top of a suggestion list.
    let rule = |row: &str| row.starts_with("──") && row.trim_matches('─').is_empty();
    let mut below = rows.iter().enumerate().skip(fork + 1);
    if !below.any(|(_, row)| rule(row)) {
        return true;
    }
    let mut top: Option<usize> = None;
    for (index, row) in below {
        if rule(row) {
            if let Some(start) = top
                && rows[start + 1].starts_with('❯')
                && crate::send_submit::claude_composer(&rows[start..=index]).is_some()
            {
                return false;
            }
            top = Some(index);
        } else if row.ends_with(" ─") && !row.starts_with("  ") && !row.starts_with('❯') {
            top = Some(index);
        }
    }
    true
}

fn describe(
    context: &CliContext,
    record: &SessionRecord,
    session_id: &str,
    tmux: &Path,
) -> UnfollowedSwitch {
    if !valid_id(session_id) {
        return UnfollowedSwitch {
            reason: "conversation-identity-hidden",
            observed_provider_session_id: None,
            owner_session_id: None,
        };
    }
    let (reason, owner_session_id) = match live_owner(context, record, session_id, tmux) {
        Ok(None) => ("conversation-rebind-required", None),
        Ok(Some(owner)) => ("conversation-live-elsewhere", Some(owner)),
        Err(_) => ("conversation-owner-unknown", None),
    };
    UnfollowedSwitch {
        reason,
        observed_provider_session_id: Some(session_id.into()),
        owner_session_id,
    }
}

/// Refuse an operation that would relaunch the previous conversation.
pub(crate) fn ensure_followed(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<(), CliError> {
    let Some(switch) = projection(context, record, tmux, true) else {
        return Ok(());
    };
    let next_action = if crate::session_status(context, tmux, record) == "stopped" {
        "run `agent-session resume` first; it opens the bound conversation"
    } else {
        switch.next_action()
    };
    Err(CliError::runtime(
        "conversation-switch-unfollowed",
        format!(
            "the provider shows another conversation than the one bound to this session; {next_action}"
        ),
        Some(json!({"id": record.id, "conversation_switch": switch})),
    ))
}

/// Another managed session that is not proven stopped and is bound to
/// `session_id`.
pub(super) fn live_owner(
    context: &CliContext,
    record: &SessionRecord,
    session_id: &str,
    tmux: &Path,
) -> Result<Option<String>, CliError> {
    let agent = provider(record)?;
    let others = crate::start_resume::other_records(context, agent, session_id, &record.id)?;
    Ok(others
        .into_iter()
        .find(|other| crate::launching::status(context, tmux, other) != "stopped")
        .map(|other| other.id))
}

/// Keep what the hook reported when its conversation cannot be bound. The id
/// may be the runtime-scoped digest that an older `agent-hook` sends.
pub(super) fn retain(
    context: &CliContext,
    record: &SessionRecord,
    session_id: &str,
) -> Result<(), CliError> {
    if !observable_id(session_id) {
        return Err(error(
            "conversation-identity-invalid",
            "provider conversation identity is invalid",
            record,
        ));
    }
    write_observation(context, record, session_id)
}

/// The provider is on the bound conversation again.
pub(crate) fn settle(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    match &record.provider_resume {
        Some(resume) if is_unfollowed(context, record) => {
            write_observation(context, record, &resume.session_id)
        }
        _ => Ok(()),
    }
}

/// Refuse an event of another conversation than the bound one. A prompt also
/// shows or settles a switch.
pub(crate) fn admit_event(
    context: &CliContext,
    record: &SessionRecord,
    event: &activity::TurnEvent,
    mismatch: bool,
) -> Result<(), CliError> {
    if event.kind == activity::TurnEventKind::TurnStarted {
        observe_prompt(
            context,
            record,
            event.provider_session_id.as_deref(),
            mismatch,
        );
    }
    if mismatch {
        return Err(CliError::data(
            "provider-session-id-mismatch",
            "activity event does not belong to the provider session bound to this runtime",
            Some(json!({ "id": record.id })),
        ));
    }
    Ok(())
}

/// A primary prompt proves which conversation the provider shows. Claude
/// reports a switch in its own hook. For Codex the prompt is the evidence, and
/// the receipt with the exact identity follows this event.
/// Best effort: the observation must not decide whether the event is admitted.
fn observe_prompt(
    context: &CliContext,
    record: &SessionRecord,
    session_id: Option<&str>,
    mismatch: bool,
) {
    let Some(session_id) = session_id else {
        return;
    };
    let _ = if !mismatch {
        settle(context, record)
    } else if record.agent == "codex" && !is_unfollowed(context, record) && hook_is_in_pane(record)
    {
        retain(context, record, session_id)
    } else {
        Ok(())
    };
}

/// Whether the Codex process in the managed pane runs this hook. A `codex`
/// started by a tool call inherits the managed identity but runs elsewhere.
pub(crate) fn hook_is_in_pane(record: &SessionRecord) -> bool {
    // SAFETY: getsid(0) only reads this process's own session id.
    let session = unsafe { libc::getsid(0) };
    crate::persisted_tmux_runtime_identity(record)
        .is_ok_and(|identity| identity.is_some_and(|pane| launched_from(session, pane.pane_pid)))
}

/// Whether the hook in terminal session `hook` was started from session
/// `pane`. Codex starts each hook as the leader of a new session, so the
/// parent of that leader tells which Codex process it is.
pub(crate) fn launched_from(hook: libc::pid_t, pane: libc::pid_t) -> bool {
    // SAFETY: getsid only reads the session id of a process.
    hook == pane || parent_pid(hook).is_some_and(|parent| unsafe { libc::getsid(parent) } == pane)
}

fn parent_pid(pid: libc::pid_t) -> Option<libc::pid_t> {
    #[cfg(target_os = "macos")]
    {
        let info = crate::delete_recovery::macos_orphans::process_info(pid).ok()??;
        info.pbi_ppid.try_into().ok()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The name can hold spaces and parentheses; the state and the parent
        // follow it.
        let (_, fields) = stat.rsplit_once(") ")?;
        fields.split_whitespace().nth(1)?.parse().ok()
    }
}
