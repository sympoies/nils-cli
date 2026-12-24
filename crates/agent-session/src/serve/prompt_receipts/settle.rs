//! Resolve an already-consumed key without dispatching another prompt.
use super::*;
use crate::send::attempt::{fenced_enter, terminal_fence};
use crate::send_guard::{Admission, GuardArgs};
use crate::send_submit::{
    Unobserved, claude_composer_columns, claude_composer_has_dialog, claude_rendered_input,
    exact_composer_observation, has_claude_paste_placeholder,
};

mod native;

const IDLE_SECONDS: i64 = 30;

pub(in crate::serve) async fn handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath((id, key)): AxPath<(String, String)>,
    query: Result<Query<LookupQuery>, QueryRejection>,
) -> Response {
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    let Ok(Query(query)) = query else {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-query",
            "expected_session_incarnation is required",
        );
    };
    if !valid_incarnation(&query.expected_session_incarnation) || !valid_request_id(&key) {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-receipt-key",
            "invalid receipt key",
        );
    }
    let machine = state.machine.clone();
    // A caller disconnect cannot interrupt publication after the recovery key.
    match tokio::spawn(attempt(state, id, key, query.expected_session_incarnation)).await {
        Ok(Ok(Some(result))) => result.response(&machine),
        Ok(Ok(None)) => status_json(
            StatusCode::NOT_FOUND,
            "prompt-receipt-not-found",
            "no receipt exists for this key",
        ),
        Ok(Err(error)) => envelope_err(error),
        Err(_) => join_err(),
    }
}

// This literal path is both a lookup for the key "settle" and a settlement
// for the key "receipts". Route both methods explicitly to the right key.
pub(in crate::serve) async fn named_lookup(
    state: State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    query: Result<Query<LookupQuery>, QueryRejection>,
) -> Response {
    super::lookup(state, headers, AxPath((id, "settle".into())), query).await
}

pub(in crate::serve) async fn named_settle(
    state: State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    query: Result<Query<LookupQuery>, QueryRejection>,
) -> Response {
    handler(state, headers, AxPath((id, "receipts".into())), query).await
}

struct Recovery {
    original: ResultRecord,
    record: SessionRecord,
    text: String,
    before: String,
    turn: activity::PromptTurnBaseline,
    stranded: crate::send::stranded::Record,
    tail: Option<crate::provider_prompt::ProviderPromptTail>,
    lease: std::fs::File,
}

enum Decision {
    Return(Box<ResultRecord>),
    Recover(Box<Recovery>),
}

async fn attempt(
    state: Arc<ServeState>,
    id: String,
    key: String,
    incarnation: String,
) -> Result<Option<ResultRecord>, CliError> {
    let context = state.context.clone();
    let initial = worker(move || {
        let id = load_session_record(&context, &id)?.id;
        let _lock = lock(&context, &id)?;
        current_runtime(&context, &id, &incarnation)?;
        store::lookup(&context, &Receipt::unknown(id, incarnation, key))
    })
    .await?;
    let Some(initial) = initial else {
        return Ok(None);
    };
    let observed = reconcile::attempt(&state.context, initial).await;
    let local = state.clone();
    let Some(decision) = worker(move || decide(&local, observed)).await? else {
        return Ok(None);
    };
    let result = match decision {
        Decision::Return(result) => Some(*result),
        Decision::Recover(recovery) => finish_recovery(&state, *recovery).await?,
    };
    if result
        .as_ref()
        .is_some_and(|result| result.history_turn_id.is_some())
    {
        state.history_catalog.invalidate();
    }
    Ok(result)
}

async fn worker<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, CliError> + Send + 'static,
) -> Result<T, CliError> {
    tokio::task::spawn_blocking(task).await.map_err(|_| {
        CliError::runtime(
            "prompt-settlement-unavailable",
            "prompt settlement worker failed",
            None,
        )
    })?
}

fn lock(context: &CliContext, id: &str) -> Result<crate::SessionRecordLock, CliError> {
    crate::acquire_session_record_lock_timed(context, id, crate::send_submit::HOLD_BUDGET)
}

fn current_runtime(
    context: &CliContext,
    id: &str,
    expected: &str,
) -> Result<SessionRecord, CliError> {
    let record = load_session_record(context, id)?;
    let actual = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str());
    if actual != Some(expected) {
        return Err(structured_prompt_incarnation_conflict(id, expected, actual));
    }
    Ok(record)
}

