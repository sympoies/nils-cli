use super::*;
use crate::codex_app_server::prompt_submit::image_input;
use crate::prompt_delivery::{compaction, provider_event};

#[path = "interrupt.rs"]
mod interrupt;

pub(super) fn routes() -> Router<Arc<ServeState>> {
    Router::new()
        .route("/sessions/{id}/prompt", post(structured_prompt_handler))
        .route(
            "/sessions/{id}/shell/v1",
            post(prompt_receipts::agy_shell::submit),
        )
        .route("/sessions/{id}/interrupt", post(interrupt::handler))
        .route(
            "/sessions/{id}/prompt/v2/{request_id}/settle",
            post(prompt_receipts::settle::handler),
        )
        .route(
            "/sessions/{id}/prompt/v2/receipts/settle",
            post(prompt_receipts::settle::named_settle).get(prompt_receipts::settle::named_lookup),
        )
}

#[derive(Default)]
pub(super) struct StructuredPromptGuards<'a> {
    pub(super) expected_session_incarnation: Option<&'a str>,
    pub(super) expected_binding: Option<(&'a str, u64)>,
    pub(super) notification: Option<CoordinationNotificationFence>,
    pub(super) request_id: Option<&'a str>,
}

#[allow(clippy::result_large_err)]
pub(super) async fn submit_structured_prompt_locked(
    state: &ServeState,
    id: &str,
    launch_id: &str,
    guards: StructuredPromptGuards<'_>,
    handle: &ControlHandle,
    text: &str,
) -> Result<StructuredPromptAcceptance, Response> {
    let readiness = handle.wait_ready(CODEX_CREATE_PROMPT_CONTROL_WAIT).await;
    if readiness.is_err() {
        load_structured_prompt_record_locked(state, id, Some(launch_id)).await?;
        return Err(status_json(
            StatusCode::CONFLICT,
            "structured-prompt-unavailable",
            "structured prompt control is not ready for this session",
        ));
    }
    let lock_context = state.context.clone();
    let tmux_bin = state.tmux_bin.clone();
    let lock_id = id.to_string();
    let expected_launch_id = launch_id.to_string();
    let expected_session_incarnation = guards.expected_session_incarnation.map(str::to_string);
    let expected_binding = guards
        .expected_binding
        .map(|(account, revision)| (account.to_string(), revision));
    let direct_reply = guards.expected_binding.is_none() && guards.notification.is_none();
    let notification_fence = guards.notification;
    let request_id = guards.request_id.map(str::to_owned);
    let prompt = text.to_owned();
    let (record_lock, session_incarnation, record, client_message_id, input) =
        match tokio::task::spawn_blocking(move || {
            let record_lock = crate::acquire_session_record_lock(&lock_context, &lock_id)?;
            let mut current = load_session_record(&lock_context, &lock_id)?;
            let Some(actual_launch_id) = current
                .runtime
                .as_ref()
                .map(|runtime| runtime.launch_id.clone())
            else {
                return Err(structured_prompt_incarnation_conflict(
                    &current.id,
                    &expected_launch_id,
                    None,
                ));
            };
            if actual_launch_id != expected_launch_id {
                return Err(structured_prompt_incarnation_conflict(
                    &current.id,
                    &expected_launch_id,
                    Some(&actual_launch_id),
                ));
            }
            if let Some(expected) = expected_session_incarnation
                && actual_launch_id != expected
            {
                return Err(structured_prompt_incarnation_conflict(
                    &current.id,
                    &expected,
                    Some(&actual_launch_id),
                ));
            }
            if let Some((account, revision)) = expected_binding
                && crate::codex_account::binding_snapshot(&current)
                    != (crate::codex_account::BindingSnapshot::Bound { account, revision })
            {
                return Err(CliError::data(
                    "codex-account-binding-superseded",
                    "the requested Codex account binding was superseded before prompt submission",
                    Some(json!({ "id": current.id })),
                ));
            }
            if notification_fence.is_none() {
                crate::conversation::ensure_input_available(&lock_context, &current)?;
            }
            let input = if notification_fence.is_none() {
                image_input::prepare(&lock_context, &current.id, &prompt)?
            } else {
                None
            };
            codex_quiet::precheck(&lock_context, &current, notification_fence.is_some())?;
            if direct_reply {
                tmux_cache::admit(&tmux_bin, &current)?;
                crate::send_guard::require_empty_composer(&lock_context, &current, &tmux_bin)?;
            }
            crate::codex_account::authorize_input_locked(&lock_context, &mut current)?;
            auto_resume::cancel_for_manual_input_locked(
                &lock_context,
                &current.id,
                &jiff::Timestamp::now().to_string(),
            )?;
            crate::codex_account::ensure_input_allowed(&current)?;
            let injection_kind = if notification_fence.is_some() {
                crate::send::input_origin::Kind::MailboxWake
            } else {
                crate::send::input_origin::Kind::Send
            };
            if let Some(fence) = notification_fence {
                let eligible = codex_quiet::fenced_eligible(&lock_context, &current, &fence);
                let mut quiescence = crate::coordination::lock_session_quiescence(
                    &lock_context,
                    &fence.candidate.target_session_id,
                    &fence.candidate.target_incarnation,
                )?;
                if eligible && let Some(condition) = quiescence.notification_block(false) {
                    return Err(CliError::unavailable(
                        crate::coordination::NOTIFICATION_NOT_QUIESCENT_CODE,
                        "the recipient is not quiescent for a notification",
                        Some(json!({ "condition": condition })),
                    ));
                }
                if !eligible || !quiescence.begin_idle_notification_attempt(&fence.candidate)? {
                    return Err(CliError::data(
                        "coordination-notification-superseded",
                        "notification eligibility changed before locked prompt submission",
                        None,
                    ));
                }
            }
            crate::send::input_origin::record(&lock_context, &current, &prompt, injection_kind)?;
            let client_message_id = request_id
                .as_deref()
                .and_then(|id| prompt_receipts::client_message_id(&current, id));
            if let Some(key) = request_id.as_deref() {
                prompt_receipts::evidence::capture_native(
                    &lock_context,
                    &current,
                    key,
                    client_message_id.as_deref(),
                )?;
            }
            Ok::<_, CliError>((
                record_lock,
                actual_launch_id,
                current,
                client_message_id,
                input,
            ))
        })
        .await
        {
            Ok(Ok(locked)) => locked,
            Ok(Err(err)) if err.code() == "codex-account-binding-superseded" => {
                return Err(status_json(
                    StatusCode::CONFLICT,
                    err.code(),
                    "session account changed before prompt submission",
                ));
            }
            Ok(Err(err)) => return Err(envelope_err(err)),
            Err(_) => return Err(join_err()),
        };
    let history_session_id = record
        .provider_resume
        .as_ref()
        .filter(|resume| resume.provider == "codex")
        .map(|resume| resume.session_id.clone());
    let _mutation = tmux_cache::Mutation(state.tmux_cache.clone());
    let response = match handle
        .submit_prompt(text, client_message_id.as_deref(), input)
        .await
    {
        Ok(history_turn_id) => Ok(StructuredPromptAcceptance {
            session_incarnation,
            history_turn_id: Some(history_turn_id),
            history_session_id,
        }),
        Err(error) => {
            let exited = matches!(error, crate::codex_app_server::prompt_submit::PromptSubmissionFailure::AcknowledgementUnknown)
                && recorded_runtime_stopped(state, &record).await;
            if exited {
                Ok(StructuredPromptAcceptance {
                    session_incarnation,
                    history_turn_id: None,
                    history_session_id: None,
                })
            } else {
                Err(status_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "structured-prompt-outcome-unknown",
                    "structured prompt submission outcome is unknown",
                ))
            }
        }
    };
    drop(record_lock);
    response
}

