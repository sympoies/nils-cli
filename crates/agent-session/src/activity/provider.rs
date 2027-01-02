use super::*;
use crate::codex_app_server::{StructuredFailureKind, interrupt::Outcome};

// Codex passes its whole completion JSON, including conversation content that
// grows with the session, as one notify argument. The raw cap only bounds the
// parse; the extracted metadata is still held to MAX_EVENT_BYTES.
const MAX_PROVIDER_NOTIFICATION_RAW_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn normalize_provider_hook(
    agent: AgentKind,
    event_override: Option<&str>,
    runtime_id: &str,
    raw: &Value,
) -> Result<Option<TurnEvent>, CliError> {
    let event_name = event_override
        .or_else(|| raw.get("hook_event_name").and_then(Value::as_str))
        .or_else(|| raw.get("event").and_then(Value::as_str));
    let Some(event_name) = event_name else {
        return Ok(None);
    };
    // Claude Code tags a hook fired inside a subagent with `agent_id` and never
    // tags the main thread. A subagent's API failure does not end the main turn.
    if agent == AgentKind::Claude && event_name == "StopFailure" && raw.get("agent_id").is_some() {
        return Ok(None);
    }
    let notification = raw.get("notification_type").and_then(Value::as_str);
    let tool_name = raw.get("tool_name").and_then(Value::as_str);
    if agent == AgentKind::Claude
        && event_name == "PermissionRequest"
        && tool_name == Some("AskUserQuestion")
    {
        return Ok(None);
    }
    let exact_clarification = agent == AgentKind::Claude
        && tool_name == Some("AskUserQuestion")
        && matches!(
            event_name,
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        );
    let claude_elicitation =
        agent == AgentKind::Claude && matches!(event_name, "Elicitation" | "ElicitationResult");
    let elicitation_id = claude_elicitation
        .then(|| optional_hook_string(raw, "elicitation_id"))
        .transpose()?
        .flatten();
    if event_name == "ElicitationResult" && elicitation_id.is_none() {
        return Ok(None);
    }
    let exact_elicitation = claude_elicitation && elicitation_id.is_some();
    let (kind, attention_kind, confidence) = match (agent, event_name, notification) {
        (AgentKind::Codex, "UserPromptSubmit", _) => {
            (TurnEventKind::TurnStarted, None, Confidence::Observed)
        }
        (AgentKind::Codex, "PermissionRequest", _) => (
            TurnEventKind::AttentionRequested,
            Some("approval"),
            Confidence::Observed,
        ),
        (AgentKind::Codex, "PostToolUse", _) => {
            (TurnEventKind::Progress, None, Confidence::Observed)
        }
        (AgentKind::Codex, "Stop", _) => (TurnEventKind::StopObserved, None, Confidence::Observed),
        (AgentKind::Claude, "UserPromptSubmit", _) => {
            (TurnEventKind::TurnStarted, None, Confidence::Observed)
        }
        (AgentKind::Claude, "PreToolUse", _) if exact_clarification => (
            TurnEventKind::AttentionRequested,
            Some("clarification"),
            Confidence::Observed,
        ),
        (AgentKind::Claude, "PreToolUse", _) => {
            (TurnEventKind::Progress, None, Confidence::Observed)
        }
        (AgentKind::Claude, "PostToolUse", _) if exact_clarification => {
            (TurnEventKind::AttentionCleared, None, Confidence::Observed)
        }
        (AgentKind::Claude, "PostToolUseFailure", _) if exact_clarification => {
            (TurnEventKind::AttentionCleared, None, Confidence::Observed)
        }
        (AgentKind::Claude, "Elicitation", _) => (
            TurnEventKind::AttentionRequested,
            Some(if raw.get("mode").and_then(Value::as_str) == Some("url") {
                "authentication"
            } else {
                "clarification"
            }),
            Confidence::Observed,
        ),
        (AgentKind::Claude, "ElicitationResult", _) if exact_elicitation => {
            (TurnEventKind::AttentionCleared, None, Confidence::Observed)
        }
        (AgentKind::Claude, "PermissionRequest", _)
        | (AgentKind::Claude, "Notification", Some("permission_prompt")) => (
            TurnEventKind::AttentionRequested,
            Some("approval"),
            Confidence::Observed,
        ),
        (AgentKind::Claude, "Notification", Some("agent_needs_input")) => (
            TurnEventKind::AttentionRequested,
            Some("other"),
            Confidence::Observed,
        ),
        (AgentKind::Claude, "PostToolUse" | "PostToolUseFailure" | "PermissionDenied", _) => {
            (TurnEventKind::Progress, None, Confidence::Observed)
        }
        (AgentKind::Claude, "Stop" | "Interrupt", _) => {
            (TurnEventKind::StopObserved, None, Confidence::Observed)
        }
        (AgentKind::Claude, "StopFailure", _) => {
            (TurnEventKind::TurnFailed, None, Confidence::Authoritative)
        }
        (AgentKind::Claude, "Notification", Some("idle_prompt")) => {
            (TurnEventKind::TurnCompleted, None, Confidence::Observed)
        }
        (AgentKind::Dsh, "pre_llm_call", _) => {
            (TurnEventKind::TurnStarted, None, Confidence::Observed)
        }
        (AgentKind::Dsh, "post_llm_call", _) => (
            TurnEventKind::TurnCompleted,
            None,
            Confidence::Authoritative,
        ),
        _ => return Ok(None),
    };
    let failure_reason = (agent == AgentKind::Claude && event_name == "StopFailure")
        .then(|| {
            raw.get("error").and_then(Value::as_str).map(|error| {
                agent_hook::claude_failure::normalize(
                    Some(error),
                    raw.get("last_assistant_message").and_then(Value::as_str),
                )
                .into()
            })
        })
        .flatten();
    let mut provider_session = optional_hook_string(raw, "session_id")?;
    if provider_session.is_none() {
        provider_session = optional_hook_string(raw, "session_key")?;
    }
    let provider_session_id = provider_session
        .map(|value| projected_provider_identifier(runtime_id, agent, "session", value))
        .transpose()?;
    let provider_turn = optional_hook_string(raw, "turn_id")?.or(if agent == AgentKind::Claude {
        optional_hook_string(raw, "prompt_id")?
    } else {
        None
    });
    let provider_turn_id = provider_turn
        .map(|value| projected_provider_identifier(runtime_id, agent, "turn", value))
        .transpose()?;
    let (exact_attention_id, attention_correlation_ambiguous) = if exact_clarification {
        (
            raw.get("tool_use_id")
                .and_then(Value::as_str)
                .map(|value| projected_provider_identifier(runtime_id, agent, "attention", value))
                .transpose()?,
            false,
        )
    } else if exact_elicitation {
        (
            elicitation_id
                .map(|value| projected_provider_identifier(runtime_id, agent, "attention", value))
                .transpose()?,
            false,
        )
    } else {
        (None, false)
    };
    if exact_clarification && exact_attention_id.is_none() {
        return Err(CliError::data(
            "provider-hook-correlation-missing",
            "recognized AskUserQuestion hook event is missing tool_use_id",
            None,
        ));
    }
    let attention_id = match kind {
        TurnEventKind::AttentionRequested if exact_clarification || exact_elicitation => {
            exact_attention_id
        }
        TurnEventKind::AttentionRequested => Some(uuid::Uuid::new_v4().to_string()),
        TurnEventKind::AttentionCleared => exact_attention_id,
        _ => None,
    };
    let completion_candidate_reason = (agent == AgentKind::Claude)
        .then(|| agent_hook::stop_completion::classify(event_name, raw.as_object()?))
        .flatten();
    let event_id = uuid::Uuid::new_v4().to_string();
    Ok(Some(TurnEvent {
        schema_version: TURN_EVENT_VERSION.to_string(),
        event_id,
        runtime_id: runtime_id.to_string(),
        provider: agent.as_str().to_string(),
        provider_session_id,
        provider_turn_id,
        kind,
        failure_reason,
        attention_id,
        attention_kind: attention_kind.map(str::to_string),
        attention_correlation_ambiguous,
        attention_correlation_exact: exact_clarification || exact_elicitation,
        agy_turn: None,
        tool_call: (agent == AgentKind::Claude && !exact_clarification)
            .then(|| raw.as_object())
            .flatten()
            .and_then(|fields| agent_hook::tool_call::evidence(runtime_id, event_name, fields)),
        completion_candidate: completion_candidate_reason
            .is_some_and(|reason| reason.is_candidate()),
        completion_candidate_reason,
        confidence,
        source_kind: SourceKind::ProviderHook,
        provider_time: None,
    }))
}

