use super::*;
use agent_hook::stop_completion::CompletionCandidateReason::Interrupted;

/// Receipt and application are separate: rejected completions cannot cancel a
/// pending Stop candidate or replace the current turn's accepted presentation.
pub(super) fn applies(document: &ActivityDocument, event: &TurnEvent) -> bool {
    let requires_exact_open_turn = event.provider == AgentKind::Codex.as_str()
        && event.kind == TurnEventKind::TurnCompleted
        && event.confidence == Confidence::Authoritative
        && event.source_kind == SourceKind::ProviderHook
        && event.provider_turn_id.is_some();
    if requires_exact_open_turn {
        return document
            .state
            .current_turn
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.as_ref())
            == event.provider_turn_id.as_ref();
    }
    if let Some(current) = document.state.current_turn.as_ref() {
        return event.provider_turn_id.is_none()
            || current.provider_turn_id.is_none()
            || event.provider_turn_id == current.provider_turn_id
            || reconciles_claude_idle(document, event, current)
            || completes_later_turn(document, event);
    }
    if let (Some(event_turn_id), Some(last_turn_id)) = (
        event.provider_turn_id.as_ref(),
        document
            .state
            .last_turn
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.as_ref()),
    ) {
        return event_turn_id == last_turn_id;
    }
    true
}

/// Claude idle_prompt is the observed hook completion. A local /compact can
/// change its prompt ID without announcing a new turn. The exact current Stop
/// plus an idle signal in the bound conversation closes the stopped turn; a
/// known older completion or any later accepted work/attention cannot do so.
pub(super) fn reconciles_claude_idle(
    document: &ActivityDocument,
    event: &TurnEvent,
    current: &CurrentTurn,
) -> bool {
    let (Some(current_id), Some(completion_id), Some(conversation_id)) = (
        current.provider_turn_id.as_ref(),
        event.provider_turn_id.as_ref(),
        document.provider_session_id.as_ref(),
    ) else {
        return false;
    };
    completion_id != current_id
        && event.kind == TurnEventKind::TurnCompleted
        && event.provider == AgentKind::Claude.as_str()
        && event.runtime_id == document.runtime_id
        && event.source_kind == SourceKind::ProviderHook
        && event.confidence == Confidence::Observed
        && event.provider_session_id.as_ref() == Some(conversation_id)
        && document.pending_completion.as_ref().is_some_and(|pending| {
            pending.event.kind == TurnEventKind::StopObserved
                && pending.event.completion_candidate
                && pending.event.completion_candidate_reason != Some(Interrupted)
                && pending.event.runtime_id == document.runtime_id
                && pending.event.provider == AgentKind::Claude.as_str()
                && pending.event.provider_session_id.as_ref() == Some(conversation_id)
                && pending.event.provider_turn_id.as_ref() == Some(current_id)
                && pending.event.source_kind == SourceKind::ProviderHook
                && pending.event.confidence == Confidence::Observed
        })
        && document.state.phase == TurnPhase::Working
        && document.state.source.kind == SourceKind::ProviderHook
        && document.state.source.provider.as_deref() == Some(AgentKind::Claude.as_str())
        && document.state.source.confidence == Confidence::Observed
        && document.last_provider_event_kind == Some(TurnEventKind::StopObserved)
        && document.last_provider_event_provider.as_deref() == Some(AgentKind::Claude.as_str())
        && document.last_provider_event_turn_id.as_ref() == Some(current_id)
        && document.last_event_at == document.last_provider_event_at
        && document.last_semantic_event_at == document.last_provider_event_at
        && document
            .state
            .semantic_event
            .as_ref()
            .is_some_and(|semantic| {
                semantic.kind == "stop_observed"
                    && Some(semantic.observed_at.as_str())
                        == document.last_provider_event_at.as_deref()
            })
        && document
            .state
            .diagnostic
            .as_ref()
            .is_some_and(|diagnostic| diagnostic.reason == "completion_evidence_pending")
        && document.pending_attention.is_empty()
        && document.overflow_attention.is_none()
        && current.attention.is_none()
        && document
            .state
            .last_turn
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.as_ref())
            != Some(completion_id)
}

