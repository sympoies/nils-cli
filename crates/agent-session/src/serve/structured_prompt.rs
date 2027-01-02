use super::*;
use crate::codex_app_server::prompt_submit::{PromptSubmissionFailure, image_input};
use crate::prompt_delivery::{compaction, provider_event};
use agent_memory::capture::Origin;

#[path = "interrupt.rs"]
mod interrupt;

/// Reject malformed labels with a value-free error after authenticating the
/// request, including on a keyed retry before a receipt is claimed.
#[derive(Debug, Deserialize)]
#[serde(from = "Value")]
pub(super) struct ConsoleOrigin(Option<Origin>);

impl Default for ConsoleOrigin {
    fn default() -> Self {
        Self(Some(Origin::Console))
    }
}

impl From<Value> for ConsoleOrigin {
    fn from(value: Value) -> Self {
        Self(match value {
            Value::String(msg_id)
                if (1..=19).contains(&msg_id.len())
                    && !msg_id.starts_with('0')
                    && msg_id.bytes().all(|b| b.is_ascii_digit()) =>
            {
                Some(Origin::Telegram { msg_id })
            }
            _ => None,
        })
    }
}

impl ConsoleOrigin {
    pub(super) fn get(&self) -> Result<Origin, CliError> {
        self.0.clone().ok_or_else(|| CliError::usage(
            "invalid-telegram-message-id",
            "telegram_message_id must be a positive decimal string of at most 19 digits without leading zeros",
            None,
        ))
    }
}

#[derive(Debug, Deserialize)]
struct StructuredPromptBody {
    #[serde(default)]
    telegram_message_id: ConsoleOrigin,
    text: String,
    expected_session_incarnation: Option<String>,
}

async fn structured_prompt_handler(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    Json(body): Json<StructuredPromptBody>,
) -> Response {
    if let Some(resp) = deny_unauthorized(&state, &headers) {
        return resp;
    }
    let origin = match body.telegram_message_id.get() {
        Ok(origin) => origin,
        Err(error) => return envelope_err(error),
    };
    submit_structured_prompt_handler(
        state,
        id,
        body.text,
        StructuredPromptGuards {
            expected_session_incarnation: body.expected_session_incarnation.as_deref(),
            ..Default::default()
        },
        origin,
        false,
    )
    .await
}

pub(super) fn routes() -> Router<Arc<ServeState>> {
    Router::new()
        .route(
            "/sessions/{id}/draft-clear/v1",
            post(prompt_receipts::draft_clear::submit),
        )
        .route("/sessions/{id}/prompt", post(structured_prompt_handler))
        .route(
            "/sessions/{id}/shell/v1",
            post(prompt_receipts::shell::submit),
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
    pub(super) require_unblocked: bool,
    pub(super) expected_binding: Option<(&'a str, u64)>,
    pub(super) notification: Option<CoordinationNotificationFence>,
    pub(super) request_id: Option<&'a str>,
    pub(super) origin: Option<Origin>,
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
    let origin = guards.origin;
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
            if guards.require_unblocked {
                crate::activity::refuse_if_blocked(
                    &lock_context,
                    &current,
                    "resolve the approval or question, then retry with a fresh request ID",
                )?;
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
                if eligible
                    && let Some(condition) =
                        quiescence.codex_notification_block(&lock_context, false)
                {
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
            crate::send::input_origin::record_with_origin(
                &lock_context,
                &current,
                &prompt,
                injection_kind,
                origin.as_ref(),
            )?;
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
    let result = if guards.require_unblocked {
        handle
            .submit_prompt_with_admission(
                text,
                client_message_id.as_deref(),
                input,
                Some(record_lock),
            )
            .await
    } else {
        handle
            .submit_prompt(text, client_message_id.as_deref(), input)
            .await
    };
    match result {
        Ok(history_turn_id) => Ok(StructuredPromptAcceptance {
            session_incarnation,
            history_turn_id: Some(history_turn_id),
            history_session_id,
        }),
        Err(PromptSubmissionFailure::NotDispatched) if guards.require_unblocked => {
            Err(status_json(
                StatusCode::CONFLICT,
                "structured-prompt-unavailable",
                "structured prompt control did not start the write",
            ))
        }
        Err(error) => {
            let exited = !guards.require_unblocked
                && matches!(error, PromptSubmissionFailure::AcknowledgementUnknown)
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
    }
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
#[cfg(test)]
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
        (None, Origin::Console),
    )
    .await
}

/// A keyed attempt records its wait durably before the paste.
pub(super) async fn submit_claude_structured_prompt_keyed(
    state: &Arc<ServeState>,
    record: &SessionRecord,
    launch_id: &str,
    expected_session_incarnation: Option<&str>,
    text: &str,
    acknowledgement_wait: Duration,
    (keyed, origin): (Option<(&str, &str)>, Origin),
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
        let origin = origin.clone();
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
                Some((request_id.as_deref(), &origin)),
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
    let shell_key = request_id.filter(|_| delivery.acknowledgement_text.starts_with('!'));
    let ack = if let Some(key) = shell_key {
        if prompt_receipts::wait_for_shell_input(
            &state.context,
            &record.id,
            &delivery.session_incarnation,
            key,
            acknowledgement_wait,
        )
        .await
        {
            confirm_claude_stranded(state, record, delivery.stranded_evidence).await;
            return envelope_ok(json!({
                "machine": state.machine,
                "submitted": true,
                "delivery_proof": prompt_receipts::DeliveryProof::TranscriptMatch,
                "session_incarnation": delivery.session_incarnation,
            }));
        }
        Ok(claude_prompt_ack::ClaudePromptAck::Unknown)
    } else {
        claude_prompt_ack::await_claude_prompt_ack(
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
    };
    match ack {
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
            } else if let Some(input) = delivery.stranded_evidence.clone() {
                let context = state.context.clone();
                let record = record.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    prompt_receipts::evidence::remember_unkeyed_queue(&context, &record, &input)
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
    guards: StructuredPromptGuards<'_>,
    origin: Origin,
    include_history_turn_id: bool,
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
    let expected_session_incarnation = match guards.expected_session_incarnation {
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
    if let Some(runtime) = crate::structured_runtime::for_record(&record) {
        return envelope_err(runtime.unsupported_send());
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
    if crate::claude_structured_prompt_supported(&record) {
        // Pane delivery always checks attention here and again under lock.
        // Native Codex replies opt in at locked admission so coordination
        // checkpoints can still reach a session waiting for input.
        if let Err(err) = crate::activity::refuse_if_blocked(
            &state.context,
            &record,
            "answer approvals with permission answer, then resubmit the prompt",
        ) {
            return envelope_err(err);
        }
        return submit_claude_structured_prompt_keyed(
            &state,
            &record,
            &launch_id,
            expected_session_incarnation,
            &text,
            CLAUDE_STRUCTURED_PROMPT_ACK_WAIT,
            (expected_session_incarnation.zip(guards.request_id), origin),
        )
        .await;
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
            origin: Some(origin),
            ..guards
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
