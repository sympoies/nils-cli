//! Provider activity that proves a session works again.
//!
//! The reducer opens an ended turn again for a hook that arrives late, and that
//! turn then starts "now". Its events say nothing about the time after the
//! failure, so only a turn that began with its own prompt counts here.
use super::*;
use crate::activity::LastTurn;
use agent_hook::stop_completion::CompletionCandidateReason::Interrupted;
use agent_hook::tool_call::ToolCallPhase;

/// A turn that began after the incident and got a model answer settles it. A
/// tool call or a `Stop` is such an answer; a submitted prompt or an interrupt
/// is not, and neither is a call of a background subagent, which carries the
/// session's current prompt ID. A `Stop` beside background work never completes
/// its turn, so waiting for the completed turn would keep a working session
/// quarantined.
pub(super) fn observe(
    context: &CliContext,
    record: &SessionRecord,
    event: &TurnEvent,
    state: &crate::activity::TurnState,
) -> Result<(), CliError> {
    let answered = event.source_kind == SourceKind::ProviderHook
        && event.provider == "claude"
        && (event
            .tool_call
            .as_ref()
            .is_some_and(|call| call.phase == ToolCallPhase::Started && !call.subagent)
            || event.kind == TurnEventKind::StopObserved
                && event
                    .completion_candidate_reason
                    .is_some_and(|reason| reason != Interrupted));
    let Some(turn) = state.current_turn.as_ref().filter(|turn| {
        answered
            && turn.began_with_prompt()
            && event.provider_turn_id.is_some()
            && event.provider_turn_id == turn.provider_turn_id
    }) else {
        return Ok(());
    };
    if !read(context, record)?.incidents.last().is_some_and(|i| {
        same_runtime(i, record) && i.status == "auth_failed" && began_after(i, &turn.started_at)
    }) {
        return Ok(());
    }
    recover_for_turn(
        context,
        record,
        "healthy",
        &jiff::Timestamp::now().to_string(),
        Some(&turn.started_at),
    )
}

/// A completed turn settles the incident, unless it is a Claude turn that only
/// a late hook opened again after the incident.
pub(super) fn completed(
    context: &CliContext,
    record: &SessionRecord,
    last: &LastTurn,
) -> Result<(), CliError> {
    let reopened = record.agent == "claude"
        && !last.began_with_prompt()
        && last.started_at.as_deref().is_some_and(|at| {
            read(context, record).map_or(true, |store| {
                store
                    .incidents
                    .last()
                    .is_some_and(|i| same_runtime(i, record) && began_after(i, at))
            })
        });
    if reopened {
        return Ok(());
    }
    recover_for_turn(
        context,
        record,
        "healthy",
        &last.completed_at,
        last.started_at.as_deref(),
    )
}