fn decide(state: &ServeState, checked: ResultRecord) -> Result<Option<Decision>, CliError> {
    let context = &state.context;
    let receipt = &checked.receipt;
    let _lock = lock(context, &receipt.session_id)?;
    let record = current_runtime(context, &receipt.session_id, &receipt.session_incarnation)?;
    let Some(original) = store::lookup(context, receipt)? else {
        return Ok(None);
    };
    if original.receipt.outcome != Outcome::Unknown {
        return Ok(Some(Decision::Return(Box::new(original))));
    }
    let receipt = &original.receipt;
    let Some(claim) = store::claim_payload(context, receipt) else {
        return Ok(Some(Decision::Return(Box::new(original))));
    };
    let Some(lease) = store::try_lease(context, receipt)? else {
        return Ok(Some(Decision::Return(Box::new(original))));
    };
    crate::auth_incident::recovery::ensure_input_allowed(context, &record)?;
    crate::restart::ensure_not_fenced(context, &record)?;

    let result = if record.agent == "claude" {
        claude(state, record, original, &claim, lease)?
    } else if native::not_delivered(state, &record, &original, &claim) {
        Decision::Return(Box::new(refuse_not_delivered(context, original)?))
    } else {
        Decision::Return(Box::new(original))
    };
    Ok(Some(result))
}

