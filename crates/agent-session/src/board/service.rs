//! Read-only service board requests, with separate daemon and relay credentials.
use super::relay;
use crate::{
    CliContext, CliError,
    cli::BoardArgs,
    coordination::{remote, service},
};
use serde_json::{Value, json};

pub(crate) const ROUTE: &str = "/coordination/services/board/v1";
const UPSTREAM: &str = "/api/coordination/board/service/v1";

pub(crate) fn unauthorized() -> CliError {
    CliError::data(
        "board-service-unauthorized",
        "service board query is not authorized",
        Some(
            json!({"retryable": false, "next_action": "request_service_admission", "recovery": {"kind": "operator"}}),
        ),
    )
}

fn unavailable() -> CliError {
    CliError::unavailable(
        "board-relay-unavailable",
        "the service board relay is unavailable",
        None,
    )
}

fn checked(value: Value) -> Result<Value, CliError> {
    let value = relay::checked_view(value).ok_or_else(unavailable)?;
    if !value["machines"].as_array().is_some_and(|machines| {
        machines.iter().all(|m| {
            m["machine"].as_str().is_some()
                && m["available"].is_boolean()
                && (m["last_seen_at"].is_null() || m["last_seen_at"].is_string())
                && m.get("last_seen_at").is_some()
        })
    }) {
        return Err(unavailable());
    }
    Ok(value)
}

pub(super) fn fetch(context: &CliContext, args: &BoardArgs) -> Result<Value, CliError> {
    let token = service::credential(args.credential_file.as_deref().ok_or_else(unavailable)?)
        .map_err(|_| unauthorized())?;
    let mut url = remote::daemon_url(context).map_err(|_| unavailable())?;
    url.set_path(ROUTE);
    {
        let mut q = url.query_pairs_mut();
        q.append_pair(
            "service_id",
            args.service.as_deref().ok_or_else(unavailable)?,
        )
        .append_pair(
            "service_generation",
            args.service_generation.as_deref().ok_or_else(unavailable)?,
        )
        .append_pair("state", &args.state);
        for (key, value) in [
            ("since", &args.since),
            ("repo", &args.repo),
            ("machine", &args.machine),
            ("root", &args.root),
        ] {
            if let Some(value) = value {
                q.append_pair(key, value);
            }
        }
    }
    let response = remote::client_builder()
        .no_proxy()
        .build()
        .map_err(|_| unavailable())?
        .get(url)
        .bearer_auth(token)
        .send()
        .map_err(|_| unavailable())?;
    let status = response.status();
    let body = relay::read_json(response).ok_or_else(unavailable)?;
    if status.is_success() {
        return checked(body);
    }
    let code = body
        .pointer("/error/code")
        .and_then(Value::as_str)
        .unwrap_or("");
    if code == "board-service-unauthorized" {
        return Err(unauthorized());
    }
    Err(relay::forwarded(code, &body["error"]["message"]))
}

pub(crate) fn forward(
    config: Option<&remote::Config>,
    service_id: &str,
    generation: &str,
    filters: &[(String, String)],
) -> Result<Value, CliError> {
    let config = config.ok_or_else(unavailable)?;
    let mut url =
        reqwest::Url::parse(&format!("{}{UPSTREAM}", config.url)).map_err(|_| unavailable())?;
    url.query_pairs_mut()
        .extend_pairs(filters)
        .append_pair("source_service_id", service_id)
        .append_pair("source_service_generation", generation);
    let response = remote::client()
        .map_err(|_| unavailable())?
        .get(url)
        .bearer_auth(&config.token)
        .send()
        .map_err(|_| unavailable())?;
    let status = response.status();
    let body = relay::read_json(response).ok_or_else(unavailable)?;
    if status.is_success() {
        return checked(body);
    }
    if status.as_u16() == 403
        && body.pointer("/error/code").and_then(Value::as_str) == Some("board-service-denied")
    {
        return Err(CliError::data(
            "board-service-denied",
            "the aggregator denied this service board query",
            None,
        ));
    }
    Err(unavailable())
}