pub(super) fn normalize_provider_notification(
    agent: AgentKind,
    runtime_id: &str,
    raw: &Value,
) -> Result<Option<TurnEvent>, CliError> {
    if agent != AgentKind::Codex
        || raw.get("type").and_then(Value::as_str) != Some("agent-turn-complete")
    {
        return Ok(None);
    }
    let provider_session_id = raw
        .get("thread-id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::data(
                "provider-notification-session-id-missing",
                "Codex completion notification is missing thread-id",
                None,
            )
        })
        .and_then(|value| projected_provider_identifier(runtime_id, agent, "session", value))?;
    let provider_turn_id = raw
        .get("turn-id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::data(
                "provider-notification-turn-id-missing",
                "Codex completion notification is missing turn-id",
                None,
            )
        })
        .and_then(|value| projected_provider_identifier(runtime_id, agent, "turn", value))?;
    Ok(Some(TurnEvent {
        schema_version: TURN_EVENT_VERSION.to_string(),
        event_id: uuid::Uuid::new_v4().to_string(),
        runtime_id: runtime_id.to_string(),
        provider: agent.as_str().to_string(),
        provider_session_id: Some(provider_session_id),
        provider_turn_id: Some(provider_turn_id),
        kind: TurnEventKind::TurnCompleted,
        failure_reason: None,
        attention_id: None,
        attention_kind: None,
        attention_correlation_ambiguous: false,
        attention_correlation_exact: false,
        agy_turn: None,
        tool_call: None,
        completion_candidate: false,
        completion_candidate_reason: None,
        confidence: Confidence::Authoritative,
        source_kind: SourceKind::ProviderHook,
        provider_time: None,
    }))
}

