//! Claude Code 2.1.317 has no documented interactive interrupt/denial outcome.
//! Structured idle without completion evidence is uncertainty, never a timer
//! inference. Keep this presentation separate from reducer/control state so a
//! later Stop, failure or idle notification can still settle the same turn.

use super::{SessionRecord, ShadowDocument, TurnPhase, TurnState};
use crate::activity::{
    ActivityDiagnosticView, AttentionCertainty, Confidence, SourceKind, timestamp_is_later,
};

pub(super) fn project(record: &SessionRecord, cached: &ShadowDocument, state: &mut TurnState) {
    if record.agent != "claude"
        || cached.activity_revision != Some(state.revision)
        || !super::is_recent(
            &cached.observation.observed_at,
            super::SAMPLE_INTERVAL_SECONDS * 2,
        )
        || state.current_turn.is_none()
        || !matches!(
            state.phase,
            TurnPhase::Working | TurnPhase::NeedsInput | TurnPhase::Unknown
        )
    {
        return;
    }
    let sample = &cached.observation;
    let attention = state
        .current_turn
        .as_ref()
        .and_then(|turn| turn.attention.as_ref());
    // Busy describes the session. Keep the approval and the controller's
    // phase intact until call-specific evidence releases the send guard.
    if sample.rule_id == "claude_agents_busy"
        && sample.projection == "working"
        && state.phase == TurnPhase::NeedsInput
        && attention.is_some_and(|request| {
            request.kind == "approval"
                && request.pending_count == 1
                && request.certainty == AttentionCertainty::Exact
                && timestamp_is_later(&sample.observed_at, &request.requested_at)
        })
    {
        state.phase = TurnPhase::Working;
    } else if sample.rule_id == "claude_agents_idle" && sample.projection == "waiting" {
        state.phase = TurnPhase::Unknown;
        state.diagnostic = Some(ActivityDiagnosticView {
            reason: "claude_turn_outcome_unknown".into(),
            extra: serde_json::Map::new(),
        });
    } else {
        return;
    }
    // Preserve the semantic clock across repeated samples.
    state.source.kind = SourceKind::ConsoleObservation;
    state.source.confidence = Confidence::Observed;
}