#[derive(Debug)]
pub(super) struct StructuredPromptAcceptance {
    pub(super) session_incarnation: String,
    pub(super) history_turn_id: Option<String>,
    pub(super) history_session_id: Option<String>,
}

/// Submit one structured prompt to a Claude session and report `submitted` only
/// once Claude's own `UserPromptSubmit` hook has produced a new turn, or the
/// pane or new transcript row shows it queued behind a running turn
/// (`queued: true`). A tmux
/// write that is neither is reported as an unknown outcome, never as a
/// submission.
pub(super) async fn submit_claude_structured_prompt(
    state: &Arc<ServeState>,
    record: &SessionRecord,
    launch_id: &str,
    expected_session_incarnation: Option<&str>,
    text: &str,
    acknowledgement_wait: Duration,
) -> Response {
    submit_claude_structured_prompt_keyed(
        state,
        record,
        launch_id,
        expected_session_incarnation,
        text,
        acknowledgement_wait,
        None,
    )
    .await
}

/// Like [`submit_claude_structured_prompt`]; a keyed attempt (`incarnation`,
/// `request_id`) records its wait before the paste durably.
pub(super) async fn submit_claude_structured_prompt_keyed(
    state: &Arc<ServeState>,
    record: &SessionRecord,
    launch_id: &str,
    expected_session_incarnation: Option<&str>,
    text: &str,
    acknowledgement_wait: Duration,
    keyed: Option<(&str, &str)>,
) -> Response {
    // A compacting session cannot accept input, and a pending provider event
    // needs the record lock to finish. Wait for either without holding it; each
    // attempt takes the lock to repeat every check and paste. A keyed attempt
    // records the wait durably and drops the record under the paste lock.
    let marker = keyed.map(|(incarnation, request_id)| {
        prompt_receipts::waiting::Marker::new(&state.context, &record.id, incarnation, request_id)
    });
    let compaction_deadline = tokio::time::Instant::now() + compaction::queue_wait();
    let mut provider_event_deadline = None;
    let delivery = loop {
        let context = state.context.clone();
        let id = record.id.clone();
        let expected = expected_session_incarnation
            .unwrap_or(launch_id)
            .to_string();
        let text = text.to_string();
        let tmux_bin = state.tmux_bin.clone();
        let paste_marker = marker.clone();
        let request_id = keyed.map(|(_, key)| key.to_owned());
        let cache = state.tmux_cache.clone();
        let record = record.clone();
        match tokio::task::spawn_blocking(move || {
            tmux_cache::admit(&tmux_bin, &record)?;
            let _mutation = tmux_cache::Mutation(cache);
            crate::deliver_claude_structured_prompt_locked(
                &context,
                &id,
                &expected,
                &text,
                &tmux_bin,
                &|| {
                    paste_marker.as_ref().map_or(Ok(()), |marker| {
                        marker.end().map_err(|error| {
                            CliError::runtime(
                                "prompt-receipt-storage-unavailable",
                                format!("prompt wait marker could not be cleared: {error}"),
                                None,
                            )
                        })
                    })
                },
                request_id.as_deref(),
            )
        })
        .await
        {
            Ok(Ok(delivery)) => break delivery,
            Ok(Err(err)) => {
                let now = tokio::time::Instant::now();
                let deadline = if compaction::is_in_progress(&err) {
                    compaction_deadline
                } else if provider_event::is_pending_before_paste(&err) {
                    *provider_event_deadline.get_or_insert(now + provider_event::QUEUE_WAIT)
                } else {
                    return prompt_receipts::direct_failure(err);
                };
                if now >= deadline {
                    return prompt_receipts::direct_failure(err);
                }
                if let Some(marker) = &marker
                    && marker.begin().is_err()
                {
                    return envelope_err(err);
                }
                tokio::time::sleep(compaction::POLL_INTERVAL).await;
            }
            Err(_) => return join_err(),
        }
    };

    finish_claude_ack(
        state,
        record,
        delivery,
        acknowledgement_wait,
        StatusCode::INTERNAL_SERVER_ERROR,
        keyed.map(|(_, key)| key),
    )
    .await
}

