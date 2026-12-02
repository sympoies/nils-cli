use super::*;
use agent_hook::stop_completion::CompletionCandidateReason;

/// The activity clock; tests freeze it to exercise time-dependent views.
pub(super) fn now() -> String {
    #[cfg(test)]
    if let Some(frozen) = super::tests::test_clock::frozen_now() {
        return frozen.to_string();
    }
    Zoned::now().timestamp().to_string()
}

/// A qualifying Stop needs current structured idle, never elapsed time.
/// Reads do not write activity. The next accepted event materializes the same
/// projection before reduction; intervening accepted work invalidates its revision.
pub(super) fn settle_claude_completion(
    context: &CliContext,
    record: &SessionRecord,
    document: &mut ActivityDocument,
) {
    let Some((mut completion, observed_at)) = observed_completion(context, record, document) else {
        return;
    };
    completion.kind = TurnEventKind::TurnCompleted;
    completion.completion_candidate = false;
    completion.completion_candidate_reason = None;
    reduce(document, &completion, &observed_at);
    document.state.diagnostic = None;
}

fn observed_completion(
    context: &CliContext,
    record: &SessionRecord,
    document: &ActivityDocument,
) -> Option<(TurnEvent, String)> {
    let revision = document.state.revision;
    if let Some(pending) = document.pending_completion.as_ref() {
        let observed_at =
            shadow::completion_observed_at(context, record, revision, &pending.received_at)?;
        return Some((pending.event.clone(), observed_at));
    }
    // A detached task makes Stop ineligible for the ordinary candidate path.
    // The same native idle proof can still settle an exact, quiescent Stop.
    // Use the accepted journal event so an already-stalled turn can recover.
    let diagnostic = document.state.diagnostic.as_ref()?;
    if completion_diagnostic::candidate_reason(&diagnostic.extra)
        != Some(CompletionCandidateReason::BackgroundTasksPresent)
        || document.pending_journal.is_some()
        || !shadow::exact_stop(&document.state, document)
    {
        return None;
    }
    let turn_id = document.last_provider_event_turn_id.as_ref()?;
    let provider_session_id = provider_session_for_runtime(record, &document.runtime_id).ok()??;
    if document.provider_session_id.as_ref() != Some(&provider_session_id) {
        return None;
    }
    let stopped_at = document.last_provider_event_at.as_deref()?;
    let observed_at = shadow::completion_observed_at(context, record, revision, stopped_at)?;
    if observed_at.parse::<jiff::Timestamp>().ok()? > jiff::Timestamp::now() {
        return None;
    }
    let journal_path = session_dir(context, &record.id).join(ACTIVITY_JOURNAL_FILE);
    let stop = completion_receipts::retained_entries(&journal_path)?
        .into_iter()
        .rev()
        .find(|entry| entry.applied == Some(true))?;
    let event = stop.event;
    (stop.received_at == stopped_at
        && event.kind == TurnEventKind::StopObserved
        && event.provider == AgentKind::Claude.as_str()
        && event.source_kind == SourceKind::ProviderHook
        && event.confidence == Confidence::Observed
        && event.runtime_id == document.runtime_id
        && event.provider_session_id.as_ref() == Some(&provider_session_id)
        && event.provider_turn_id.as_ref() == Some(turn_id)
        && event.completion_candidate_reason
            == Some(CompletionCandidateReason::BackgroundTasksPresent))
    .then_some((event, observed_at))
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

pub(super) fn observe_stop(document: &mut ActivityDocument, event: &TurnEvent, at: &str) {
    // Stop ends same-turn permission UI even if another hook continues.
    if claude_event_matches_open_turn(document, event) {
        document
            .pending_attention
            .retain(|pending| pending.kind != "approval");
        refresh_attention(document);
        if document.pending_attention.is_empty() && document.overflow_attention.is_none() {
            document.state.phase = TurnPhase::Working;
        }
    }
    // Matching Stop hooks run concurrently. Only an inactive Stop with
    // no background tasks is a candidate; later accepted events cancel it.
    if event.completion_candidate
        && document.state.current_turn.as_ref().is_some_and(|turn| {
            event.provider_turn_id.is_none()
                || turn.provider_turn_id.is_none()
                || event.provider_turn_id == turn.provider_turn_id
        })
    {
        document.pending_completion = Some(JournalEntry {
            received_at: at.to_string(),
            event: event.clone(),
            applied: Some(true),
        });
    }
}
