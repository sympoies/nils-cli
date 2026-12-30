//! Metadata-only projection before proxy observations cross the worker queue.
use super::*;

mod forwarded;
pub(super) use forwarded::forwarded_server_value;

pub(super) fn server_observation(value: &Value) -> ServerProjection {
    if let Some(id) = value.get("id").filter(|id| json_id_key(id).is_some())
        && value.get("error").is_some()
    {
        return ServerProjection::Unique(json!({"id": id, "error": {}}));
    }
    if let (Some(id), Some(turn_id)) = (
        value.get("id"),
        value.pointer("/result/turn/id").and_then(Value::as_str),
    ) && json_id_key(id).is_some()
        && protocol_id_is_valid(turn_id)
    {
        return ServerProjection::Unique(json!({"id": id, "result": {"turn": {"id": turn_id}}}));
    }
    if let (Some(id), Some(thread_id)) = (value.get("id"), value.pointer("/result/thread/id")) {
        let Some(thread_id) = thread_id.as_str() else {
            return ServerProjection::RejectedUnique;
        };
        if json_id_key(id).is_none() || !protocol_id_is_valid(thread_id) {
            return ServerProjection::RejectedUnique;
        }
        let mut result = json!({"thread": {"id": thread_id}});
        // Codex 0.162.1 reports idle here even without a model or initial prompt.
        // Retain only the status needed for startup, never the thread contents.
        if value
            .pointer("/result/thread/status/type")
            .and_then(Value::as_str)
            == Some("idle")
        {
            result["thread"]["status"] = json!({"type":"idle"});
        }
        // A subagent thread, a temporary one or a saved side chat never becomes
        // the session's conversation, also when the TUI opens it.
        if ["parentThreadId", "attachedToThreadId"]
            .iter()
            .any(|parent| !value["result"]["thread"][parent].is_null())
            || value.pointer("/result/thread/ephemeral") == Some(&Value::Bool(true))
        {
            result["thread"]["auxiliary"] = json!(true);
        }
        result.as_object_mut().expect("object").extend(
            project_model_settings(&value["result"])
                .as_object()
                .expect("object")
                .clone(),
        );
        return bounded_observation(json!({"id": id, "result": result}))
            .map(ServerProjection::Unique)
            .unwrap_or(ServerProjection::RejectedUnique);
    }
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        return ServerProjection::Irrelevant;
    };
    if matches!(method, "item/started" | "item/completed") {
        return command_observation(method, &value["params"])
            .map(ServerProjection::Unique)
            .unwrap_or(ServerProjection::Irrelevant);
    }
    if let Some(projection) = exact_attention::nonblocking_input(value) {
        return projection;
    }
    if let Some(kind) = match method {
        "item/commandExecution/requestApproval"
        | "item/fileChange/requestApproval"
        | "item/permissions/requestApproval" => Some("approval"),
        "item/tool/requestUserInput" => Some("clarification"),
        "mcpServer/elicitation/request" => {
            match value.pointer("/params/mode").and_then(Value::as_str) {
                Some("form" | "openai/form" | "openaiForm") => Some("clarification"),
                Some("url") => Some("authentication"),
                _ => return ServerProjection::RejectedUnique,
            }
        }
        _ => None,
    } {
        let (Some(request_id), Some(thread_id)) = (
            value.get("id"),
            value.pointer("/params/threadId").and_then(Value::as_str),
        ) else {
            return ServerProjection::RejectedUnique;
        };
        let turn_id = value.pointer("/params/turnId");
        let turn_required = method != "mcpServer/elicitation/request";
        if attention_request_id_key(request_id).is_none()
            || !protocol_id_is_valid(thread_id)
            || (turn_required
                && !turn_id
                    .and_then(Value::as_str)
                    .is_some_and(protocol_id_is_valid))
            || (!turn_required
                && turn_id.is_some_and(|turn_id| {
                    !turn_id.is_null() && !turn_id.as_str().is_some_and(protocol_id_is_valid)
                }))
        {
            return ServerProjection::RejectedUnique;
        }
        return bounded_observation(json!({
            "method": "agent-session/attention/requested",
            "params": {
                "requestId": request_id,
                "threadId": thread_id,
                "turnId": turn_id,
                "kind": kind
            }
        }))
        .map(ServerProjection::Unique)
        .unwrap_or(ServerProjection::RejectedUnique);
    }
    if method == "serverRequest/resolved" {
        let (Some(request_id), Some(thread_id)) = (
            value.pointer("/params/requestId"),
            value.pointer("/params/threadId").and_then(Value::as_str),
        ) else {
            return ServerProjection::RejectedUnique;
        };
        if attention_request_id_key(request_id).is_none() || !protocol_id_is_valid(thread_id) {
            return ServerProjection::RejectedUnique;
        }
        return bounded_observation(json!({
            "method": "agent-session/attention/resolved",
            "params": {"requestId": request_id, "threadId": thread_id}
        }))
        .map(ServerProjection::Unique)
        .unwrap_or(ServerProjection::RejectedUnique);
    }
    let observation = match method {
        "error" => {
            let (Some(thread_id), Some(turn_id)) = (
                value.pointer("/params/threadId").and_then(Value::as_str),
                value.pointer("/params/turnId").and_then(Value::as_str),
            ) else {
                return ServerProjection::RejectedUnique;
            };
            if !protocol_id_is_valid(thread_id) || !protocol_id_is_valid(turn_id) {
                return ServerProjection::RejectedUnique;
            }
            json!({
                "method": "error",
                "params": {
                    "threadId": thread_id,
                    "turnId": turn_id,
                    "willRetry": value.pointer("/params/willRetry"),
                    "error": {
                        "codexErrorInfo": value.pointer("/params/error/codexErrorInfo")
                    }
                }
            })
        }
        "turn/completed" => {
            let (Some(thread_id), Some(turn_id)) = (
                value.pointer("/params/threadId").and_then(Value::as_str),
                value.pointer("/params/turn/id").and_then(Value::as_str),
            ) else {
                return ServerProjection::RejectedUnique;
            };
            if !protocol_id_is_valid(thread_id) || !protocol_id_is_valid(turn_id) {
                return ServerProjection::RejectedUnique;
            }
            json!({
                "method": "turn/completed",
                "params": {
                    "threadId": thread_id,
                    "turn": {
                        "id": turn_id,
                        "status": value.pointer("/params/turn/status"),
                        "error": {
                            "codexErrorInfo": value.pointer("/params/turn/error/codexErrorInfo")
                        }
                    }
                }
            })
        }
        "account/rateLimits/updated" => json!({
            "method": "account/rateLimits/updated",
            "params": {
                "rateLimits": value.pointer("/params/rateLimits"),
                "rateLimitsByLimitId": value.pointer("/params/rateLimitsByLimitId")
            }
        }),
        _ => return ServerProjection::Irrelevant,
    };
    match bounded_observation(observation) {
        Some(observation) if method == "account/rateLimits/updated" => {
            ServerProjection::Repeatable(observation)
        }
        Some(observation) => ServerProjection::Unique(observation),
        None if method == "account/rateLimits/updated" => ServerProjection::Irrelevant,
        None => ServerProjection::RejectedUnique,
    }
}

