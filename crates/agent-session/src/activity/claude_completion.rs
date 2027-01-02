use super::*;
use agent_hook::stop_completion::CompletionCandidateReason;

/// The activity clock; tests freeze it to exercise time-dependent views.
pub(super) fn now() -> String {
    #[cfg(test)]
    if let Some(frozen) = super::tests::test_clock::frozen_now() {
        return frozen.to_string();
    }
    ZonedDateTime::now().timestamp().to_string()
}

// Stored only when a matching idle_prompt consumes a qualifying Stop. The
// reducer advances the revision once for that completion and for every later
// accepted event, so even work under the same prompt invalidates this proof.
const STOP_BEFORE_IDLE: &str = "claude_stop_before_idle_revision";

pub(super) fn remember_stop_before_idle(
    document: &mut ActivityDocument,
    event: &TurnEvent,
    at: &str,
) {
    document.extra.remove(STOP_BEFORE_IDLE);
    if event.kind == TurnEventKind::TurnCompleted
        && !document.open_tool_calls.is_empty()
        && claude_event_matches_open_turn(document, event)
        && event.confidence == Confidence::Observed
        && event.provider_session_id.is_some()
        && event.provider_session_id == document.provider_session_id
        && exact_stop(&document.state, document)
        && let Some(stop) = document.pending_completion.as_ref()
        && stop.event.completion_candidate_reason == Some(CompletionCandidateReason::Candidate)
        && stop.event.provider_session_id == event.provider_session_id
        && stop
            .received_at
            .parse::<jiff::Timestamp>()
            .ok()
            .zip(at.parse::<jiff::Timestamp>().ok())
            .is_some_and(|(stop, idle)| stop <= idle)
        && let Some(revision) = document.state.revision.checked_add(1)
    {
        document
            .extra
            .insert(STOP_BEFORE_IDLE.into(), json!(revision));
    }
}

pub(super) fn idle_after_stop(document: &ActivityDocument) -> Option<&str> {
    let last = document.state.last_turn.as_ref()?;
    (document.extra.get(STOP_BEFORE_IDLE)?.as_u64()? == document.state.revision
        && !document.open_tool_calls.is_empty()
        && document.state.phase == TurnPhase::Waiting
        && document.state.current_turn.is_none()
        && !last.has_background_tasks()
        && document.pending_journal.is_none()
        && document.pending_attention.is_empty()
        && document.overflow_attention.is_none())
    .then_some(last.completed_at.as_str())
}

/// A qualifying Stop needs current structured idle, never elapsed time.
/// Reads do not write activity. The next accepted event materializes the same
/// projection before reduction; intervening accepted work invalidates its revision.
pub(super) fn settle_claude_completion(
    context: &CliContext,
    record: &SessionRecord,
    document: &mut ActivityDocument,
) {
    let Some(pending) = document.pending_completion.as_ref() else {
        // idle_prompt already completed this turn. Retire only its outstanding
        // calls, without synthesizing a second completion or revision.
        let revision = document.state.revision;
        if let Some(at) = idle_after_stop(document)
            && let Some(observed) =
                super::shadow::completion_observed_at(context, record, revision, at)
            && timestamp_is_later(&observed, at)
            && super::shadow::turn_end_closure_recorded(context, record, revision)
            && document.open_tool_calls.close_at_turn_end()
            && let Some(last) = document.state.last_turn.as_mut()
        {
            last.extra
                .insert("tool_calls_closed".into(), json!("closed-at-turn-end"));
            document.extra.remove(STOP_BEFORE_IDLE);
        }
        return;
    };
    let Some(observed_at) = super::shadow::completion_observed_at(
        context,
        record,
        document.state.revision,
        &pending.received_at,
    ) else {
        return;
    };
    if !document.open_tool_calls.is_empty()
        && !super::shadow::turn_end_closure_recorded(context, record, document.state.revision)
    {
        return;
    }
    let mut completion = pending.event.clone();
    completion.kind = TurnEventKind::TurnCompleted;
    completion.completion_candidate = false;
    completion.completion_candidate_reason = None;
    if document.open_tool_calls.close_at_turn_end()
        && let Some(current) = document.state.current_turn.as_mut()
    {
        current
            .extra
            .insert("tool_calls_closed".into(), json!("closed-at-turn-end"));
    }
    if reduce(document, &completion, &observed_at) {
        super::completion_admission::forget_later_turn(document);
    }
    document.state.diagnostic = None;
}