/// Only the identity fields a completion needs; message content is skipped by
/// the parser instead of being retained.
#[derive(Default, Deserialize, Serialize)]
struct ProviderNotificationMetadata {
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    kind: Option<Value>,
    #[serde(rename = "thread-id", default, skip_serializing_if = "Option::is_none")]
    thread_id: Option<Value>,
    #[serde(rename = "turn-id", default, skip_serializing_if = "Option::is_none")]
    turn_id: Option<Value>,
}

pub(super) fn provider_notification_metadata(payload: &str) -> Result<Value, CliError> {
    let too_large = || {
        CliError::data(
            "provider-notification-too-large",
            "provider notification metadata exceeds the local metadata parser limit",
            None,
        )
    };
    if payload.len() > MAX_PROVIDER_NOTIFICATION_RAW_BYTES {
        return Err(too_large());
    }
    let metadata = serde_json::from_str::<ProviderNotificationMetadata>(payload)
        .or_else(|_| {
            serde_json::from_str::<serde::de::IgnoredAny>(payload)
                .map(|_| ProviderNotificationMetadata::default())
        })
        .map_err(|_| {
            CliError::data(
                "provider-notification-invalid",
                "provider notification payload is not valid JSON",
                None,
            )
        })?;
    let raw = serde_json::to_value(metadata).map_err(|_| too_large())?;
    if raw.to_string().len() as u64 > MAX_EVENT_BYTES {
        return Err(too_large());
    }
    Ok(raw)
}

