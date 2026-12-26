use super::{
    ActivityFence, Confidence, SourceKind, TurnPhase, acquire_activity, active, check_composer,
    unknown,
};
use crate::activity::{
    self, bound_claude_state, pending, shadow::claude_agents, state_view::claude_quiet,
};
use crate::{
    CliContext, CliError, PANE_OBSERVATION_COMMAND_TIMEOUT, SessionRecord, exact_tmux_target,
    run_output_with_timeout,
};
use serde_json::json;
use std::{path::Path, process::Command, time::Instant};

/// Requires the caller to hold the record, activity, and ingress fences.
/// Both captures bracket the final native query so that newly rendered work
/// or a draft observed during admission cannot be missed.
pub(crate) fn check_clear_idle_and_composer(
    context: &CliContext,
    record: &SessionRecord,
    deadline: Option<Instant>,
    check_composer: impl Fn() -> Result<(), CliError>,
) -> Result<(), CliError> {
    let quiet_stop = activity::state_for_view(context, record)
        .is_some_and(|state| claude_quiet::is_resolved(&state));
    check_idle_and_composer(context, record, deadline, quiet_stop, check_composer)
}

fn check_idle_and_composer(
    context: &CliContext,
    record: &SessionRecord,
    deadline: Option<Instant>,
    quiet_stop: bool,
    check_composer: impl Fn() -> Result<(), CliError>,
) -> Result<(), CliError> {
    match pending::claude_unsettled(context, record).ok_or_else(|| unknown(record))? {
        None => {}
        Some(pending::ClaudeUnsettled::ProviderEvent) => {
            return Err(active(record, "provider-event-pending"));
        }
        Some(pending::ClaudeUnsettled::CompletionEvidence) if quiet_stop => {}
        Some(pending::ClaudeUnsettled::CompletionEvidence) => {
            return Err(active(record, "completion-evidence-pending"));
        }
    }
    if quiet_stop {
        require_no_open_tools(context, record)?;
    } else {
        require_waiting(context, record)?;
    }
    require_native_idle_and_composer(record, deadline, check_composer)
}

fn require_native_idle_and_composer(
    record: &SessionRecord,
    deadline: Option<Instant>,
    check_composer: impl Fn() -> Result<(), CliError>,
) -> Result<(), CliError> {
    require_native_idle(record, deadline)?;
    check_composer()?;
    require_native_idle(record, deadline)?;
    check_composer()
}

/// Held under the caller's session record lock through verified teardown.
pub(crate) struct Guard {
    _activity: ActivityFence,
}

impl Guard {
    pub(crate) fn check_before_teardown(
        &self,
        tmux: &Path,
        record: &SessionRecord,
    ) -> Result<(), CliError> {
        // Repeat the attached-client check as late as possible. The remaining
        // check-to-teardown interval is the same residual as idle retirement.
        require_detached(tmux, record)
    }
}

