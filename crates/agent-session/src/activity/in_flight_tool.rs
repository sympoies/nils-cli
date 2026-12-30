use super::*;
use agent_hook::tool_call::{ToolCallEvidence, ToolCallPhase};

/// Only the managed proxy can supply Codex execution evidence. Bind replay
/// identity to the turn as well as the item, independently for each phase.
pub(crate) fn ingest_command(
    context: &CliContext,
    record: &SessionRecord,
    thread: &str,
    turn: &str,
    item: &str,
    phase: ToolCallPhase,
) -> Result<ActivityResult, CliError> {
    let runtime = &record
        .runtime
        .as_ref()
        .ok_or_else(|| CliError::data("runtime-id-mismatch", "Codex runtime is missing", None))?
        .launch_id;
    let project =
        |field, value| projected_provider_identifier(runtime, AgentKind::Codex, field, value);
    let turn_id = project("turn", turn)?;
    let call_id = project("tool-call", item)?;
    let event = TurnEvent {
        schema_version: CODEX_PROTOCOL_TURN_EVENT_VERSION.into(),
        event_id: format!("codex-command:{turn_id}:{call_id}:{phase:?}"),
        runtime_id: runtime.clone(),
        provider: "codex".into(),
        provider_session_id: Some(project("session", thread)?),
        provider_turn_id: Some(turn_id),
        kind: TurnEventKind::Progress,
        tool_call: Some(ToolCallEvidence {
            phase,
            call_id: Some(call_id),
            input_digest: None,
            tool_name: None,
            subagent: false,
        }),
        confidence: Confidence::Observed,
        source_kind: SourceKind::ProviderHook,
        attention_id: None,
        attention_kind: None,
        attention_correlation_ambiguous: false,
        attention_correlation_exact: false,
        agy_turn: None,
        completion_candidate: false,
        completion_candidate_reason: None,
        failure_reason: None,
        provider_time: None,
    };
    ingest_event_retry_with_admission(context, &record.id, event, EventAdmission::CodexProtocol)
}

/// Derive this only for public reads. Never persist a display value in the
/// turn's flattened fields, which also flow into last_turn at completion.
pub(super) fn project(
    context: &CliContext,
    record: &SessionRecord,
    document: &mut ActivityDocument,
) {
    let Some(turn) = document.state.current_turn.as_mut() else {
        return;
    };
    turn.extra.remove("in_flight_tool");
    if document.pending_journal.is_some()
        || document.runtime_unhealthy_reason.is_some()
        || document.provider_session_id.is_none()
        || document
            .state
            .last_turn
            .as_ref()
            .is_some_and(|last| last.provider_turn_id == turn.provider_turn_id)
        || claude_attention::tool_call_tracking_incomplete(turn)
    {
        return;
    }
    let Some(started_at) = document.open_tool_calls.oldest_start(turn) else {
        return;
    };
    if super::state_view::runtime_stopped::observed_at(context, record).is_none() {
        turn.extra.insert(
            "in_flight_tool".into(),
            json!({"started_at":started_at.to_string()}),
        );
    }
}