/// A successful app-server `turn/completed` is the same authoritative evidence
/// as the notify completion; the shared reducer binds it to the open turn and
/// de-duplicates it against notify.
pub(crate) fn ingest_codex_app_server_completion(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    thread_id: &str,
    turn_id: &str,
) -> Result<ActivityResult, CliError> {
    let event = codex_terminal_event(runtime_id, thread_id, turn_id, Outcome::Completed, None)?;
    ingest_event_retry_with_admission(context, id, event, EventAdmission::CodexProtocol)
}

pub(crate) fn ingest_codex_app_server_failure_with_kind(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    thread_id: &str,
    turn_id: &str,
    failure_kind: StructuredFailureKind,
) -> Result<ActivityResult, CliError> {
    let event = codex_terminal_event(
        runtime_id,
        thread_id,
        turn_id,
        Outcome::Failed,
        Some(failure_kind),
    )?;
    ingest_event_retry_with_admission(context, id, event, EventAdmission::CodexProtocol)
}

pub(crate) fn ingest_codex_interrupt(
    context: &CliContext,
    record: &SessionRecord,
    thread_id: &str,
    turn_id: &str,
    outcome: Outcome,
    failure: Option<StructuredFailureKind>,
) -> Result<ActivityResult, CliError> {
    let runtime = record.runtime.as_ref().ok_or_else(|| {
        CliError::data(
            "runtime-id-missing",
            "Codex interrupt requires a managed runtime",
            None,
        )
    })?;
    let event = codex_terminal_event(&runtime.launch_id, thread_id, turn_id, outcome, failure)?;
    ingest_event_retry_with_admission(
        context,
        &record.id,
        event,
        EventAdmission::CodexInterrupt {
            generation: runtime.generation,
            interrupted: matches!(outcome, Outcome::Interrupted),
        },
    )
}

pub(super) fn interrupt_matches(document: &ActivityDocument, event: &TurnEvent) -> bool {
    document.provider_session_id == event.provider_session_id
        // Progress may name a newer turn even when its start hook was missed.
        && document.last_provider_event_turn_id.as_ref().is_none_or(|id| Some(id) == event.provider_turn_id.as_ref())
        && document.pending_attention.is_empty()
        && document.overflow_attention.is_none()
        && document.state.current_turn.as_ref().is_some_and(|current| {
            current.attention.is_none() && current.provider_turn_id == event.provider_turn_id
        })
}

fn codex_terminal_event(
    runtime_id: &str,
    thread_id: &str,
    turn_id: &str,
    outcome: Outcome,
    failure: Option<StructuredFailureKind>,
) -> Result<TurnEvent, CliError> {
    let provider_session_id =
        projected_provider_identifier(runtime_id, AgentKind::Codex, "session", thread_id)?;
    let provider_turn_id =
        projected_provider_identifier(runtime_id, AgentKind::Codex, "turn", turn_id)?;
    let label = match outcome {
        Outcome::Completed => "completed",
        Outcome::Interrupted => "interrupted",
        Outcome::Failed => "failure",
        Outcome::NoActiveTurn => unreachable!("idle alone is not a turn outcome"),
    };
    Ok(TurnEvent {
        schema_version: if failure == Some(StructuredFailureKind::ProviderCapacity) {
            CODEX_PROTOCOL_TURN_EVENT_VERSION.to_string()
        } else {
            TURN_EVENT_VERSION.to_string()
        },
        event_id: format!("codex-app-server-{label}:{provider_turn_id}"),
        runtime_id: runtime_id.to_string(),
        provider: AgentKind::Codex.as_str().to_string(),
        provider_session_id: Some(provider_session_id),
        provider_turn_id: Some(provider_turn_id),
        kind: if matches!(outcome, Outcome::Failed) {
            TurnEventKind::TurnFailed
        } else {
            TurnEventKind::TurnCompleted
        },
        failure_reason: failure.map(|kind| kind.activity_reason().to_string()),
        attention_id: None,
        attention_kind: None,
        attention_correlation_ambiguous: false,
        attention_correlation_exact: false,
        agy_turn: None,
        tool_call: None,
        completion_candidate: false,
        completion_candidate_reason: None,
        confidence: Confidence::Authoritative,
        source_kind: SourceKind::ProviderHook,
        provider_time: None,
    })
}

