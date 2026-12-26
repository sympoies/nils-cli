//! Provider activity that proves a session works again before its turn ends.
use super::*;
use agent_hook::tool_call::ToolCallPhase;

/// A turn that began after the incident and got a model answer settles it. A
/// tool call or a `Stop` is such an answer; a submitted prompt or an interrupt
/// is not. A `Stop` beside background work never completes its turn, so waiting
/// for the completed turn would keep a working session quarantined.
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
            .is_some_and(|call| call.phase == ToolCallPhase::Started)
            || event.kind == TurnEventKind::StopObserved
                && event.completion_candidate_reason.is_some());
    let Some(turn) = state.current_turn.as_ref().filter(|turn| {
        answered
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
