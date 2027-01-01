//! Independent best-effort stdin projection. Raw conversation fields must
//! never enter activity metadata, helper arguments, diagnostics or decisions.
use super::{resolve_activity_helper, run_bounded};
use crate::model::{NormalizedRequest, Product};
use serde_json::Value;
use std::{
    process::{Command, Stdio},
    time::Duration,
};

#[cfg(not(test))]
const TIMEOUT: Duration = Duration::from_millis(250);
// Allow the library tests to inspect private stdin even on a busy runner.
#[cfg(test)]
const TIMEOUT: Duration = Duration::from_secs(30);

pub(in crate::evaluator) fn deliver(request: &NormalizedRequest, raw: &[u8]) {
    let field = match request.event.as_str() {
        "UserPromptSubmit" => "prompt",
        "Stop" | "Interrupt" => "last_assistant_message",
        _ => return,
    };
    if !matches!(request.product, Product::Codex | Product::Claude) {
        return;
    }
    let Ok(payload) = serde_json::from_slice::<Value>(raw) else {
        return;
    };
    if payload.get("agent_id").is_some()
        || (request.event != "Interrupt" && !payload[field].is_string())
    {
        return;
    }
    let mut projection = serde_json::json!({"hook_event_name":request.event});
    for key in [
        "session_id",
        "turn_id",
        "prompt_id",
        "model",
        "account",
        "stop_reason",
        field,
    ] {
        if let Some(value) = payload[key].as_str() {
            projection[key] = value.into();
        }
    }
    if let Some(level) = payload["effort"]
        .as_str()
        .or_else(|| payload["effort"]["level"].as_str())
    {
        projection["effort"] = level.into();
    }
    let Ok(helper) = resolve_activity_helper() else {
        return;
    };
    let mut command = Command::new(helper);
    command
        .args([
            "activity",
            "hook",
            "--agent",
            request.product.as_str(),
            "--event",
            "ConversationArchive",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = run_bounded(
        command,
        projection.to_string().as_bytes(),
        TIMEOUT,
        0,
        false,
    );
}