/// Project a resumed Codex thread's live turn start into the activity fence.
pub(crate) fn ingest_codex_app_server_start(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    thread_id: &str,
    turn_id: &str,
) -> Result<ActivityResult, CliError> {
    let provider_session_id =
        projected_provider_identifier(runtime_id, AgentKind::Codex, "session", thread_id)?;
    let provider_turn_id =
        projected_provider_identifier(runtime_id, AgentKind::Codex, "turn", turn_id)?;
    ingest_event_retry_with_admission(
        context,
        id,
        TurnEvent {
            schema_version: TURN_EVENT_VERSION.to_string(),
            event_id: format!("codex-app-server-started:{provider_turn_id}"),
            runtime_id: runtime_id.to_string(),
            provider: AgentKind::Codex.as_str().to_string(),
            provider_session_id: Some(provider_session_id),
            provider_turn_id: Some(provider_turn_id),
            kind: TurnEventKind::TurnStarted,
            failure_reason: None,
            attention_id: None,
            attention_kind: None,
            attention_correlation_ambiguous: false,
            attention_correlation_exact: false,
            agy_turn: None,
            tool_call: None,
            completion_candidate: false,
            completion_candidate_reason: None,
            confidence: Confidence::Authoritative,
            source_kind: SourceKind::ProviderHook,
            provider_time: None,
        },
        EventAdmission::CodexProtocol,
    )
}

pub(super) fn arm_auto_resume_from_event(
    context: &CliContext,
    record: &SessionRecord,
    event: &TurnEvent,
    state: &TurnState,
    received_at: &str,
) -> Result<(), CliError> {
    if event.kind == TurnEventKind::TurnCompleted
        && event.confidence == Confidence::Authoritative
        && matches!(event.source_kind, SourceKind::ProviderHook)
        && event.provider == AgentKind::Codex.as_str()
        && state.current_turn.is_none()
        && state.last_turn.as_ref().is_some_and(|turn| {
            turn.outcome == "completed"
                && event
                    .provider_turn_id
                    .as_ref()
                    .is_some_and(|turn_id| turn.provider_turn_id.as_ref() == Some(turn_id))
        })
    {
        crate::auto_resume::complete_provider_capacity_recovery(
            context,
            &record.id,
            state.revision,
            received_at,
        )?;
        return Ok(());
    }
    if event.kind != TurnEventKind::TurnFailed
        || event.confidence != Confidence::Authoritative
        || !matches!(event.source_kind, SourceKind::ProviderHook)
    {
        return Ok(());
    }
    let blocked_turn_id = event
        .provider_turn_id
        .clone()
        .unwrap_or_else(|| event.event_id.clone());
    match event.failure_reason.as_deref() {
        Some("usage_exhausted") => {
            crate::auto_resume::arm_usage_exhaustion(
                context,
                &record.id,
                blocked_turn_id,
                state.revision,
                received_at,
            )?;
        }
        Some("provider_capacity")
            if event.schema_version == CODEX_PROTOCOL_TURN_EVENT_VERSION
                && event.provider == AgentKind::Codex.as_str() =>
        {
            crate::auto_resume::arm_provider_capacity(
                context,
                &record.id,
                record
                    .runtime
                    .as_ref()
                    .map(|runtime| runtime.launch_id.as_str())
                    .unwrap_or(""),
                &crate::codex_account::binding_snapshot(record),
                blocked_turn_id,
                state.revision,
                received_at,
            )?;
        }
        _ => {}
    }
    Ok(())
}