/// The caller already established the exact running managed Claude runtime.
/// Neither probing nor refusing this admission changes the pane.
pub(crate) fn acquire(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<Guard, CliError> {
    let activity = acquire_activity(context, record)?;
    let deadline = Instant::now() + crate::send::guarded_hold_budget(record, false);
    check_idle_and_composer(context, record, None, false, || {
        check_composer(context, record, tmux, deadline)
    })?;
    require_detached(tmux, record)?;
    Ok(Guard {
        _activity: activity,
    })
}

/// The auth recovery's guard. Nothing else samples while no client polls
/// serve, so a recovery that would defer forever on a missing post-Stop sample
/// takes its own bounded one (reused for one sampler interval), as a waiting
/// clear does. `acquire` itself stays sample-free: `delete --if-idle` still
/// names a Stop whose idle proof is missing.
pub(crate) fn acquire_sampled(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<Guard, CliError> {
    if matches!(
        pending::claude_unsettled(context, record),
        Some(Some(pending::ClaudeUnsettled::CompletionEvidence))
    ) {
        crate::activity::shadow::sample_claude_idle(context, record);
    }
    acquire(context, record, tmux)
}

/// The guard for a session whose only recorded work is a tool call that its
/// failed turn left open. The provider sends no result for such a call, so the
/// record stays open while the provider itself reports an idle session. The
/// caller still owes the attached-client check of [`Guard::check_before_teardown`].
pub(crate) fn acquire_beside_abandoned_tool(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<Guard, CliError> {
    let activity = acquire_activity(context, record)?;
    let state = require_turn_ended(context, record)?;
    if pending::claude_unsettled(context, record) != Some(None)
        || !state
            .last_turn
            .is_some_and(|turn| turn.provider_failure_kind() == Some("authentication"))
    {
        return Err(active(record, "provider-tool-pending"));
    }
    let deadline = Instant::now() + crate::send::guarded_hold_budget(record, false);
    require_native_idle_and_composer(record, None, || {
        check_composer(context, record, tmux, deadline)
    })?;
    Ok(Guard {
        _activity: activity,
    })
}

/// Whether only background work keeps this session busy: its turn ended, no
/// provider event or tool call is open, and the provider reports a background
/// shell task. `Some(true)` also proves an empty composer, bracketed by the
/// native query as in the idle guard. Neither outcome changes the pane.
pub(crate) fn beside_background_work(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Option<bool> {
    let _activity = acquire_activity(context, record).ok()?;
    if pending::claude_unsettled(context, record)?.is_some() {
        return None;
    }
    require_waiting(context, record).ok()?;
    let background = || {
        claude_agents::fresh_state_for(record, None)
            == Ok(claude_agents::AgentState::BackgroundWork)
    };
    if !background() {
        return None;
    }
    let deadline = Instant::now() + crate::send::guarded_hold_budget(record, false);
    let empty = || check_composer(context, record, tmux, deadline).is_ok();
    Some(empty() && background() && empty())
}

pub(crate) fn require_no_open_tools(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), CliError> {
    if pending::open_claude_tools(context, record).ok_or_else(|| unknown(record))? {
        return Err(active(record, "provider-tool-pending"));
    }
    Ok(())
}

fn require_waiting(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    require_no_open_tools(context, record)?;
    require_turn_ended(context, record).map(|_| ())
}

fn require_turn_ended(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<activity::TurnState, CliError> {
    let state = bound_claude_state(context, record).ok_or_else(|| unknown(record))?;
    match state.phase {
        TurnPhase::Waiting
            if state.current_turn.is_none()
                && state.source.kind == SourceKind::ProviderHook
                && state.source.provider.as_deref() == Some("claude")
                && matches!(
                    state.source.confidence,
                    Confidence::Authoritative | Confidence::Observed
                ) =>
        {
            Ok(state)
        }
        TurnPhase::Working | TurnPhase::NeedsInput | TurnPhase::Starting => {
            Err(active(record, "working"))
        }
        _ => Err(unknown(record)),
    }
}

pub(crate) fn require_native_idle(
    record: &SessionRecord,
    deadline: Option<Instant>,
) -> Result<(), CliError> {
    match claude_agents::fresh_state_for(record, deadline).map_err(|reason| {
        if reason == claude_agents::Unavailable::WaitDeadline {
            return CliError::runtime("conversation-idle-timeout", "session did not become verifiably idle before the wait expired",
                Some(json!({"id": record.id, "last_refusal_code": null, "state": null, "state_reason": "deadline-expired-during-admission"})));
        }
        // Name why the listing gave no state (unmatched, timeout, ...).
        let mut error = unknown(record);
        *error.details_mut() = Some(json!({"id": record.id, "state": "unknown", "probe": "claude-agents", "outcome": reason.code()}));
        error
    })? {
        claude_agents::AgentState::Idle => Ok(()),
        // A restart or delete would end background work as well.
        claude_agents::AgentState::Busy | claude_agents::AgentState::BackgroundWork => {
            Err(active(record, "working"))
        }
        claude_agents::AgentState::Waiting(claude_agents::WaitingFor::PermissionPrompt) => {
            Err(active(record, "permission-prompt"))
        }
        claude_agents::AgentState::Waiting(claude_agents::WaitingFor::Other) => {
            Err(active(record, "needs-input"))
        }
    }
}

/// A human can only type into the pane through an attached tmux client.
fn require_detached(tmux: &Path, record: &SessionRecord) -> Result<(), CliError> {
    let mut command = Command::new(tmux);
    command
        .args(["list-clients", "-F", "#{client_name}", "-t"])
        .arg(exact_tmux_target(&record.tmux_session));
    let output = run_output_with_timeout(command, PANE_OBSERVATION_COMMAND_TIMEOUT)
        .ok()
        .filter(|output| output.status.success())
        .ok_or_else(|| unknown(record))?;
    if output.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    Err(CliError::data(
        "session-client-attached",
        "a tmux client is attached to the session",
        Some(json!({"id": record.id})),
    ))
}
