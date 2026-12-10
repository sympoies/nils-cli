//! Current provider idleness can admit input without inventing a turn outcome.
use super::*;
use crate::activity::{
    ActivityDocument, Confidence, SourceKind, TurnEventKind, controller_state_for_record,
};

/// Ephemeral proof for one bounded Admission, never a persisted turn outcome.
#[derive(Clone, Debug)]
pub(crate) struct StoppedIdle {
    runtime_id: String,
    generation: u64,
    revision: u64,
    turn_id: Option<String>,
    stopped_at: String,
    observed_at: Timestamp,
}

/// Take the bounded live sample a waiting caller needs when no client polls
/// serve. A stored sample newer than one sampler interval is reused, so a wait
/// loop cannot re-query the provider on every iteration.
pub(crate) fn sample_claude_idle(context: &CliContext, record: &SessionRecord) -> bool {
    if record.agent != "claude" {
        return false;
    }
    if let Some(state) = controller_state_for_record(context, record) {
        super::take_sample(context, record, Path::new(""), &state);
        return super::read_current(
            &session_dir(context, &record.id).join(super::SHADOW_FILE),
            record,
        )
        .is_some_and(|sample| {
            sample.activity_revision == Some(state.revision)
                && super::is_recent(
                    &sample.observation.observed_at,
                    super::SAMPLE_INTERVAL_SECONDS,
                )
                && sample
                    .observation
                    .extra
                    .get(claude_agents::UNAVAILABLE_KEY)
                    .and_then(serde_json::Value::as_str)
                    == Some("timeout")
        });
    }
    false
}

pub(crate) fn stopped_claude_idle(
    context: &CliContext,
    record: &SessionRecord,
    admitted: Option<&StoppedIdle>,
    at: Timestamp,
) -> Option<StoppedIdle> {
    let runtime = record.runtime.as_ref()?;
    let state = controller_state_for_record(context, record)?;
    let dir = session_dir(context, &record.id);
    let document = super::super::read_document(&dir.join(super::super::ACTIVITY_FILE)).ok()?;
    if !super::super::activity_matches_runtime(&document, record) || !exact_stop(&state, &document)
    {
        return None;
    }
    let stopped_at = document.last_provider_event_at.as_deref()?;
    // The shared observation reader owns the Claude-only, runtime/version and
    // post-Stop sample fences.
    let mut at = at;
    let cached = completion_observed_at(context, record, state.revision, stopped_at)
        .filter(|observed_at| admitted.is_some() || fresh(observed_at, at));
    let observed_at = match cached {
        Some(observed_at) => observed_at,
        // A lost `idle_prompt` can leave a missing or expired idle sample
        // while no client polls serve. Bound rechecks only read stored proof.
        None if admitted.is_none() && record.agent == "claude" => {
            // The sample is bounded by the provider listing's 1.5 s fetch
            // limit; a timeout or any failure stores an unavailable sample and
            // the admission refuses as before.
            super::take_sample(context, record, Path::new(""), &state);
            // The new sample may have settled a completion candidate, or the
            // revision may have changed. Let the caller read the current state.
            if controller_state_for_record(context, record)
                .is_none_or(|current| current.revision != state.revision)
            {
                return None;
            }
            at = Timestamp::now();
            completion_observed_at(context, record, state.revision, stopped_at)?
        }
        None => return None,
    };
    let proof = StoppedIdle {
        runtime_id: runtime.launch_id.clone(),
        generation: runtime.generation,
        revision: state.revision,
        turn_id: state.current_turn.as_ref()?.provider_turn_id.clone(),
        stopped_at: stopped_at.to_owned(),
        observed_at: observed_at.parse().ok()?,
    };
    // Age alone cannot revoke this attempt after claim. Re-read the exact Stop
    // and current structured idle every time: newer work, busy/attention or a
    // changed binding still revokes. Never accept a backwards/future sample.
    let bound = admitted.is_some_and(|old| {
        proof.runtime_id == old.runtime_id
            && proof.generation == old.generation
            && proof.revision == old.revision
            && proof.turn_id == old.turn_id
            && proof.stopped_at == old.stopped_at
            && proof.observed_at >= old.observed_at
    });
    (proof.observed_at <= at
        && if admitted.is_some() {
            bound
        } else {
            fresh(&observed_at, at)
        })
    .then_some(proof)
}

fn exact_stop(state: &TurnState, document: &ActivityDocument) -> bool {
    let Some(turn) = state.current_turn.as_ref() else {
        return false;
    };
    state.phase == TurnPhase::Working
        && turn.attention.is_none()
        && state.source.kind == SourceKind::ProviderHook
        && state.source.confidence == Confidence::Observed
        && state
            .diagnostic
            .as_ref()
            .is_some_and(|d| d.reason == "completion_evidence_pending")
        && document.state.revision == state.revision
        && document.last_provider_event_kind == Some(TurnEventKind::StopObserved)
        && document.last_provider_event_provider.as_deref() == Some("claude")
        && document.last_provider_event_turn_id == turn.provider_turn_id
        && document.last_event_at == document.last_provider_event_at
        && document.pending_attention.is_empty()
        && document.overflow_attention.is_none()
        // An interrupted or manually denied tool emits no result hook. A
        // qualifying Stop of this turn still takes the live sample, which
        // records the turn-end closure (#4369); background-task Stops do not.
        && (document.open_tool_calls.is_empty()
            || document.pending_completion.as_ref().is_some_and(|pending| {
                pending.event.completion_candidate
                    && pending.event.provider_turn_id.is_some()
                    && pending.event.provider_turn_id == turn.provider_turn_id
            }))
}

fn fresh(observed_at: &str, at: Timestamp) -> bool {
    let Ok(observed) = observed_at.parse::<Timestamp>() else {
        return false;
    };
    // Claude Code samples every fifteen seconds; admission permits two samples.
    observed <= at
        && at.as_nanosecond() - observed.as_nanosecond()
            < i128::from(SAMPLE_INTERVAL_SECONDS * 2) * 1_000_000_000
}

#[cfg(test)]
mod tests;