fn claude_event_matches_open_turn(document: &ActivityDocument, event: &TurnEvent) -> bool {
    event.provider == "claude"
        && event.source_kind == SourceKind::ProviderHook
        && event.provider_turn_id.as_ref().is_some_and(|turn| {
            document
                .state
                .current_turn
                .as_ref()
                .and_then(|current| current.provider_turn_id.as_ref())
                == Some(turn)
        })
}

const BACKGROUND_TASKS: &str = "background_tasks_present";

impl LastTurn {
    /// The turn's final Stop reported background tasks. `idle_prompt` still
    /// completes such a turn while the tasks run.
    pub(crate) fn has_background_tasks(&self) -> bool {
        self.extra.contains_key(BACKGROUND_TASKS)
    }

    /// Background tasks end with the provider process that owns them.
    pub(super) fn clear_background_tasks(&mut self) {
        self.extra.remove(BACKGROUND_TASKS);
    }
}

/// Keep the newest Stop's task evidence on the open turn. Claude can handle a
/// finished task under the prompt `idle_prompt` already closed, so without an
/// open turn the Stop updates the last one.
fn record_background_tasks(document: &mut ActivityDocument, event: &TurnEvent) {
    use agent_hook::stop_completion::CompletionCandidateReason::BackgroundTasksPresent;
    let Some(reason) = event.completion_candidate_reason else {
        return;
    };
    let state = &mut document.state;
    let extra = match (state.current_turn.as_mut(), state.last_turn.as_mut()) {
        (Some(current), _) => &mut current.extra,
        (None, Some(last)) => &mut last.extra,
        (None, None) => return,
    };
    if reason == BackgroundTasksPresent {
        extra.insert(BACKGROUND_TASKS.into(), json!(true));
    } else {
        extra.remove(BACKGROUND_TASKS);
    }
}

/// Task evidence for a turn that a later event opens again after `idle_prompt`
/// closed it. No Stop reported the tasks as finished in between.
pub(super) fn reopened_extra(document: &ActivityDocument, event: &TurnEvent) -> Map<String, Value> {
    let running = document.state.last_turn.as_ref().is_some_and(|last| {
        last.has_background_tasks() && last.provider_turn_id == event.provider_turn_id
    });
    running
        .then(|| (BACKGROUND_TASKS.into(), json!(true)))
        .into_iter()
        .collect()
}

pub(super) fn observe_stop(document: &mut ActivityDocument, event: &TurnEvent, at: &str) {
    let interrupted =
        event.completion_candidate_reason == Some(CompletionCandidateReason::Interrupted);
    // Interrupt has no task list and cannot supersede a different prompt.
    let same_turn = claude_event_matches_open_turn(document, event);
    if !interrupted {
        record_background_tasks(document, event);
    } else if !same_turn {
        return;
    }
    if same_turn {
        document
            .pending_attention
            .retain(|pending| pending.kind != "approval");
        refresh_attention(document);
        if document.pending_attention.is_empty() && document.overflow_attention.is_none() {
            document.state.phase = TurnPhase::Working;
        }
    }
    // A stop observation may race with more work. The next accepted
    // event cancels the candidate unless idle has already confirmed it.
    if event.completion_candidate
        && document.state.current_turn.as_ref().is_some_and(|turn| {
            if interrupted {
                return !turn.extra.contains_key(BACKGROUND_TASKS) && turn.attention.is_none();
            }
            event.provider_turn_id.is_none()
                || turn.provider_turn_id.is_none()
                || event.provider_turn_id == turn.provider_turn_id
                || event.provider_turn_id.as_deref().is_some_and(|stopped| {
                    super::completion_admission::is_tracked_later_turn(document, stopped)
                })
        })
    {
        document.pending_completion = Some(JournalEntry {
            received_at: at.to_string(),
            event: event.clone(),
            applied: Some(true),
        });
    }
}

pub(super) fn exact_stop(state: &TurnState, document: &ActivityDocument) -> bool {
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
