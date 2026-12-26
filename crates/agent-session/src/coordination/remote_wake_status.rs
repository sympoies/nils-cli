//! Authenticated, message-scoped wake status. Never replay an envelope to
//! learn what happened after persistence.
use super::super::{lock_registry_observational, notification, unauthorized};
use super::{Address, Config, client, delivery_lookup, sender_address};
use crate::{CliContext, CliError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;
use std::time::Duration;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    message_id: String,
    from: Address,
    to: Address,
}

pub(crate) fn lookup(context: &CliContext, machine: &str, query: Query) -> Result<Value, CliError> {
    let mailbox = lock_registry_observational(context)?;
    let message = mailbox
        .registry
        .messages
        .iter()
        .find(|message| {
            message.message_id == query.message_id
                && sender_address(message).as_ref() == Some(&query.from)
                && query.to.machine == machine
                && message.recipient_session_id == query.to.session_id
                && message.recipient_incarnation == query.to.session_incarnation
                && message.expires_at_epoch > super::now_epoch()
        })
        .ok_or_else(unauthorized)?;
    let wake = delivery_lookup::wake_status(context, &mailbox.registry, message)
        .and_then(|wake| checked(&wake))
        .unwrap_or_else(|| unavailable("wake-status-unavailable"));
    Ok(json!({"message_id":query.message_id,"from":query.from,"to":query.to,"wake":wake}))
}

fn unavailable(reason: &'static str) -> Value {
    json!({"state":"unavailable","reason":reason,"detail":null})
}

// Both daemons rebuild the projection. In particular a relay cannot supply
// arbitrary text in an otherwise valid response.
fn checked(wake: &Value) -> Option<Value> {
    let state = wake["state"].as_str()?;
    let reason = wake["reason"].as_str()?;
    match (state, reason) {
        (
            "queued",
            "notification-pending"
            | "recipient-working"
            | "provider-not-ready"
            | "recipient-coordination-not-quiescent",
        )
        | ("attempting", "notification-attempting")
        | (
            "attempt_unknown",
            "agy-no-provider-work"
            | crate::agy::QUOTA_EXHAUSTED
            | "mailbox-drained"
            | "submission-outcome-unknown"
            | "notification-attempt-deadline-exceeded"
            | "recipient-runtime-unavailable",
        )
        | ("prompt_submitted", "prompt-accepted")
        | (
            "undeliverable",
            "recipient-incarnation-replaced"
            | "coordination-disabled"
            | "provider-unsupported"
            | "notification-state-invalid",
        )
        | ("unavailable", "wake-status-unsupported" | "wake-status-unavailable") => {}
        _ => return None,
    }
    let detail = wake["detail"]
        .as_str()
        .and_then(|value| notification::safe_reason_detail(reason, value));
    Some(json!({"state":state,"reason":reason,"detail":detail}))
}

/// Called only after local sender authentication and after releasing both
/// stores. An unreachable relay cannot change the persistence result.
pub(crate) fn attach(config: Option<&Config>, delivery: &mut Value) {
    if delivery["schema_version"] != super::DELIVERY_VERSION
        || delivery["state"] != "delivered"
        || delivery["receipt"]["notification_suppressed"] == true
    {
        return;
    }
    delivery["wake"] = config
        .and_then(|config| fetch(config, delivery))
        .unwrap_or_else(|| unavailable("wake-status-unavailable"));
}

fn fetch(config: &Config, delivery: &Value) -> Option<Value> {
    let query = json!({
        "message_id":delivery["message_id"],
        "from":delivery["sender"],
        "to":delivery["recipient"],
    });
    if query["from"]["machine"] != config.machine {
        return None;
    }
    let response = client()
        .ok()?
        .post(format!("{}/api/coordination/wake-status/v1", config.url))
        .timeout(Duration::from_secs(3))
        .bearer_auth(&config.token)
        .json(&query)
        .send()
        .ok()?;
    if response.status().as_u16() == 404 {
        // A current relay answers a gone recipient with message-not-found;
        // an older relay answers the unknown route with route-not-found.
        // Only the missing route stays unsupported. The body read keeps the
        // same bound as the success path and no relay text is kept.
        let mut body = Vec::new();
        if response.take(8193).read_to_end(&mut body).is_ok()
            && body.len() <= 8192
            && let Ok(result) = serde_json::from_slice::<Value>(&body)
            && result.pointer("/error/code").and_then(Value::as_str) == Some("message-not-found")
        {
            return Some(unavailable("wake-status-unavailable"));
        }
        return Some(unavailable("wake-status-unsupported"));
    }
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    response.take(8193).read_to_end(&mut body).ok()?;
    if body.len() > 8192 {
        return None;
    }
    let result: Value = serde_json::from_slice(&body).ok()?;
    if ["message_id", "from", "to"]
        .iter()
        .any(|key| result[*key] != query[*key])
    {
        return None;
    }
    checked(&result["wake"])
}

#[cfg(test)]
#[path = "remote_wake_status_tests.rs"]
mod tests;