pub(super) async fn finish_claude_ack(
    state: &Arc<ServeState>,
    record: &SessionRecord,
    delivery: crate::prompt_delivery::ClaudePromptDelivery,
    acknowledgement_wait: Duration,
    unknown_status: StatusCode,
    request_id: Option<&str>,
) -> Response {
    match claude_prompt_ack::await_claude_prompt_ack(
        state,
        record,
        &delivery.turn_baseline,
        delivery.prompt_tail,
        delivery.queue_before.as_deref(),
        (
            &delivery.acknowledgement_text,
            delivery
                .stranded_evidence
                .as_ref()
                .map(|input| input.attempt_id()),
            delivery.image_caption,
        ),
        acknowledgement_wait,
    )
    .await
    {
        Ok(claude_prompt_ack::ClaudePromptAck::Turn) => {
            confirm_claude_stranded(state, record, delivery.stranded_evidence).await;
            return envelope_ok(json!({
                "machine": state.machine,
                "submitted": true,
                "delivery_proof": prompt_receipts::DeliveryProof::HookTurn,
                "session_incarnation": delivery.session_incarnation,
            }));
        }
        // A prompt sent mid-turn starts no turn until the running one ends, but
        // Claude Code shows it queued; that is a delivery, not an unknown outcome.
        Ok(claude_prompt_ack::ClaudePromptAck::Queued) => {
            if let Some(key) = request_id {
                let context = state.context.clone();
                let key = key.to_owned();
                let session_id = record.id.clone();
                let launch = delivery.session_incarnation.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    prompt_receipts::evidence::remember_queue(&context, session_id, launch, key)
                })
                .await;
            }
            confirm_claude_stranded(state, record, delivery.stranded_evidence).await;
            return envelope_ok(json!({
                "machine": state.machine,
                "submitted": true,
                "queued": true,
                "delivery_proof": prompt_receipts::DeliveryProof::QueueSighting,
                "session_incarnation": delivery.session_incarnation,
            }));
        }
        Ok(claude_prompt_ack::ClaudePromptAck::Unknown) => {}
        Err(()) => return join_err(),
    }
    let tmux = state.tmux_bin.clone();
    let target = format!("{}:0.0", record.tmux_session);
    let remaining = tokio::task::spawn_blocking(move || {
        crate::prompt_delivery::post_paste::remaining_input(
            &tmux,
            &target,
            &delivery.acknowledgement_text,
        )
    })
    .await
    .unwrap_or("unobservable");
    (
        unknown_status,
        envelope_err(CliError::runtime(
            "structured-prompt-outcome-unknown",
            "structured prompt submission outcome is unknown",
            Some(json!({
                "pasted":true,
                "cleared":remaining == "empty",
                "remaining_input":remaining,
            })),
        )),
    )
        .into_response()
}

