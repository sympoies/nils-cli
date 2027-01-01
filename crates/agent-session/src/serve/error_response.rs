//! Shared HTTP error mapping, including pre-dispatch authentication quarantine.
use super::*;

/// Fail closed on authenticated endpoints with a missing or invalid bearer.
pub(super) fn deny_unauthorized(state: &ServeState, headers: &HeaderMap) -> Option<Response> {
    operator_auth_error(state, headers).map(|error| {
        let status = status_for(&error);
        let error = error.into_inner();
        status_json(status, &error.code, &error.message)
    })
}

pub(super) fn operator_auth_error(state: &ServeState, headers: &HeaderMap) -> Option<CliError> {
    let Some(expected) = state.token.as_deref() else {
        return Some(CliError::runtime(
            "token-not-configured",
            "server has no token configured; authenticated endpoints are disabled",
            None,
        ));
    };
    let provided = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    match provided {
        Some(token) if constant_time_eq(token, expected) => None,
        _ => Some(CliError::runtime(
            "unauthorized",
            "missing or invalid bearer token",
            None,
        )),
    }
}

pub(crate) fn status_for(error: &CliError) -> StatusCode {
    match error.code() {
        "lifecycle-evidence-needed" => StatusCode::SERVICE_UNAVAILABLE,
        "handover-reconcile-required"
        | "lifecycle-changed"
        | "lifecycle-denied"
        | "lifecycle-reconcile"
        | "lineage-revision-conflict" => StatusCode::CONFLICT,
        "lineage-set-parent-forbidden" => StatusCode::FORBIDDEN,
        "session-not-found"
        | "draft-not-found"
        | "message-not-found"
        | "retitle-v3-operation-not-found"
        | "history-session-not-found" => StatusCode::NOT_FOUND,
        "board-service-denied"
        | "mailbox-service-forbidden"
        | "mailbox-service-scope-denied"
        | "mailbox-service-recipient-scope-denied"
        | "console-create-attestation-forbidden"
        | "console-create-binding-mismatch"
        | "console-create-role-forbidden" => StatusCode::FORBIDDEN,
        "board-service-unauthorized"
        | "coordination-unauthorized"
        | "mailbox-service-unauthorized"
        | "console-start-service-unauthorized"
        | "unauthorized" => StatusCode::UNAUTHORIZED,
        "rate-limited" | "retitle-provider-rate-limited" => StatusCode::TOO_MANY_REQUESTS,
        "wait-timeout" | "retitle-provider-timeout" => StatusCode::REQUEST_TIMEOUT,
        "session-capacity-exceeded"
        | "session-exists"
        | "shell-incarnation-conflict"
        | "shell-not-running"
        | "shell-name-conflict"
        | "shell-runtime-changed"
        | "title-revision-conflict"
        | "title-state-conflict"
        | "session-incarnation-conflict"
        | "session-terminal-input-read-only"
        | "agy-send-unsupported"
        | "maintenance-preview-stale"
        | "maintenance-session-busy"
        | "claim-conflict"
        | "claim-revision-conflict"
        | "operation-revision-conflict"
        | "activity-revision-conflict"
        | "message-revision-conflict"
        | "send-label-mismatch"
        | "idempotency-conflict"
        | "idempotency-key-conflict"
        | "idempotency-key-reused"
        | "retitle-turn-conflict"
        | "display-revision-conflict"
        | "display-role-bound"
        | "title-mode-pinned"
        | "retitle-state-conflict"
        | "retitle-v3-state-conflict"
        | "retitle-v3-turn-conflict"
        | "retitle-v3-history-conflict"
        | "retitle-v3-history-stale"
        | "retitle-v3-idempotency-conflict"
        | "codex-account-session-busy"
        | "provider-session-already-running"
        | "history-session-live"
        | "agent-blocked"
        | "auth-quarantined"
        | "send-submit-stuck"
        | "send-dialog-open"
        | "session-has-live-children" => StatusCode::CONFLICT,
        "composer-not-empty"
        | "composer-unobservable"
        | "claude-permission-hook-required"
        | "claude-compaction-in-progress" => StatusCode::CONFLICT,
        code if code.starts_with("permission-") => StatusCode::CONFLICT,
        "retitle-v3-memory-not-ready" => StatusCode::UNPROCESSABLE_ENTITY,
        "retitle-v3-objective-unavailable" => StatusCode::UNPROCESSABLE_ENTITY,
        "board-cursor-expired" => StatusCode::GONE,
        "board-relay-disabled" | "console-start-disabled" => StatusCode::CONFLICT,
        "board-relay-unavailable" | "board-relay-unauthorized" | "console-start-unavailable" => {
            StatusCode::BAD_GATEWAY
        }
        "console-start-busy"
        | "retitle-v3-history-unavailable"
        | "retitle-v3-history-degraded"
        | "console-create-attestation-unavailable"
        | "token-not-configured" => StatusCode::SERVICE_UNAVAILABLE,
        // Provider account conditions share one status across providers.
        code if code.ends_with("-account-session-incarnation-conflict")
            || code.ends_with("-account-unsupported") =>
        {
            StatusCode::CONFLICT
        }
        _ => match error.0.exit_code {
            exit::USAGE => StatusCode::BAD_REQUEST,
            exit::DATA => StatusCode::UNPROCESSABLE_ENTITY,
            exit::UNAVAILABLE => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        },
    }
}

pub(crate) fn envelope_err(err: CliError) -> Response {
    let session_id = err
        .details()
        .and_then(|d| d["session_id"].as_str())
        .map(str::to_owned);
    let retained_error = err.clone();
    let status = status_for(&err);
    let data = err.into_inner();
    let mut error = json!({ "code": data.code, "message": data.message });
    if data.code == "resume-history-missing"
        && let Some(hint) = data.hint
    {
        error["hint"] = json!(hint);
    }
    if let Some(details) = data.details
        && let Some(map) = error.as_object_mut()
    {
        map.insert("details".to_string(), details);
    }
    let mut response = (
        status,
        Json(json!({
            "schema_version": serve_schema(),
            "ok": false,
            "error": error,
        })),
    )
        .into_response();
    response.extensions_mut().insert(retained_error);
    if let Some(id) = session_id {
        response
            .extensions_mut()
            .insert(crate::lifecycle::ResponseSessionId(id));
    }
    response
}
