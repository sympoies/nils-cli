use super::*;

/// An observed exit ends Claude startup or Codex work without inventing a turn outcome.
/// Apply to control views too: a stopped runtime cannot be an active turn.
pub(super) fn project(context: &CliContext, record: &SessionRecord, state: &mut TurnState) {
    let reason = match (record.agent.as_str(), &state.phase) {
        ("codex", TurnPhase::Working | TurnPhase::Unknown) => "codex_runtime_stopped",
        ("claude", TurnPhase::Starting) => "claude_runtime_stopped",
        _ => return,
    };
    // Most live sessions have no exit marker; avoid scanning their lifecycle journal.
    if !context
        .state_dir
        .join("lifecycle")
        .join(&record.id)
        .join("exit-observed.json")
        .is_file()
    {
        return;
    }
    let Some(at) = crate::lifecycle::stopped_observed_at(context, record) else {
        return;
    };
    state.phase = TurnPhase::Unknown;
    state.phase_changed_at = at;
    state.source = runtime_source();
    state.diagnostic = Some(ActivityDiagnosticView {
        reason: reason.into(),
        extra: Map::new(),
    });
    state.shadow_observation = None;
}