async fn confirm_claude_stranded(
    state: &ServeState,
    record: &SessionRecord,
    evidence: Option<crate::send::stranded::Record>,
) {
    if let Some(evidence) = evidence {
        let context = state.context.clone();
        let id = record.id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            crate::send::stranded::confirm(&context, &id, &evidence)
        })
        .await;
    }
}

async fn recorded_runtime_stopped(state: &ServeState, record: &SessionRecord) -> bool {
    let tmux = state.tmux_bin.clone();
    let record = record.clone();
    tokio::task::spawn_blocking(move || {
        crate::send::recorded_tmux_runtime_stopped(
            &tmux,
            &record,
            crate::PANE_INPUT_COMMAND_TIMEOUT,
        )
    })
    .await
    .unwrap_or(false)
}

pub(super) async fn submit_structured_prompt_handler(
    state: Arc<ServeState>,
    id: String,
    text: String,
    expected_session_incarnation: Option<String>,
) -> Response {
    submit_structured_prompt_handler_with_fence(
        state,
        id,
        text,
        expected_session_incarnation,
        None,
        false,
        None,
    )
    .await
}

pub(super) async fn submit_structured_prompt_handler_for_receipt(
    state: Arc<ServeState>,
    id: String,
    text: String,
    expected_session_incarnation: Option<String>,
    request_id: Option<String>,
) -> Response {
    submit_structured_prompt_handler_with_fence(
        state,
        id,
        text,
        expected_session_incarnation,
        None,
        true,
        request_id,
    )
    .await
}

