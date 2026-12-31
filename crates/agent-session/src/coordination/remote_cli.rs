//! CLI mailbox requests to the local federation daemon.
use super::*;

/// Bounded federation HTTP client: 15-second timeout, redirects refused.
pub(crate) fn client() -> Result<reqwest::blocking::Client, CliError> {
    client_builder().build().map_err(|_| unavailable())
}

pub(in crate::coordination) fn daemon_client() -> Result<reqwest::blocking::Client, CliError> {
    client_builder()
        .no_proxy()
        .build()
        .map_err(|_| unavailable())
}

pub(crate) fn client_builder() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
}

pub(crate) fn cli_send(
    context: &CliContext,
    args: crate::cli::MessageSendArgs,
    recipient: &str,
    label: Option<&crate::metadata::send_labels::Label<'_>>,
) -> Result<Value, CliError> {
    super::super::mailbox::parse_reply_by(args.reply_by.as_deref())?;
    let body = super::super::mailbox::read_body(&args.body_file)?;
    let request = send_request(&args, recipient, body, label);
    local_request(
        context,
        &args.from_session,
        args.capability_file.as_deref(),
        &format!("/sessions/{}/messages/remote/v1", args.from_session),
        Some(request),
    )
}
/// The local daemon request. A label expectation is present only when requested.
pub(super) fn send_request(
    args: &crate::cli::MessageSendArgs,
    recipient: &str,
    body: String,
    label: Option<&crate::metadata::send_labels::Label<'_>>,
) -> Value {
    let mut request = with_category(
        json!({"to_machine":args.to_machine,"to_session":recipient,"body":body,"idempotency_key":args.idempotency_key,"reply_to":args.reply_to,"expires_in":args.expires_in,"reply_by":args.reply_by,"reply_revision":null}),
        args.category,
    );
    if let Some(label) = label {
        request["expect_label"] = json!(label);
    }
    request
}
pub(crate) fn cli_reply(
    context: &CliContext,
    args: &crate::cli::MessageReplyArgs,
    original: &super::super::mailbox::StoredMessage,
    body: String,
) -> Result<Value, CliError> {
    let sender = sender_address(original).ok_or_else(invalid)?;
    local_request(
        context,
        &args.session,
        args.capability_file.as_deref(),
        &format!("/sessions/{}/messages/remote/v1", args.session),
        Some(with_category(
            json!({"to_machine":sender.machine,"to_session":sender.session_id,"body":body,"idempotency_key":args.idempotency_key,"reply_to":args.message,"expires_in":null,"reply_revision":args.if_revision}),
            args.category,
        )),
    )
}
pub(crate) fn cli_peers(
    context: &CliContext,
    args: crate::cli::MessagePeersArgs,
) -> Result<Value, CliError> {
    local_request(
        context,
        &args.session,
        args.capability_file.as_deref(),
        &format!("/sessions/{}/messages/peers/v1", args.session),
        None,
    )
}
pub(super) fn local_request(
    context: &CliContext,
    session: &str,
    capability: Option<&Path>,
    path: &str,
    body: Option<Value>,
) -> Result<Value, CliError> {
    let next_action = if path.ends_with("/delivery/v1") {
        Some("retry-delivery-check")
    } else {
        body.as_ref().map(|_| "retry-same-idempotency-key")
    };
    request_daemon(context, session, capability, path, body, client).map_err(|error| {
        match next_action {
            Some(action) => crate::contention::mailbox_error(error, action),
            None => error,
        }
    })
}
pub(in crate::coordination) fn local_service_reply(
    context: &CliContext,
    session: &str,
    capability: Option<&Path>,
    path: &str,
    body: Value,
) -> Result<Value, CliError> {
    request_daemon(
        context,
        session,
        capability,
        path,
        Some(body),
        daemon_client,
    )
    .map_err(|error| crate::contention::mailbox_error(error, "retry-same-idempotency-key"))
}

fn request_daemon(
    context: &CliContext,
    session: &str,
    capability: Option<&Path>,
    path: &str,
    body: Option<Value>,
    build_client: fn() -> Result<reqwest::blocking::Client, CliError>,
) -> Result<Value, CliError> {
    let capability = super::super::mailbox::resolve_capability_file(capability)?;
    super::super::delegation::authenticate_remote_request(
        context,
        session,
        &capability,
        path,
        body.as_ref(),
    )?;
    let token = String::from_utf8(
        super::super::read_private_file(&capability, 256)
            .map_err(|_| super::super::unauthorized())?,
    )
    .map_err(|_| super::super::unauthorized())?;
    let (url, _) = read_daemon_endpoint(context).map_err(request_error)?;
    let client = build_client().map_err(|_| request_error("client-build"))?;
    let request = match body {
        Some(body) => client
            .post(format!("{}{path}", url.as_str().trim_end_matches('/')))
            .json(&body),
        None => client.get(format!("{}{path}", url.as_str().trim_end_matches('/'))),
    };
    let response = request.bearer_auth(token.trim()).send().map_err(|error| {
        request_error(if error.is_timeout() {
            "request-timeout"
        } else if error.is_connect() {
            "request-connect"
        } else {
            "request-send"
        })
    })?;
    response_json(response, Responder::CliDaemon)
}

pub(super) fn request_error(reason: &'static str) -> CliError {
    let mut error = unavailable();
    *error.details_mut() = Some(json!({"reason": reason}));
    error
}

#[cfg(test)]
#[path = "remote_cli_tests.rs"]
mod tests;