pub(super) fn close_turn(document: &mut ActivityDocument, event: &TurnEvent, at: &str) {
    let pending = document.pending_completion.take();
    let current = document.state.current_turn.take();
    document.finished_tool_calls.clear();
    // idle_prompt may confirm the interrupt before the sampler, or arrive
    // after the sampler has already settled the same turn.
    let confirms_interrupt = event.kind == TurnEventKind::TurnCompleted
        && pending.is_some_and(|entry| {
            entry.event.completion_candidate_reason == Some(Interrupted)
                && entry.event.provider_turn_id == event.provider_turn_id
        });
    let already_interrupted = event.provider == "claude"
        && current.is_none()
        && event.provider_turn_id.is_some()
        && document.state.last_turn.as_ref().is_some_and(|last| {
            last.outcome == "interrupted" && last.provider_turn_id == event.provider_turn_id
        });
    let mut extra = if let Some(current) = current.as_ref() {
        current.extra.clone()
    } else if let (Some(event_turn_id), Some(last_turn)) = (
        event.provider_turn_id.as_ref(),
        document.state.last_turn.as_ref(),
    ) {
        if last_turn.provider_turn_id.as_ref() == Some(event_turn_id) {
            last_turn.extra.clone()
        } else {
            Map::new()
        }
    } else {
        Map::new()
    };
    if event.provider == "codex" {
        document.open_tool_calls.close_at_turn_end();
    }
    if confirms_interrupt && document.open_tool_calls.close_at_turn_end() {
        extra.insert("tool_calls_closed".into(), json!("closed-at-turn-end"));
    }
    document.state.last_turn = Some(LastTurn {
        // Reconciliation completes A; the raw idle(B) remains in the journal.
        provider_turn_id: current
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.clone())
            .or_else(|| event.provider_turn_id.clone()),
        started_at: current.map(|turn| turn.started_at).or_else(|| {
            (event.provider == AgentKind::Claude.as_str())
                .then_some(document.state.last_turn.as_ref())
                .flatten()
                .filter(|last| {
                    event.provider_turn_id.is_some()
                        && last.provider_turn_id == event.provider_turn_id
                })
                .and_then(|last| last.started_at.clone())
        }),
        completed_at: at.to_string(),
        outcome: if event.kind == TurnEventKind::TurnFailed {
            "failed".to_string()
        } else if confirms_interrupt || already_interrupted {
            "interrupted".to_string()
        } else {
            "completed".to_string()
        },
        extra: completion_failure_extra(extra, event.failure_reason.as_deref()),
    });
    agy_turn::finish(document, event);
    document.pending_attention.clear();
    document.overflow_attention = None;
    document.state.phase = TurnPhase::Waiting;
}

const OAUTH_REVOKED: &str = "claude_oauth_revoked";

fn runtime_local_failure(kind: &str) -> bool {
    matches!(
        kind,
        "billing"
            | "invalid_request"
            | "max_output_tokens"
            | "organization"
            | "service"
            | "unknown"
    )
}

impl LastTurn {
    pub(crate) fn is_provider_failure_kind(kind: &str) -> bool {
        matches!(
            kind,
            agy_turn::LOGIN_EXPIRED_REASON
                | "authentication"
                | "provider_capacity"
                | "usage_exhausted"
        ) || runtime_local_failure(kind)
    }

    // Preserve turn history and the recovery markers owned by their controllers.
    pub(super) fn into_runtime_history(mut self) -> Self {
        if self
            .provider_failure_kind()
            .is_some_and(runtime_local_failure)
        {
            self.extra.remove("provider_failure_kind");
        }
        self
    }

    pub(crate) fn claude_oauth_revoked(&self) -> bool {
        self.extra.get(OAUTH_REVOKED) == Some(&Value::Bool(true))
    }

    pub(super) fn clear_authentication_failure(&mut self) {
        self.extra.remove("provider_failure_kind");
        self.extra.remove(OAUTH_REVOKED);
    }
}

fn completion_failure_extra(
    mut extra: Map<String, Value>,
    reason: Option<&str>,
) -> Map<String, Value> {
    extra.remove(OAUTH_REVOKED);
    match reason {
        Some(agent_hook::claude_failure::OAUTH_REVOKED_REASON) => {
            extra.insert("provider_failure_kind".into(), json!("authentication"));
            extra.insert(OAUTH_REVOKED.into(), Value::Bool(true));
        }
        Some(kind) if LastTurn::is_provider_failure_kind(kind) => {
            extra.insert("provider_failure_kind".into(), json!(kind));
        }
        _ => {
            extra.remove("provider_failure_kind");
        }
    }
    extra
}

// Track a previously unseen successor after the open turn or tracked successor
// stops. Any other intervening provider turn evidence invalidates the chain.
const LATER_TURN: &str = "later_turn_after_stop";
const IGNORED: &str = "ignored_non_open_completions";