pub(super) async fn submit_structured_prompt_handler_with_fence(
    state: Arc<ServeState>,
    id: String,
    text: String,
    expected_session_incarnation: Option<String>,
    notification_fence: Option<CoordinationNotificationFence>,
    include_history_turn_id: bool,
    request_id: Option<String>,
) -> Response {
    if text.trim().is_empty() {
        return status_json(
            StatusCode::BAD_REQUEST,
            "empty-prompt",
            "structured prompt text must not be blank",
        );
    }
    if text.len() > MAX_PROVIDER_PROMPT_BYTES {
        return status_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "prompt-too-large",
            "structured prompt exceeds the maximum supported size",
        );
    }
    if structured_prompt_has_unsafe_control(&text) {
        return status_json(
            StatusCode::BAD_REQUEST,
            "unsafe-prompt-control",
            "structured prompt contains an unsupported control character",
        );
    }
    let expected_session_incarnation = match expected_session_incarnation.as_deref() {
        Some(value) if value.trim().is_empty() || value.len() > 128 => {
            return status_json(
                StatusCode::BAD_REQUEST,
                "invalid-session-incarnation",
                "expected_session_incarnation must be a nonblank identifier of at most 128 bytes",
            );
        }
        value => value,
    };

    let record =
        match load_structured_prompt_record_locked(&state, &id, expected_session_incarnation).await
        {
            Ok(record) => record,
            Err(response) => return response,
        };
    if crate::agy::is_ours(&record) {
        return envelope_err(crate::agy::send_unsupported());
    }
    let Some(launch_id) = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.clone())
    else {
        return status_json(
            StatusCode::CONFLICT,
            "structured-prompt-unsupported",
            "this session does not provide structured prompt submission",
        );
    };
    // Coordination notifications are fenced against the Codex app-server's own
    // turn state, so a fenced request stays Codex-only until that fence has a
    // Claude equivalent.
    if notification_fence.is_none() && crate::claude_structured_prompt_supported(&record) {
        // Only this branch pastes the prompt into the pane, so only this branch
        // carries the blocked-input hazard. The Codex branch below submits over
        // the app-server control channel and never touches the terminal, which
        // is why it is not refused here — the daemon's own in-turn coordination
        // checkpoint deliberately delivers to a `NeedsInput` Codex session over
        // that same channel. This is an early reject only; the authoritative
        // check lives inside `deliver_claude_structured_prompt_locked`, under
        // the record lock that also fences the write.
        if let Err(err) = crate::activity::refuse_if_blocked(
            &state.context,
            &record,
            "answer approvals with permission answer, then resubmit the prompt",
        ) {
            return envelope_err(err);
        }
        return match expected_session_incarnation.zip(request_id.as_deref()) {
            Some(keyed) => {
                submit_claude_structured_prompt_keyed(
                    &state,
                    &record,
                    &launch_id,
                    expected_session_incarnation,
                    &text,
                    CLAUDE_STRUCTURED_PROMPT_ACK_WAIT,
                    Some(keyed),
                )
                .await
            }
            None => {
                submit_claude_structured_prompt(
                    &state,
                    &record,
                    &launch_id,
                    expected_session_incarnation,
                    &text,
                    CLAUDE_STRUCTURED_PROMPT_ACK_WAIT,
                )
                .await
            }
        };
    }
    if !codex_app_server::runtime_is_supported(&record) {
        return status_json(
            StatusCode::CONFLICT,
            "structured-prompt-unsupported",
            "this session does not provide structured prompt submission",
        );
    }

    let handle = match wait_for_structured_prompt_control(
        &state,
        &id,
        &launch_id,
        expected_session_incarnation,
        STRUCTURED_PROMPT_CONTROL_WAIT,
    )
    .await
    {
        Ok(handle) => handle,
        Err(response) => return response,
    };

    match submit_structured_prompt_locked(
        &state,
        &record.id,
        &launch_id,
        StructuredPromptGuards {
            expected_session_incarnation,
            notification: notification_fence,
            request_id: request_id.as_deref(),
            ..Default::default()
        },
        &handle,
        &text,
    )
    .await
    {
        Ok(accepted) => {
            let mut data = json!({
                "machine": state.machine,
                "submitted": true,
                "delivery_proof": prompt_receipts::DeliveryProof::NativeAck,
                "session_incarnation": accepted.session_incarnation,
            });
            if include_history_turn_id && let Some(history_turn_id) = accepted.history_turn_id {
                data["history_turn_id"] = json!(history_turn_id);
                if let Some(history_session_id) = accepted.history_session_id {
                    data["history_session_id"] = json!(history_session_id);
                }
            }
            envelope_ok(data)
        }
        Err(response) => response,
    }
}
