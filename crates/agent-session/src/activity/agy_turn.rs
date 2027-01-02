//! Metadata-only agy turn evidence reported by the managed ACP bridge.
//!
//! The bridge correlates one `session/prompt` request with its terminal
//! response and counts the bridge's permission denials for that request. Only
//! the count, opaque attention keys and fixed reasons enter activity.

use super::*;

/// The largest denial count the view reports. Larger counts saturate.
pub(crate) const MAX_DENIALS: u32 = 9_999;
pub(crate) const LOGIN_EXPIRED_REASON: &str = "agy_login_expired";
const QUOTA_REASON: &str = "usage_exhausted";

#[derive(Clone, Copy)]
pub(crate) enum FailureCause {
    LoginExpired,
    QuotaExhausted {
        /// Epoch seconds, when agy names a reset.
        resets_at: Option<i64>,
    },
}

impl FailureCause {
    fn reason(self) -> &'static str {
        match self {
            Self::LoginExpired => LOGIN_EXPIRED_REASON,
            Self::QuotaExhausted { .. } => QUOTA_REASON,
        }
    }
}

/// Why a matched expiry did not open the one continuation.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ContinuationRefusal {
    /// The bounded wait ended without a strictly newer usable login.
    NoNewerLogin,
    /// A command on the worker lacks a correlated process exit.
    UnconfirmedCommand,
}

impl ContinuationRefusal {
    fn value(self) -> &'static str {
        match self {
            Self::NoNewerLogin => "no_newer_login",
            Self::UnconfirmedCommand => "unconfirmed_command",
        }
    }
}