fn claude(
    state: &ServeState,
    record: SessionRecord,
    mut original: ResultRecord,
    claim: &store::Payload,
    lease: std::fs::File,
) -> Result<Decision, CliError> {
    let context = &state.context;
    let tmux = &state.tmux_bin;
    let receipt = &original.receipt;
    let target = format!("{}:0.0", record.tmux_session);
    let timeout = crate::PANE_OBSERVATION_COMMAND_TIMEOUT;
    let Some(before) = crate::send_guard::capture_joined(tmux, &target, timeout) else {
        return Ok(Decision::Return(Box::new(original)));
    };
    let Some(rendered) = composer_input(&before) else {
        return Ok(Decision::Return(Box::new(original)));
    };
    // The width that drew these rows, from the same capture.
    let columns = claude_composer_columns(&before);
    let matches_claim = |text: &str| claim.matches(text, false) || claim.matches(text, true);
    let evidence = evidence::Claude::load(context, receipt)
        .filter(|evidence| evidence.matches(&record, receipt, claim));
    // Claude draws its own row breaks, which survive tmux -J. Prefer the
    // literal rows, then the one reading the recorded layout allows.
    let text = if rendered.is_empty() || matches_claim(&rendered) {
        rendered.clone()
    } else {
        let layout = evidence
            .as_ref()
            .and_then(|evidence| evidence.layout.as_deref());
        match layout
            .zip(columns)
            .and_then(|(layout, columns)| evidence::drawn_reading(layout, &rendered, columns))
            .filter(|(reading, _)| matches_claim(reading))
        {
            Some((reading, true)) => reading,
            // The words are the prompt's, but a person may have added or
            // removed a row break.
            Some((_, false)) => return Ok(Decision::Return(Box::new(original))),
            // A paste marker hides the draft, and rows cannot be read without
            // a layout and a width: neither shows someone else's draft.
            None if has_claude_paste_placeholder(&before)
                || ((layout.is_none() || columns.is_none()) && rendered.contains('\n')) =>
            {
                return Ok(Decision::Return(Box::new(original)));
            }
            None => {
                original.status = 409;
                original.receipt.code = Some("composer-not-empty".into());
                return Ok(Decision::Return(Box::new(original)));
            }
        }
    };
    let Some(evidence) = evidence else {
        return Ok(Decision::Return(Box::new(original)));
    };
    let observed = evidence
        .transcript
        .as_ref()
        .and_then(|baseline| baseline.observe(&record, matches_claim));
    if evidence.saw_queue(context, receipt) {
        return store::publish(context, &original, None, None, DeliveryProof::QueueSighting)
            .map(|result| Decision::Return(Box::new(result)));
    }
    let Some(observed) = observed else {
        return Ok(Decision::Return(Box::new(original)));
    };
    if let Some(turn) = observed.turn {
        if evidence::bind_turn(context, receipt, &turn)? {
            return store::publish(
                context,
                &original,
                Some(turn.id),
                Some(turn.conversation),
                DeliveryProof::TranscriptMatch,
            )
            .map(|result| Decision::Return(Box::new(result)));
        }
        return Ok(Decision::Return(Box::new(original)));
    }
    if observed.saw_user_row
        || observed.saw_queue_match
        || activity::state_for_view(context, &record).is_none()
        || activity::prompt_turn_started_since(context, &record, &evidence.turn)
    {
        return Ok(Decision::Return(Box::new(original)));
    }
    if text.is_empty() {
        let physical = crate::send_guard::capture_styled(tmux, &target, timeout);
        if physical.as_deref().is_some_and(|pane| {
            !claude_composer_has_dialog(pane)
                && crate::send_submit::exact_composer_input("claude", pane).as_deref() == Some("")
        }) && evidence
            .dispatch_time(context, receipt)
            .is_some_and(|dispatch| continuously_idle(context, &record, dispatch))
        {
            return refuse_not_delivered(context, original)
                .map(|result| Decision::Return(Box::new(result)));
        }
        return Ok(Decision::Return(Box::new(original)));
    }
    let Some(stranded) = evidence.owned_input(context, &record, &text) else {
        return Ok(Decision::Return(Box::new(original)));
    };
    let Some(fence) = terminal_fence(tmux, &record) else {
        return Ok(Decision::Return(Box::new(original)));
    };
    activity::refuse_if_blocked(
        context,
        &record,
        "resolve pending Claude input before settling",
    )?;
    let guards = GuardArgs::default();
    let deadline = Instant::now() + crate::send_submit::HOLD_BUDGET;
    let admission = Admission {
        context,
        record: &record,
        args: &guards,
        tmux_bin: tmux,
        verify_composer: false,
        deadline,
        stopped_idle: &Default::default(),
    };
    admission.identity_with("settle", true)?;
    let Some(ingress) = crate::cli::permission::input_admission(
        context,
        &record,
        tmux,
        Some(&text),
        &[SpecialKey::Enter],
    )?
    else {
        return Ok(Decision::Return(Box::new(original)));
    };
    let _ingress = activity::pending::hold(context, &record.id, ingress);
    let physical = crate::send_guard::capture_styled(tmux, &target, timeout);
    let joined = crate::send_guard::capture_joined(tmux, &target, timeout);
    // The same visible rows must still be there; they gave the reading that the
    // claim and the stranded digest proved. A blank row cannot be verified on
    // its own, so that proof carries it, and dialogs and conflicts still veto.
    let blank = rendered.split('\n').any(|row| row.trim().is_empty());
    if physical.is_none()
        || joined.as_deref().and_then(composer_input).as_deref() != Some(rendered.as_str())
        || joined.as_deref().and_then(claude_composer_columns) != columns
        || crate::send_guard::verify_claude_before_enter(
            joined.as_deref(),
            physical.as_deref(),
            &rendered,
            blank,
            &mut None,
            |_| false,
        )
        .is_err()
    {
        return Ok(Decision::Return(Box::new(original)));
    }
    if activity::prompt_turn_started_since(context, &record, &evidence.turn)
        || evidence.saw_queue(context, receipt)
        || !evidence
            .transcript
            .as_ref()
            .and_then(|baseline| baseline.observe(&record, matches_claim))
            .is_some_and(|fresh| !fresh.saw_user_row && !fresh.saw_queue_match)
    {
        return Ok(Decision::Return(Box::new(original)));
    }
    let tail = crate::provider_prompt::ProviderPromptTail::resolve_source(&record)
        .and_then(crate::provider_prompt::ProviderPromptTail::open_source_at_eof);
    let turn = activity::prompt_turn_baseline(context, &record);
    if !store::consume_recovery(context, receipt)? {
        return Ok(Decision::Return(Box::new(original)));
    }
    let _mutation = tmux_cache::Mutation(state.tmux_cache.clone());
    if !fenced_enter(tmux, &fence, deadline) {
        return Ok(Decision::Return(Box::new(original)));
    }
    Ok(Decision::Recover(Box::new(Recovery {
        original,
        record,
        text,
        before,
        turn,
        stranded,
        tail,
        lease,
    })))
}

fn composer_input(joined: &str) -> Option<String> {
    match exact_composer_observation("claude", joined) {
        Ok(input) => Some(input),
        Err(Unobserved::RegionNotSingleRow) => {
            claude_rendered_input(joined).map(|(input, _)| input)
        }
        Err(_) => None,
    }
}

