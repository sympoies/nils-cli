//! Read-only idle inference for a quiet, exactly bound Claude Stop.
use super::completion_uncertainty::{QuietWindow, elapsed_window};
use super::*;
use agent_hook::stop_completion::CompletionCandidateReason;
use jiff::Timestamp;

pub(crate) const RESOLVED: &str = "resolved_after_quiet_threshold";

pub(crate) fn is_resolved(state: &TurnState) -> bool {
    state.phase == TurnPhase::Waiting
        && state
            .diagnostic
            .as_ref()
            .is_some_and(|diagnostic| diagnostic.reason == RESOLVED)
}

pub(in crate::activity) fn resolution(
    context: &CliContext,
    record: &SessionRecord,
    document: &ActivityDocument,
    state: &TurnState,
    at: Timestamp,
) -> Option<QuietWindow> {
    if record.agent != "claude" {
        return None;
    }
    let window = elapsed_window(state, at)?;
    let diagnostic = state.diagnostic.as_ref()?;
    if !matches!(
        super::super::completion_diagnostic::candidate_reason(&diagnostic.extra)?,
        CompletionCandidateReason::Candidate
            | CompletionCandidateReason::StopHookActiveNoBackgroundTasks
    ) || !super::super::claude_completion::exact_stop(state, document)
        || state.source.provider.as_deref() != Some("claude")
        || document.pending_journal.is_some()
        || document.runtime_unhealthy_reason.is_some()
        || !document.open_tool_calls.is_empty()
    {
        return None;
    }
    let runtime = record.runtime.as_ref()?;
    let conversation = provider_session_for_runtime(record, &runtime.launch_id).ok()??;
    let turn = state.current_turn.as_ref()?;
    let turn_id = turn.provider_turn_id.as_ref()?;
    let stopped = document.last_provider_event_at.as_deref()?.parse().ok()?;
    if document.provider_session_id.as_ref() != Some(&conversation)
        || document.last_provider_event_turn_id.as_ref() != Some(turn_id)
        || super::super::claude_attention::tool_call_tracking_incomplete(turn)
        || super::super::shadow::claude_stop_conflicts(context, record, state.revision, stopped, at)
    {
        return None;
    }
    Some(window)
}

#[cfg(test)]
#[path = "claude_quiet_fixture.rs"]
pub(crate) mod fixture;
