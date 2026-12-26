//! Relay refusal classification for the federation outbox.
use super::*;

pub(in crate::coordination) fn relay_reason_code(code: &str) -> Option<&'static str> {
    [
        "unauthorized",
        "ownership-unknown",
        "origin-forbidden",
        "principal-forbidden",
        "machine-forbidden",
        "federation-disabled",
        "coordination-unauthorized",
        "ownership-not-found",
        "ownership-mismatch",
        "session-incarnation-conflict",
        "message-not-found",
        "remote-messaging-unsupported",
        "remote-message-invalid",
        "quota-exceeded",
        "rate-limited",
        "idempotency-key-conflict",
        "message-expired",
        "message-revision-conflict",
        "message-category-conflict",
        "message-forward-loop",
        "message-forward-depth-exceeded",
        "message-forward-invalid",
        "notification-policy-invalid",
        "send-label-mismatch",
        "transfer-source-not-stopped",
    ]
    .into_iter()
    .find(|known| *known == code)
}
/// Relay refusals keep only allowlisted codes and the content-free quota fields.
pub(super) fn relay_error(value: &Value) -> CliError {
    let code = value
        .pointer("/error/code")
        .and_then(Value::as_str)
        .unwrap_or("remote-messaging-unavailable");
    let code = relay_reason_code(code).unwrap_or("remote-messaging-unavailable");
    // Preserve only this fixed retry classification, never remote diagnostics.
    let code = if code == "remote-messaging-unsupported"
        && value
            .pointer("/error/details/messaging_unavailable_reason")
            .and_then(Value::as_str)
            == Some("coordination-unavailable")
    {
        "coordination-unavailable"
    } else {
        code
    };
    let mut details = (code == "quota-exceeded")
        .then(|| QuotaRefusal::from_details(value.pointer("/error/details")))
        .flatten()
        .map(|details| json!(details));
    let mut message = "remote mailbox request was rejected".to_string();
    if let Some(details) = details.as_mut()
        && details["quota"]
            .as_str()
            .is_some_and(super::super::mailbox::recipient_quota)
    {
        details["recovery"] = super::super::mailbox::quota_recovery();
        message.push_str("; ");
        message.push_str(&super::super::mailbox::quota_recovery_hint());
    }
    CliError::data(code, message, details)
}
