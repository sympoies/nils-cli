//! Resolve a consumed prompt key without pasting or starting a provider turn.
use super::*;

const IDLE_WAIT: Duration = Duration::from_secs(30);

enum Decision {
    Return(Box<ResultRecord>),
    Enter(Box<Recovery>),
}

struct Recovery {
    original: ResultRecord,
    record: SessionRecord,
    evidence: evidence::Claude,
    text: String,
    before: String,
    lease: std::fs::File,
    prompt_tail: Option<crate::provider_prompt::ProviderPromptTail>,
}

pub(in crate::serve) async fn handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath((id, request_id)): AxPath<(String, String)>,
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
    if !valid_incarnation(&query.expected_session_incarnation) || !valid_request_id(&request_id) {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-receipt-key",
            "invalid receipt key",
        );
    }
    match attempt(&state, id, request_id, query.expected_session_incarnation).await {
        Ok(Some(result)) => result.response(&state.machine),
        Ok(None) => status_json(
            StatusCode::NOT_FOUND,
            "prompt-receipt-not-found",
            "no receipt exists for this key",
        ),
        Err(error) => envelope_err(error),
    }
}

// The literal GET prefix wins routing for POST /receipts/settle too.
pub(in crate::serve) async fn receipt_named_receipts(
    state: State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath((id, suffix)): AxPath<(String, String)>,
    query: Result<Query<LookupQuery>, QueryRejection>,
) -> Response {
    if suffix != "settle" {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    handler(state, headers, AxPath((id, "receipts".into())), query).await
}

pub(in crate::serve) async fn mailbox(
    state: &Arc<ServeState>,
    candidate: &crate::coordination::NotificationCandidate,
    generation: u64,
) -> bool {
    attempt(
        state,
        candidate.target_session_id.clone(),
        evidence::mailbox_key(generation),
        candidate.target_incarnation.clone(),
    )
    .await
    .is_ok_and(|result| result.is_some_and(|r| r.receipt.outcome == Outcome::Submitted))
}

async fn attempt(
    state: &Arc<ServeState>,
    id: String,
    key: String,
    incarnation: String,
) -> Result<Option<ResultRecord>, CliError> {
    let context = state.context.clone();
    let original = worker(move || {
        let id = load_session_record(&context, &id)?.id;
        let _lock = crate::acquire_session_record_lock(&context, &id)?;
        current_runtime(&context, &id, &incarnation)?;
        store::lookup(&context, &Receipt::unknown(id, incarnation, key))
    })
    .await?;
    let Some(original) = original else {
        return Ok(None);
    };
    let result = reconcile::attempt(&state.context, original).await;
    let state_for_read = state.clone();
    let decision = worker(move || decide(&state_for_read, result)).await?;
    let Recovery {
        original,
        record,
        evidence,
        text,
        before,
        lease,
        prompt_tail,
    } = match decision {
        Decision::Enter(recovery) => *recovery,
        Decision::Return(result) => {
            if result.history_turn_id.is_some() {
                state.history_catalog.invalidate();
            }
            return Ok(Some(*result));
        }
    };

    // Keep the claim fenced while waiting. The session lock is free so
    // provider hooks can publish on the same runtime.
    let ack = claude_prompt_ack::await_claude_prompt_ack(
        state,
        &record,
        &evidence.turn,
        prompt_tail,
        Some(&before),
        &text,
        CLAUDE_STRUCTURED_PROMPT_ACK_WAIT,
    )
    .await;
    if !matches!(
        ack,
        Ok(claude_prompt_ack::ClaudePromptAck::Turn | claude_prompt_ack::ClaudePromptAck::Queued)
    ) {
        let reconciled = reconcile::attempt(&state.context, original.clone()).await;
        if reconciled.history_turn_id.is_some() {
            state.history_catalog.invalidate();
        }
    }
    let context = state.context.clone();
    worker(move || {
        let _lease = lease;
        let receipt = &original.receipt;
        let _lock = crate::acquire_session_record_lock(&context, &receipt.session_id)?;
        current_runtime(&context, &receipt.session_id, &receipt.session_incarnation)?;
        let proof = match ack {
            Ok(claude_prompt_ack::ClaudePromptAck::Turn) => DeliveryProof::HookTurn,
            Ok(claude_prompt_ack::ClaudePromptAck::Queued) => DeliveryProof::QueueSighting,
            _ => return store::lookup(&context, receipt),
        };
        store::publish(&context, &original, None, None, proof).map(Some)
    })
    .await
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

fn current_runtime(
    context: &CliContext,
    id: &str,
    incarnation: &str,
) -> Result<SessionRecord, CliError> {
    let record = load_session_record(context, id)?;
    let actual = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str());
    if actual != Some(incarnation) {
        return Err(structured_prompt_incarnation_conflict(
            id,
            incarnation,
            actual,
        ));
    }
    Ok(record)
}

fn decide(state: &ServeState, checked: ResultRecord) -> Result<Decision, CliError> {
    let context = &state.context;
    let receipt = &checked.receipt;
    let _lock = crate::acquire_session_record_lock(context, &receipt.session_id)?;
    let record = current_runtime(context, &receipt.session_id, &receipt.session_incarnation)?;
    let original = Box::new(store::lookup(context, receipt)?.unwrap_or(checked));
    let receipt = &original.receipt;
    if receipt.outcome != Outcome::Unknown {
        return Ok(Decision::Return(original));
    }
    let Some(claimed) = store::claim_payload(context, receipt) else {
        return Ok(Decision::Return(original));
    };
    let Some(lease) = store::lease(context, receipt)? else {
        return Ok(Decision::Return(original));
    };
    crate::auth_incident::recovery::ensure_input_allowed(context, &record)?;
    crate::restart::ensure_not_fenced(context, &record)?;

    let match_text = |text: &str| claimed.matches(text, true) || claimed.matches(text, false);
    if record.agent == "claude" {
        let target = format!("{}:0.0", record.tmux_session);
        let Some(pane) = crate::send_guard::capture_joined(
            &state.tmux_bin,
            &target,
            crate::PANE_OBSERVATION_COMMAND_TIMEOUT,
        ) else {
            return Ok(Decision::Return(original));
        };
        let Some(text) = crate::send_submit::claude_receipt_composer(&pane) else {
            return Ok(Decision::Return(original));
        };
        let evidence = evidence::claude(context, receipt, &record);
        let transcript = evidence
            .as_ref()
            .and_then(|e| e.transcript.as_ref())
            .and_then(|baseline| baseline.observe(&record, match_text));
        if !text.is_empty() {
            if !match_text(&text) {
                let mut foreign = original;
                foreign.status = StatusCode::CONFLICT.as_u16();
                foreign.receipt.code = Some("composer-not-empty".into());
                return Ok(Decision::Return(foreign));
            }
            let Some(evidence) = evidence else {
                return Ok(Decision::Return(original));
            };
            if store::recovery_consumed(context, receipt)
                || !evidence.owns_composer(context, &record)
                || activity::state_for_view(context, &record).is_none()
                || activity::prompt_turn_started_since(context, &record, &evidence.turn)
                || transcript
                    .as_ref()
                    .is_some_and(|seen| seen.saw_user_turn || seen.saw_queue_match)
                || (evidence.transcript.is_some() && transcript.is_none())
            {
                return Ok(Decision::Return(original));
            }
            activity::refuse_if_blocked(
                context,
                &record,
                "resolve pending Claude input before settling",
            )?;
            let args = crate::send_guard::GuardArgs::default();
            let admission = crate::send_guard::Admission {
                context,
                record: &record,
                args: &args,
                tmux_bin: &state.tmux_bin,
                verify_composer: false,
                deadline: Instant::now() + crate::send_submit::HOLD_BUDGET,
                stopped_idle: &Default::default(),
            };
            admission.identity("settle")?;
            let _ingress = crate::cli::permission::input_admission(
                context,
                &record,
                &state.tmux_bin,
                Some(&text),
                &[SpecialKey::Enter],
            )?;
            let physical = crate::send_guard::capture_styled(
                &state.tmux_bin,
                &target,
                crate::PANE_OBSERVATION_COMMAND_TIMEOUT,
            );
            let joined = crate::send_guard::capture_joined(
                &state.tmux_bin,
                &target,
                crate::PANE_OBSERVATION_COMMAND_TIMEOUT,
            );
            if joined
                .as_deref()
                .and_then(crate::send_submit::claude_receipt_composer)
                .as_deref()
                != Some(text.as_str())
                || crate::send_guard::verify_claude_before_enter(
                    joined.as_deref(),
                    physical.as_deref(),
                    &text,
                    false,
                    |_| false,
                )
                .is_err()
            {
                return Ok(Decision::Return(original));
            }
            let prompt_tail = crate::provider_prompt::ProviderPromptTail::resolve_source(&record)
                .and_then(crate::provider_prompt::ProviderPromptTail::open_source_at_eof);
            store::consume_recovery(context, receipt)?;
            let _mutation = tmux_cache::Mutation(state.tmux_cache.clone());
            if crate::send_tmux_key(&state.tmux_bin, &target, SpecialKey::Enter).is_err() {
                return Ok(Decision::Return(original));
            }
            return Ok(Decision::Enter(Box::new(Recovery {
                original: *original,
                record,
                evidence,
                text,
                before: pane,
                lease,
                prompt_tail,
            })));
        }
        if !transcript.is_some_and(|seen| !seen.saw_user_turn && !seen.saw_queue_match)
            || evidence
                .as_ref()
                .is_none_or(|e| activity::prompt_turn_started_since(context, &record, &e.turn))
        {
            return Ok(Decision::Return(original));
        }
    } else if !native_idle(state, &record) {
        return Ok(Decision::Return(original));
    }

    if !continuously_idle(context, &record, receipt) {
        return Ok(Decision::Return(original));
    }
    let mut refused = original;
    refused.status = StatusCode::CONFLICT.as_u16();
    refused.receipt.outcome = Outcome::Refused;
    refused.receipt.code = Some("prompt-not-delivered".into());
    refused.receipt.composer_cleanup = None;
    refused.receipt.confirmation_diagnostic = None;
    refused.agy_baseline = None;
    refused.native_confirmation = None;
    let path = store::path(context, &refused.receipt);
    store::finish_at(&path, &refused)
        .map(Box::new)
        .map(Decision::Return)
}

fn native_idle(state: &ServeState, record: &SessionRecord) -> bool {
    if crate::agy::is_ours(record) {
        return crate::agy::readiness(&state.context, record) == crate::agy::Readiness::Idle;
    }
    if !codex_app_server::runtime_is_supported(record) {
        return false;
    }
    let target = format!("{}:0.0", record.tmux_session);
    crate::send_guard::capture_styled(
        &state.tmux_bin,
        &target,
        crate::PANE_OBSERVATION_COMMAND_TIMEOUT,
    )
    .and_then(|pane| crate::send_submit::exact_composer_input("codex", &pane))
    .is_some_and(|input| input.is_empty())
        && codex_app_server::guarded::idle(record, Instant::now() + crate::send_submit::HOLD_BUDGET)
            .is_ok()
}

fn continuously_idle(context: &CliContext, record: &SessionRecord, receipt: &Receipt) -> bool {
    let now = jiff::Timestamp::now().as_second();
    if !store::attempt_age(context, receipt).is_some_and(|age| age >= IDLE_WAIT)
        || !matches!(
            activity::pending::event_pending(context, &record.id),
            Ok(false)
        )
    {
        return false;
    }
    activity::state_for_view(context, record).is_some_and(|state| {
        state.phase == activity::TurnPhase::Waiting
            && state.current_turn.is_none()
            && state.source.confidence == activity::Confidence::Authoritative
            && state
                .phase_changed_at
                .parse::<jiff::Timestamp>()
                .ok()
                .is_some_and(|at| now.saturating_sub(at.as_second()) >= IDLE_WAIT.as_secs() as i64)
    })
}
