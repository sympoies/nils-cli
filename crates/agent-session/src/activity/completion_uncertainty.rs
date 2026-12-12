use super::*;

/// Probe availability can replace the display diagnostic without resetting its quiet window.
pub(crate) fn claude_stalled(
    context: &CliContext,
    record: &SessionRecord,
    at: jiff::Timestamp,
) -> bool {
    record.agent == "claude"
        && controller_state_for_record(context, record).is_some_and(|mut state| {
            project(&mut state, &at.to_string());
            state
                .diagnostic
                .is_some_and(|diagnostic| diagnostic.reason == "completion_evidence_missing")
        })
}

pub(in crate::activity) const QUIET_SECONDS: i64 = 300;

pub(in crate::activity) struct QuietWindow {
    pub(super) since: jiff::Timestamp,
    pub(super) deadline: jiff::Timestamp,
    signal: &'static str,
}

impl QuietWindow {
    pub(super) fn apply(self, state: &mut TurnState, phase: TurnPhase, reason: &str) {
        let diagnostic = state.diagnostic.as_mut().expect("pending diagnostic");
        diagnostic.reason = reason.into();
        diagnostic.extra.extend([
            ("quiet_threshold_seconds".into(), json!(QUIET_SECONDS)),
            ("quiet_since".into(), json!(self.since.to_string())),
            ("quiet_signal".into(), json!(self.signal)),
        ]);
        state.phase = phase;
        state.phase_changed_at = self.deadline.to_string();
        state.source.confidence = Confidence::Inferred;
    }
}

/// Presentation only: a missing completion never grants control authority.
pub(super) fn project(state: &mut TurnState, at: &str) {
    if let Some(window) = at.parse().ok().and_then(|at| elapsed_window(state, at)) {
        window.apply(state, TurnPhase::Unknown, "completion_evidence_missing");
    }
}

pub(super) fn elapsed_window(state: &TurnState, at: jiff::Timestamp) -> Option<QuietWindow> {
    if state.phase != TurnPhase::Working
        || !state
            .diagnostic
            .as_ref()
            .is_some_and(|diagnostic| diagnostic.reason == "completion_evidence_pending")
    {
        return None;
    }
    let current = state
        .current_turn
        .as_ref()
        .filter(|turn| turn.attention.is_none())?;
    let mut since = current
        .last_progress_at
        .as_deref()
        .unwrap_or(&current.started_at);
    let mut signal = if current.last_progress_at.is_some() {
        "current_turn.last_progress_at"
    } else {
        "current_turn.started_at"
    };
    // A Stop after a long tool call starts a fresh bounded observation window.
    if let Some(stop) = state
        .semantic_event
        .as_ref()
        .filter(|event| event.kind == "stop_observed")
        && stop.observed_at.parse::<jiff::Timestamp>().ok() > since.parse::<jiff::Timestamp>().ok()
    {
        since = &stop.observed_at;
        signal = "semantic_event.observed_at";
    }
    let since = since.parse::<jiff::Timestamp>().ok()?;
    let deadline = since
        .checked_add(jiff::SignedDuration::from_secs(QUIET_SECONDS))
        .ok()?;
    (at >= deadline).then_some(QuietWindow {
        since,
        deadline,
        signal,
    })
}
