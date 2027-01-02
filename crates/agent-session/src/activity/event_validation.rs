use super::*;
use jiff::ZonedDateTime;

impl EventAdmission {
    pub(super) fn is_codex_protocol(self) -> bool {
        matches!(self, Self::CodexProtocol | Self::CodexInterrupt { .. })
    }
}

pub(super) fn validate_event(event: &TurnEvent, admission: EventAdmission) -> Result<(), CliError> {
    agy_turn::validate(event)?;
    if let Some(reason) = event.completion_candidate_reason
        && (event.provider != "claude"
            || event.kind != TurnEventKind::StopObserved
            || event.source_kind != SourceKind::ProviderHook
            || event.confidence != Confidence::Observed
            || event.completion_candidate != reason.is_candidate())
    {
        return Err(CliError::data(
            "activity-completion-candidate-invalid",
            "completion reason requires a consistent observed Claude Stop",
            None,
        ));
    }
    if event.completion_candidate
        && !(event.provider == "claude"
            && event.kind == TurnEventKind::StopObserved
            && event.source_kind == SourceKind::ProviderHook
            && event.confidence == Confidence::Observed)
    {
        return Err(CliError::data(
            "activity-completion-candidate-invalid",
            "completion candidates require an observed Claude provider Stop",
            None,
        ));
    }
    let schema_supported = event.schema_version == TURN_EVENT_VERSION
        || (admission.is_codex_protocol()
            && event.schema_version == CODEX_PROTOCOL_TURN_EVENT_VERSION);
    if !schema_supported {
        return Err(CliError::data(
            "unsupported-turn-event-version",
            format!(
                "unsupported turn event schema {}; expected {TURN_EVENT_VERSION}",
                event.schema_version
            ),
            None,
        ));
    }
    for (name, value) in [
        ("event_id", Some(event.event_id.as_str())),
        ("runtime_id", Some(event.runtime_id.as_str())),
        ("provider", Some(event.provider.as_str())),
        ("provider_session_id", event.provider_session_id.as_deref()),
        ("provider_turn_id", event.provider_turn_id.as_deref()),
        ("attention_id", event.attention_id.as_deref()),
    ] {
        if let Some(value) = value
            && (value.is_empty()
                || value.chars().count() > MAX_ID_CHARS
                || value.chars().any(char::is_control))
        {
            return Err(CliError::data(
                "activity-event-field-invalid",
                format!("activity event field {name} is empty, too long, or contains controls"),
                Some(json!({ "field": name })),
            ));
        }
    }
    // agy reports only through its bridge's correlated turn evidence.
    if !(matches!(event.provider.as_str(), "codex" | "claude" | "dsh")
        || (event.provider == "agy" && event.agy_turn.is_some()))
    {
        return Err(CliError::data(
            "activity-provider-unsupported",
            "activity event provider must be codex, claude, or dsh",
            None,
        ));
    }
    match event.kind {
        TurnEventKind::AttentionRequested => {
            if event.attention_id.is_none() || event.attention_kind.is_none() {
                return Err(CliError::data(
                    "activity-attention-invalid",
                    "attention_requested requires attention_id and attention_kind",
                    None,
                ));
            }
        }
        TurnEventKind::AttentionCleared if event.attention_id.is_none() => {
            return Err(CliError::data(
                "activity-attention-invalid",
                "attention_cleared requires a correlated attention_id",
                None,
            ));
        }
        _ => {}
    }
    if let Some(kind) = event.attention_kind.as_deref()
        && !matches!(
            kind,
            "approval" | "clarification" | "authentication" | "other"
        )
    {
        return Err(CliError::data(
            "activity-attention-kind-invalid",
            "attention kind must be approval, clarification, authentication, or other",
            None,
        ));
    }
    if let Some(call) = &event.tool_call {
        use agent_hook::tool_call::ToolCallPhase;
        let kind_matches = match call.phase {
            ToolCallPhase::Permission => {
                event.kind == TurnEventKind::AttentionRequested
                    && event.attention_kind.as_deref() == Some("approval")
            }
            ToolCallPhase::Started | ToolCallPhase::Finished => {
                event.kind == TurnEventKind::Progress
            }
        };
        let claude = event.provider == "claude" && call.is_well_formed();
        let command = event.provider == "codex"
            && admission.is_codex_protocol()
            && event.schema_version == CODEX_PROTOCOL_TURN_EVENT_VERSION
            && event.provider_session_id.is_some()
            && event.provider_turn_id.is_some()
            && call.phase != ToolCallPhase::Permission
            && !call.subagent
            && call.input_digest.is_none()
            && call.tool_name.is_none()
            && call
                .call_id
                .as_deref()
                .is_some_and(crate::codex_app_server::projected_identity_digest_is_valid);
        if !(claude || command) || event.source_kind != SourceKind::ProviderHook || !kind_matches {
            return Err(CliError::data(
                "activity-tool-call-invalid",
                "tool_call requires Claude hook evidence or a private Codex command item",
                None,
            ));
        }
    }
    if let Some(reason) = event.failure_reason.as_deref() {
        let reason_allowed = matches!(
            reason,
            "usage_exhausted"
                | "authentication"
                | "organization"
                | "billing"
                | "invalid_request"
                | "service"
                | "max_output_tokens"
                | "unknown"
        ) || (reason == "provider_capacity"
            && admission.is_codex_protocol()
            && event.schema_version == CODEX_PROTOCOL_TURN_EVENT_VERSION)
            || (reason == agent_hook::claude_failure::OAUTH_REVOKED_REASON
                && event.provider == "claude"
                && event.source_kind == SourceKind::ProviderHook)
            || (reason == agy_turn::LOGIN_EXPIRED_REASON
                && event.provider == "agy"
                && event.source_kind == SourceKind::ProviderHook
                && event
                    .agy_turn
                    .as_ref()
                    .and_then(|turn| turn.stop_reason.as_deref())
                    == Some("end_turn"));
        if event.kind != TurnEventKind::TurnFailed
            || event.confidence != Confidence::Authoritative
            || !reason_allowed
        {
            return Err(CliError::data(
                "activity-failure-reason-invalid",
                "failure_reason requires an authoritative turn_failed event and an allowlisted value",
                None,
            ));
        }
    }
    if let Some(provider_time) = event.provider_time.as_deref() {
        let parsed = provider_time.parse::<jiff::Timestamp>().map_err(|_| {
            CliError::data(
                "activity-provider-time-invalid",
                "provider_time must be a valid RFC 3339 timestamp",
                None,
            )
        })?;
        let skew = parsed
            .as_second()
            .saturating_sub(ZonedDateTime::now().timestamp().as_second())
            .unsigned_abs();
        if skew > 24 * 60 * 60 {
            return Err(CliError::data(
                "activity-provider-time-skewed",
                "provider_time is outside the accepted 24-hour skew window",
                None,
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn agy_login_expiry_reason_requires_correlated_provider_evidence() {
        let event = json!({
            "schema_version": TURN_EVENT_VERSION,
            "event_id": "fixture-expiry",
            "runtime_id": "fixture-runtime",
            "provider": "agy",
            "provider_session_id": "fixture-session",
            "provider_turn_id": "fixture-turn",
            "kind": "turn_failed",
            "failure_reason": "agy_login_expired",
            "confidence": "authoritative",
            "source_kind": "provider_hook",
            "agy_turn": { "restricted_denial_count": 0, "stop_reason": "end_turn" },
        });
        let validate = |event| {
            let event = serde_json::from_value(event).unwrap();
            validate_event(&event, EventAdmission::Generic)
                .err()
                .map(|error| error.code().to_string())
        };
        assert_eq!(validate(event.clone()), None);

        for (field, value) in [
            ("kind", json!("turn_completed")),
            ("confidence", json!("observed")),
            ("source_kind", json!("runtime")),
            (
                "agy_turn",
                json!({"restricted_denial_count": 0, "stop_reason": "max_tokens"}),
            ),
        ] {
            let mut invalid = event.clone();
            invalid[field] = value;
            assert_eq!(
                validate(invalid).as_deref(),
                Some("activity-failure-reason-invalid"),
                "{field}"
            );
        }
        let mut invalid = event;
        invalid["provider"] = json!("codex");
        invalid["agy_turn"] = Value::Null;
        assert_eq!(
            validate(invalid).as_deref(),
            Some("activity-failure-reason-invalid")
        );
    }
}