pub(super) fn client_observation(value: &Value) -> Option<Value> {
    let observation = match value.get("method").and_then(Value::as_str)? {
        "thread/start" => {
            let id = value.get("id")?;
            json_id_key(id)?;
            let system_ephemeral = value.pointer("/params/ephemeral").and_then(Value::as_bool)
                == Some(true)
                && matches!(
                    value
                        .pointer("/params/threadSource")
                        .and_then(Value::as_str),
                    Some("system" | "thread_title")
                );
            json!({
                "id": id,
                "method": "thread/start",
                "params": { "systemEphemeral": system_ephemeral }
            })
        }
        "turn/start" => {
            let thread_id = value.pointer("/params/threadId")?.as_str()?;
            if !protocol_id_is_valid(thread_id) {
                return None;
            }
            let mut observation =
                json!({"method": "turn/start", "params": {"threadId": thread_id}});
            if let Some(id) = value.get("id").filter(|id| json_id_key(id).is_some()) {
                observation["id"] = id.clone();
            }
            let mut settings = project_model_settings(&value["params"]);
            // Null overrides mean inherit on turn/start; rejected non-null
            // labels remain an explicit unknown after a successful response.
            for (source, projected) in [
                ("model", "model"),
                ("effort", "reasoning_effort"),
                ("reasoning_effort", "reasoning_effort"),
            ] {
                if value["params"].get(source).is_some_and(Value::is_null) {
                    settings.as_object_mut()?.remove(projected);
                }
            }
            observation["params"]
                .as_object_mut()?
                .extend(settings.as_object()?.clone());
            observation
        }
        _ => return None,
    };
    bounded_observation(observation)
}