async fn finish_recovery(
    state: &Arc<ServeState>,
    recovery: Recovery,
) -> Result<Option<ResultRecord>, CliError> {
    let Recovery {
        original,
        record,
        text,
        before,
        turn,
        mut stranded,
        tail,
        lease,
    } = recovery;
    let ack = claude_prompt_ack::await_claude_prompt_ack(
        state,
        &record,
        &turn,
        tail,
        Some(&before),
        &text,
        CLAUDE_STRUCTURED_PROMPT_ACK_WAIT,
    )
    .await;
    let proof = match ack {
        Ok(claude_prompt_ack::ClaudePromptAck::Turn) => Some(DeliveryProof::HookTurn),
        Ok(claude_prompt_ack::ClaudePromptAck::Queued) => Some(DeliveryProof::QueueSighting),
        _ => None,
    };
    let original = if proof.is_none() {
        reconcile::attempt(&state.context, original).await
    } else {
        original
    };
    let context = state.context.clone();
    worker(move || {
        let _lease = lease;
        let receipt = &original.receipt;
        let _lock = lock(&context, &receipt.session_id)?;
        let current = current_runtime(&context, &receipt.session_id, &receipt.session_incarnation)?;
        let Some(result) = store::lookup(&context, receipt)? else {
            return Ok(None);
        };
        let Some(proof) = proof.filter(|_| result.receipt.outcome == Outcome::Unknown) else {
            return Ok(Some(result));
        };
        let claim = store::claim_payload(&context, receipt);
        let evidence = evidence::Claude::load(&context, receipt);
        if !claim
            .as_ref()
            .zip(evidence.as_ref())
            .is_some_and(|(claim, evidence)| evidence.matches(&current, receipt, claim))
        {
            return Ok(Some(result));
        }
        if proof == DeliveryProof::QueueSighting {
            evidence::remember_queue(
                &context,
                receipt.session_id.clone(),
                receipt.session_incarnation.clone(),
                receipt.request_id.clone(),
            )?;
        }
        let result = store::publish(&context, &result, None, None, proof)?;
        if crate::send::stranded::load(&context, &current).as_ref() == Some(&stranded) {
            let _ = stranded.submitted(&context, &current);
        }
        Ok(Some(result))
    })
    .await
}

fn continuously_idle(
    context: &CliContext,
    record: &SessionRecord,
    dispatch: jiff::Timestamp,
) -> bool {
    let now = jiff::Timestamp::now();
    matches!(
        activity::pending::event_pending(context, &record.id),
        Ok(false)
    ) && activity::state_for_view(context, record).is_some_and(|state| {
        state.phase == activity::TurnPhase::Waiting
            && state.current_turn.is_none()
            && state.source.confidence == activity::Confidence::Authoritative
            && state
                .phase_changed_at
                .parse::<jiff::Timestamp>()
                .is_ok_and(|idle| idle_long_enough(now, dispatch, idle))
    })
}

fn idle_long_enough(
    now: jiff::Timestamp,
    dispatch: jiff::Timestamp,
    idle: jiff::Timestamp,
) -> bool {
    now.duration_since(dispatch.max(idle)) >= jiff::SignedDuration::from_secs(IDLE_SECONDS)
}

fn refuse_not_delivered(
    context: &CliContext,
    mut result: ResultRecord,
) -> Result<ResultRecord, CliError> {
    result.receipt.outcome = Outcome::Refused;
    result.receipt.code = Some("prompt-not-delivered".into());
    result.receipt.confirmation_diagnostic = None;
    result.receipt.composer_cleanup = None;
    result.receipt.observation = None;
    result.status = 409;
    result.agy_baseline = None;
    store::finish_at(&store::path(context, &result.receipt), &result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_idle_threshold_is_inclusive_at_thirty_seconds() {
        let older = "2026-01-01T00:00:00Z".parse().unwrap();
        let later = "2026-01-01T00:00:01.5Z".parse().unwrap();
        let too_early = "2026-01-01T00:00:31.499Z".parse().unwrap();
        let ready = "2026-01-01T00:00:31.5Z".parse().unwrap();
        assert!(!idle_long_enough(too_early, older, later));
        assert!(!idle_long_enough(too_early, later, older));
        assert!(idle_long_enough(ready, older, later));
        assert!(idle_long_enough(ready, later, older));
    }
}