const STOP_REASONS: [&str; 5] = [
    "end_turn",
    "cancelled",
    "refusal",
    "max_tokens",
    "max_turn_requests",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgyTurn {
    pub(crate) restricted_denial_count: u32,
    /// Set on the terminal event only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stop_reason: Option<String>,
    /// Set on the failed turn when automatic continuation did not happen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) continuation_refused: Option<ContinuationRefusal>,
    /// Set on a turn that failed on the quota, when agy names a reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) usage_resets_at: Option<String>,
}

pub(super) fn validate(event: &TurnEvent) -> Result<(), CliError> {
    let Some(turn) = event.agy_turn.as_ref() else {
        return Ok(());
    };
    let terminal = matches!(
        event.kind,
        TurnEventKind::TurnCompleted | TurnEventKind::TurnFailed
    );
    let valid = event.provider == AgentKind::Agy.as_str()
        && turn.restricted_denial_count <= MAX_DENIALS
        && match turn.stop_reason.as_deref() {
            Some(reason) => terminal && STOP_REASONS.contains(&reason),
            None => true,
        }
        && match turn.continuation_refused {
            Some(_) => matches!(event.kind, TurnEventKind::TurnFailed),
            None => true,
        }
        && match turn.usage_resets_at.as_deref() {
            Some(at) => {
                event.failure_reason.as_deref() == Some(QUOTA_REASON)
                    && at.parse::<jiff::Timestamp>().is_ok()
            }
            None => true,
        };
    if valid {
        Ok(())
    } else {
        Err(CliError::data(
            "activity-agy-turn-invalid",
            "agy turn evidence is only valid for agy with a bounded count and a fixed stop reason",
            None,
        ))
    }
}

/// Mirror the denial count onto the open turn.
pub(super) fn project(document: &mut ActivityDocument, event: &TurnEvent) {
    if let (Some(turn), Some(current)) = (
        event.agy_turn.as_ref(),
        document.state.current_turn.as_mut(),
    ) {
        current.extra.insert(
            "restricted_denial_count".into(),
            json!(turn.restricted_denial_count),
        );
    }
}

/// Retain the count and stop reason on the closed turn. A cancelled prompt is
/// an interrupted turn, distinct from a normal completion.
pub(super) fn finish(document: &mut ActivityDocument, event: &TurnEvent) {
    let (Some(turn), Some(last)) = (event.agy_turn.as_ref(), document.state.last_turn.as_mut())
    else {
        return;
    };
    last.extra.insert(
        "restricted_denial_count".into(),
        json!(turn.restricted_denial_count),
    );
    if let Some(reason) = turn.stop_reason.as_deref() {
        last.extra.insert("stop_reason".into(), json!(reason));
        if reason == "cancelled" {
            last.outcome = "interrupted".to_string();
        }
    }
    if let Some(refusal) = turn.continuation_refused {
        last.extra
            .insert("continuation_refused".into(), json!(refusal.value()));
    }
    if let Some(at) = turn.usage_resets_at.as_deref() {
        last.extra.insert("usage_resets_at".into(), json!(at));
    }
}

/// How long a refusal reason waits for the activity lock.
const REFUSAL_LOCK_TIMEOUT: Duration = Duration::from_secs(1);

/// Add why nothing continued to the recorded failed turn of `request`. No
/// turn changed, so this is not an event. Returns false and writes nothing
/// when that turn is no longer the last one or another turn has started.
pub(crate) fn note_refusal(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    request: u64,
    refusal: ContinuationRefusal,
) -> Result<bool, CliError> {
    let turn = normalize_provider_identifier(
        runtime_id,
        AgentKind::Agy,
        "turn",
        &format!("agy-{request}"),
    )?;
    let dir = session_dir(context, id);
    let _lock = acquire_lock_with_timeout(&dir, REFUSAL_LOCK_TIMEOUT)?;
    let path = dir.join(ACTIVITY_FILE);
    let mut document = read_document(&path)?;
    if document.runtime_id != runtime_id || document.state.current_turn.is_some() {
        return Ok(false);
    }
    let Some(last) = document
        .state
        .last_turn
        .as_mut()
        .filter(|last| last.provider_turn_id.as_deref() == Some(turn.as_str()))
    else {
        return Ok(false);
    };
    last.extra
        .insert("continuation_refused".into(), json!(refusal.value()));
    write_document(&path, &mut document)?;
    Ok(true)
}

/// One bridge observation, correlated by prompt request and bridge sequence.
#[derive(Clone)]
pub(crate) struct Observation {
    pub(crate) request: u64,
    pub(crate) sequence: u64,
    /// Bridge sequence at which the question became pending.
    pub(crate) question: Option<u64>,
    pub(crate) kind: TurnEventKind,
    pub(crate) turn: AgyTurn,
    pub(crate) failure: Option<FailureCause>,
}

/// Report one correlated bridge observation for the bound conversation.
pub(crate) fn ingest(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    conversation: &str,
    observation: Observation,
) -> Result<(), CliError> {
    let Observation {
        request,
        sequence,
        question,
        kind,
        turn,
        failure,
    } = observation;
    let terminal = turn.stop_reason.as_deref();
    let failure_reason = match (&kind, terminal) {
        (TurnEventKind::TurnFailed, Some("max_tokens")) => Some("max_output_tokens"),
        (TurnEventKind::TurnFailed, _) => Some(failure.map_or("unknown", FailureCause::reason)),
        _ => None,
    };
    let confidence = if terminal.is_some() {
        Confidence::Authoritative
    } else {
        Confidence::Observed
    };
    let attention_id = question
        .map(|key| {
            projected_provider_identifier(runtime_id, AgentKind::Agy, "attention", &key.to_string())
        })
        .transpose()?;
    let attention_kind =
        (kind == TurnEventKind::AttentionRequested).then(|| "clarification".into());
    ingest_event_retry(
        context,
        id,
        TurnEvent {
            schema_version: TURN_EVENT_VERSION.to_string(),
            event_id: format!("agy:{conversation}:{request}:{sequence}"),
            runtime_id: runtime_id.to_string(),
            provider: AgentKind::Agy.as_str().to_string(),
            provider_session_id: Some(conversation.to_string()),
            provider_turn_id: Some(format!("agy-{request}")),
            kind,
            completion_candidate: false,
            completion_candidate_reason: None,
            failure_reason: failure_reason.map(String::from),
            attention_id,
            attention_kind,
            attention_correlation_ambiguous: false,
            attention_correlation_exact: question.is_some(),
            agy_turn: Some(turn),
            tool_call: None,
            confidence,
            source_kind: SourceKind::ProviderHook,
            provider_time: None,
        },
    )
    .map(|_| ())
}
