use super::*;

/// An observed exit ends Claude startup or Codex work without inventing a turn outcome.
/// The agy bridge ends with its runtime and reports every outcome itself, so an agy
/// turn that is still open failed.
/// Apply to control views too: a stopped runtime cannot be an active turn.
pub(super) fn project(context: &CliContext, record: &SessionRecord, state: &mut TurnState) {
    let reason = match (record.agent.as_str(), &state.phase) {
        ("codex", TurnPhase::Working | TurnPhase::Unknown) => "codex_runtime_stopped",
        ("claude", TurnPhase::Starting) => "claude_runtime_stopped",
        ("agy", TurnPhase::Working) => "agy_runtime_stopped",
        _ => return,
    };
    let Some(at) = observed_at(context, record) else {
        return;
    };
    if record.agent == "agy"
        && let Some(turn) = state.current_turn.take()
    {
        state.last_turn = Some(LastTurn {
            provider_turn_id: turn.provider_turn_id,
            started_at: Some(turn.started_at),
            completed_at: at.clone(),
            outcome: "failed".into(),
            extra: turn.extra,
        });
    }
    state.phase = TurnPhase::Unknown;
    state.phase_changed_at = at;
    state.source = runtime_source();
    state.diagnostic = Some(ActivityDiagnosticView {
        reason: reason.into(),
        extra: Map::new(),
    });
    state.shadow_observation = None;
}

pub(in crate::activity) fn observed_at(
    context: &CliContext,
    record: &SessionRecord,
) -> Option<String> {
    // Most live sessions have no exit marker. Avoid scanning their lifecycle journal.
    if !context
        .state_dir
        .join("lifecycle")
        .join(&record.id)
        .join("exit-observed.json")
        .is_file()
    {
        return None;
    }
    crate::lifecycle::stopped_observed_at(context, record)
}