pub(super) fn apply(
    path: &Path,
    record: &SessionRecord,
    document: &mut ActivityDocument,
    event: &TurnEvent,
    at: &str,
) -> bool {
    // A delayed command item must never open or switch the provider turn.
    if event.provider == "codex"
        && event.tool_call.is_some()
        && document
            .state
            .current_turn
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.as_ref())
            != event.provider_turn_id.as_ref()
    {
        return false;
    }
    let provider_event = event.provider == "claude"
        && event.source_kind == SourceKind::ProviderHook
        && event.provider_session_id.is_some()
        && event.provider_session_id == document.provider_session_id;
    if provider_event {
        let turn = event.provider_turn_id.as_ref();
        let open = document
            .state
            .current_turn
            .as_ref()
            .and_then(|current| current.provider_turn_id.as_ref());
        let stopped_turn = document.last_provider_event_turn_id.as_deref();
        let predecessor = stopped_turn.is_some()
            && (open.map(String::as_str) == stopped_turn
                || document.extra.get(LATER_TURN).and_then(Value::as_str) == stopped_turn);
        let starts_later = matches!(
            event.kind,
            TurnEventKind::Progress | TurnEventKind::StopObserved
        ) && turn.is_some()
            && open.is_some()
            && turn != open
            && document.last_provider_event_kind == Some(TurnEventKind::StopObserved)
            && predecessor
            && stopped_turn != turn.map(String::as_str)
            && document
                .state
                .last_turn
                .as_ref()
                .and_then(|last| last.provider_turn_id.as_ref())
                != turn
            && completion_receipts::retained_entries(path).is_some_and(|entries| {
                !entries.iter().any(|entry| {
                    entry.event.provider_turn_id.as_ref() == turn
                        && entry.event.provider == event.provider
                        && entry.event.provider_session_id == event.provider_session_id
                        && entry.applied != Some(false)
                })
            });
        if starts_later {
            document.extra.insert(LATER_TURN.into(), json!(turn));
        } else if document.extra.contains_key(LATER_TURN)
            && document.extra.get(LATER_TURN).and_then(Value::as_str) != turn.map(String::as_str)
        {
            document.extra.remove(LATER_TURN);
        }
        if turn == open {
            claude_attention::reconcile_denials(record, document, event);
        }
    }
    let applied = reduce(document, event, at);
    if matches!(
        event.kind,
        TurnEventKind::TurnStarted | TurnEventKind::TurnCompleted | TurnEventKind::TurnFailed
    ) && applied
    {
        document.extra.remove(LATER_TURN);
    }
    applied
}

/// The unseen successor tracked after the open turn stopped. A Stop of that
/// turn is the same completion candidate the open turn's own Stop would be.
pub(super) fn is_tracked_later_turn(document: &ActivityDocument, turn: &str) -> bool {
    document.extra.get(LATER_TURN).and_then(Value::as_str) == Some(turn)
}

/// Settling consumed the tracked successor; it must not outlive the open turn.
pub(super) fn forget_later_turn(document: &mut ActivityDocument) {
    document.extra.remove(LATER_TURN);
}

fn completes_later_turn(document: &ActivityDocument, event: &TurnEvent) -> bool {
    event.kind == TurnEventKind::TurnCompleted
        && event.provider == "claude"
        && event.source_kind == SourceKind::ProviderHook
        && event.confidence == Confidence::Observed
        && event.provider_session_id.is_some()
        && event.provider_session_id == document.provider_session_id
        && event
            .provider_turn_id
            .as_deref()
            .is_some_and(|turn| is_tracked_later_turn(document, turn))
        && document.pending_attention.is_empty()
        && document.overflow_attention.is_none()
        && document
            .state
            .current_turn
            .as_ref()
            .is_some_and(|turn| turn.attention.is_none())
}

pub(super) fn record_ignored(document: &mut ActivityDocument, event: &TurnEvent, applied: bool) {
    if !applied
        && event.kind == TurnEventKind::TurnCompleted
        && event.provider_turn_id.is_some()
        && document
            .state
            .current_turn
            .as_ref()
            .and_then(|turn| turn.provider_turn_id.as_ref())
            != event.provider_turn_id.as_ref()
    {
        let count = document
            .state
            .extra
            .get(IGNORED)
            .and_then(Value::as_u64)
            .unwrap_or(0);
        document
            .state
            .extra
            .insert(IGNORED.into(), json!(count.saturating_add(1)));
    }
}
