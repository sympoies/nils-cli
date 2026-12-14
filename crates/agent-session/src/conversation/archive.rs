//! Thin call sites that feed the conversation archive (`agent-memory`) from
//! provider hook and notify payloads. The archive stores only the prompt and
//! the final answer. Every path here is fail-open: archive trouble never
//! changes what a hook or notify reports.

use agent_memory::{Archive, ArchiveConfig, Row, SessionContext, capture};
use serde::Deserialize;
use serde_json::Value;

use crate::cli::AgentKind;
use crate::session_model::ModelSettings;
use crate::{CliContext, CliError, load_session_record, short_hostname};

/// Parse a provider hook payload and record its prompt or final answer.
pub(crate) fn observe_hook_payload(
    context: &CliContext,
    id: &str,
    agent: AgentKind,
    event_override: Option<&str>,
    bytes: &[u8],
) -> Result<Value, CliError> {
    let raw: Value = serde_json::from_slice(bytes).map_err(|_| {
        CliError::data(
            "provider-hook-invalid",
            "provider hook payload is not valid JSON",
            None,
        )
    })?;
    let event = event_override
        .or_else(|| raw.get("hook_event_name").and_then(Value::as_str))
        .or_else(|| raw.get("event").and_then(Value::as_str));
    if let Some(event @ ("UserPromptSubmit" | "Stop" | "Interrupt")) = event {
        let rows = |ctx: &SessionContext, now| match agent {
            AgentKind::Claude => Some(capture::claude_hook(ctx, event, &raw, now)),
            AgentKind::Codex => Some(capture::codex_hook(ctx, event, &raw, now)),
            AgentKind::Agy | AgentKind::Dsh => None,
        };
        record(context, id, rows);
    }
    Ok(raw)
}

/// The fields of a Codex `agent-turn-complete` notification the archive keeps.
#[derive(Deserialize)]
struct Notification {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "thread-id")]
    thread_id: Option<String>,
    #[serde(rename = "turn-id")]
    turn_id: Option<String>,
    #[serde(rename = "input-messages", default)]
    input_messages: Vec<Value>,
    #[serde(rename = "last-assistant-message")]
    last_assistant_message: Option<String>,
}

/// Record the prompt and final answer of a Codex completion notification.
pub(crate) fn observe_notification(
    context: &CliContext,
    id: &str,
    agent: AgentKind,
    payload: &str,
) {
    if agent != AgentKind::Codex {
        return;
    }
    let Ok(notification) = serde_json::from_str::<Notification>(payload) else {
        return;
    };
    let kept = serde_json::json!({
        "type": notification.kind,
        "thread-id": notification.thread_id,
        "turn-id": notification.turn_id,
        "input-messages": notification.input_messages,
        "last-assistant-message": notification.last_assistant_message,
    });
    record(context, id, |ctx, now| {
        Some(capture::codex_notify(ctx, &kept, now))
    });
}

fn record(
    context: &CliContext,
    id: &str,
    rows: impl FnOnce(&SessionContext, i64) -> Option<Vec<Row>>,
) {
    let config = ArchiveConfig::from_env();
    if !(config.user || config.final_answer) {
        return;
    }
    let Ok(record) = load_session_record(context, id) else {
        return;
    };
    let settings = ModelSettings::for_record(&record);
    let ctx = SessionContext {
        role: record.role.clone(),
        session_id: record.id.clone(),
        host: short_hostname().unwrap_or_else(|| "unknown".into()),
        account: None,
        model: settings.model,
        effort: settings.reasoning_effort,
    };
    let now = jiff::Timestamp::now().as_millisecond();
    let archive = Archive::new(config);
    for row in rows(&ctx, now).unwrap_or_default() {
        archive.append(row);
    }
}