pub(super) fn project_model_settings(value: &Value) -> Value {
    let mut out = json!({});
    if let Some(value) = value.get("model") {
        out["model"] = json!(value.as_str().and_then(crate::session_model::model_label));
    }
    if let Some(value) = value
        .get("reasoning_effort")
        .or_else(|| value.get("reasoningEffort"))
        .or_else(|| value.get("effort"))
    {
        out["reasoning_effort"] =
            json!(value.as_str().and_then(crate::session_model::effort_label));
    }
    out
}

fn bounded_observation(value: Value) -> Option<Value> {
    (serde_json::to_vec(&value).ok()?.len() <= MAX_PROXY_OBSERVATION_BYTES).then_some(value)
}

// Codex 0.180.0 app-server v2 pairs command execution notifications by
// thread, turn and item. An approval request is a separate protocol message.
fn command_observation(method: &str, params: &Value) -> Option<Value> {
    let item = &params["item"];
    if item["type"] != "commandExecution" {
        return None;
    }
    let started = match (method, item["status"].as_str()?) {
        ("item/started", "inProgress") => true,
        ("item/completed", "completed" | "failed" | "declined") => false,
        _ => return None,
    };
    let id = |value: &Value| {
        value
            .as_str()
            .filter(|s| protocol_id_is_valid(s) && !s.chars().any(char::is_control))
            .map(str::to_owned)
    };
    bounded_observation(json!({
        "method":"agent-session/command",
        "params":{"threadId":id(&params["threadId"])?, "turnId":id(&params["turnId"])?,
            "itemId":id(&item["id"])?, "started":started}
    }))
}

pub(super) async fn observe_command(
    context: &CliContext,
    record: &SessionRecord,
    reducer: &FailureReducer,
    value: &Value,
) -> Result<(), String> {
    use agent_hook::tool_call::ToolCallPhase;
    let params = &value["params"];
    if params["threadId"] != reducer.thread_id {
        return Ok(());
    }
    let phase = if params["started"] == true {
        ToolCallPhase::Started
    } else {
        ToolCallPhase::Finished
    };
    let context = context.clone();
    let record = record.clone();
    let thread = reducer.thread_id.clone();
    let turn = params["turnId"]
        .as_str()
        .expect("projected turn")
        .to_owned();
    let item = params["itemId"]
        .as_str()
        .expect("projected item")
        .to_owned();
    tokio::task::spawn_blocking(move || {
        crate::activity::in_flight_tool::ingest_command(
            &context, &record, &thread, &turn, &item, phase,
        )
    })
    .await
    .map_err(|_| "Codex command worker failed".to_string())?
    .map_err(|error| format!("Codex command ingestion failed: {}", error.code()))?;
    Ok(())
}

#[cfg(test)]
mod in_flight_tool;
