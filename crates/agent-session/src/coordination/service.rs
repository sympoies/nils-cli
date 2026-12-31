//! Narrow, explicitly admitted service submission; never session authority.
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{digest_bytes, mailbox, read_private_file, remote};
use crate::{CliContext, CliError, cli};

pub(crate) const ROUTE: &str = "/coordination/services/messages/v1";
pub(crate) const WIRE_VERSION: &str = "agent-session.remote-service-message.v1";
#[path = "service_admission.rs"]
mod admission;
pub(crate) use admission::{admitted_tokens, authenticate, authenticate_board, authenticate_inbox};
pub(super) use admission::{refusal, require_recipient};
const SENDER_PREFIX: &str = "service:";
const FALLBACK_CODE: &str = "mailbox-service-unavailable";
const RELAY_FORBIDDEN_CODE: &str = "mailbox-service-relay-forbidden";
const RELAY_FORBIDDEN_ACTION: &str = "configure_relay_service_admission";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Origin {
    pub machine: String,
    pub service_id: String,
    pub service_generation: String,
}
impl Origin {
    pub fn valid(&self) -> bool {
        !self.machine.is_empty()
            && valid_selector(&self.service_id)
            && valid_selector(&self.service_generation)
    }
    pub fn stored_id(&self) -> String {
        format!(
            "{SENDER_PREFIX}{}",
            serde_json::to_string(&(&self.machine, &self.service_id)).expect("string tuple")
        )
    }
    /// The full address is the mailbox key, including for quota and rate accounting.
    pub(super) fn recipient_key(&self) -> String {
        let address = (&self.machine, &self.service_id, &self.service_generation);
        format!(
            "{SENDER_PREFIX}{}",
            serde_json::to_string(&address).expect("string tuple")
        )
    }

    pub(super) fn recipient_projection(&self) -> Value {
        json!({
            "kind": "service",
            "machine": self.machine,
            "service_id": self.service_id,
            "service_generation": self.service_generation,
        })
    }
}
pub(crate) fn sender_origin(message: &mailbox::StoredMessage) -> Option<Origin> {
    sender_origin_metadata(&message.sender_session_id, &message.sender_incarnation)
}
pub(super) fn sender_origin_metadata(sender_id: &str, generation: &str) -> Option<Origin> {
    let encoded = sender_id.strip_prefix(SENDER_PREFIX)?;
    let (machine, service_id) = serde_json::from_str(encoded).ok()?;
    let origin = Origin {
        machine,
        service_id,
        service_generation: generation.to_string(),
    };
    (origin.valid() && origin.stored_id() == sender_id).then_some(origin)
}
pub(crate) fn is_service_principal(id: &str) -> bool {
    id.starts_with(SENDER_PREFIX)
}
pub(crate) fn valid_selector(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submit {
    pub service_id: String,
    pub service_generation: String,
    pub to_machine: Option<String>,
    pub to_session: String,
    pub body: String,
    pub idempotency_key: String,
    pub expires_in: Option<String>,
    pub expected_recipient_incarnation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<cli::MessageCategory>,
}

fn scope_denied() -> CliError {
    CliError::data(
        "mailbox-service-scope-denied",
        "service scope does not permit mailbox operations",
        Some(json!({
            "retryable": false, "next_action": "request_service_admission", "recovery": {"kind": "operator"}
        })),
    )
}

pub(crate) fn unauthorized() -> CliError {
    CliError::data(
        "mailbox-service-unauthorized",
        "service submission is not authorized",
        Some(json!({
            "retryable": false, "next_action": "request_service_admission", "recovery": {"kind": "operator"}
        })),
    )
}
pub(crate) fn credential(path: &Path) -> Result<String, CliError> {
    let token = String::from_utf8(read_private_file(path, 257).map_err(|_| unauthorized())?)
        .map_err(|_| unauthorized())?;
    let token = token.trim().to_string();
    if !(32..=256).contains(&token.len()) || token.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(unauthorized());
    }
    Ok(token)
}

pub(crate) fn submit<F>(
    context: &CliContext,
    machine: &str,
    config: Option<&remote::Config>,
    args: Submit,
    authorize: F,
) -> Result<Value, CliError>
where
    F: Fn() -> Result<(), CliError>,
{
    authorize()?;
    mailbox::validate_body(&args.body)?;
    mailbox::parse_expiry(args.expires_in.as_deref())?;
    super::validate_idempotency_key(&args.idempotency_key)?;
    let origin = Origin {
        machine: machine.into(),
        service_id: args.service_id.clone(),
        service_generation: args.service_generation.clone(),
    };
    if !origin.valid()
        || !valid_selector(&args.to_session)
        || args.to_machine.as_deref().is_some_and(str::is_empty)
    {
        return Err(CliError::usage(
            "mailbox-service-request-invalid",
            "service request selectors are invalid",
            None,
        ));
    }
    if args.to_machine.as_deref().is_some_and(|m| m != machine) {
        let config = config.ok_or_else(|| route_error(RouteFailure::DaemonFederation))?;
        return remote::submit_service(context, config, origin, args, authorize);
    }
    let digest = digest_bytes(&serde_json::to_vec(&args).map_err(|_| unauthorized())?);
    remote::submit_local_service(context, origin, args, digest, authorize)
}

#[derive(Clone, Copy)]
enum RouteFailure {
    DaemonFederation,
    RelayUnsupported,
    RelayForbidden,
}

fn route_error(failure: RouteFailure) -> CliError {
    let (code, message, next_action) = match failure {
        RouteFailure::DaemonFederation => (
            "mailbox-service-route-missing",
            "remote service route is not configured: set AGENT_SESSION_RELAY_URL, AGENT_SESSION_RELAY_TOKEN and AGENT_SESSION_RELAY_INGRESS_TOKEN in the owning daemon's environment, then restart that daemon",
            "configure_daemon_federation",
        ),
        RouteFailure::RelayUnsupported => (
            "mailbox-service-relay-unsupported",
            "relay rejected service discovery: AGENT_SESSION_RELAY_URL must select a relay supporting source_service_id/source_service_generation at GET /api/coordination/peers/v1 and service-origin envelopes at POST /api/coordination/relay/v1; deploy that support and register the source machine/service_id/service_generation there; local mailbox-services admission does not configure the relay",
            "configure_relay_service_route",
        ),
        RouteFailure::RelayForbidden => (
            RELAY_FORBIDDEN_CODE,
            "relay refused service discovery: verify the source machine/service_id/service_generation admission at the relay selected by AGENT_SESSION_RELAY_URL and authorize its recipients there; local mailbox-services admission does not configure the relay",
            RELAY_FORBIDDEN_ACTION,
        ),
    };
    CliError::unavailable(
        code,
        message,
        Some(json!({"retryable":false, "next_action":next_action, "recovery":{"kind":"operator"}})),
    )
}

/// Classify only service discovery setup refusals, without trusting peer content.
pub(super) fn discovery_refusal(status: reqwest::StatusCode) -> Option<CliError> {
    let failure = match status {
        reqwest::StatusCode::BAD_REQUEST => RouteFailure::RelayUnsupported,
        reqwest::StatusCode::FORBIDDEN => RouteFailure::RelayForbidden,
        _ => return None,
    };
    Some(route_error(failure))
}

/// Add recovery fields without exposing transport, paths, credentials or bodies.
pub(crate) fn recovery(error: CliError) -> CliError {
    recover(error, None)
}

/// Recovery at the daemon's authenticated submission boundary, which owns the warning.
pub(crate) fn submission_recovery(error: CliError, id: &str, generation: &str) -> CliError {
    recover(error, Some((id, generation)))
}

fn recover(error: CliError, service: Option<(&str, &str)>) -> CliError {
    let data = error.into_inner();
    let route_failure = match data.code.as_str() {
        "mailbox-service-route-missing" => Some(RouteFailure::DaemonFederation),
        "mailbox-service-relay-unsupported" => Some(RouteFailure::RelayUnsupported),
        RELAY_FORBIDDEN_CODE => Some(RouteFailure::RelayForbidden),
        _ => None,
    };
    if let Some(failure) = route_failure {
        if matches!(failure, RouteFailure::RelayForbidden)
            && let Some(service) = service
        {
            warn_submission(
                service,
                RELAY_FORBIDDEN_CODE,
                RELAY_FORBIDDEN_ACTION,
                "relay-discovery-forbidden",
            );
        }
        return route_error(failure);
    }
    // Preserve known contract codes and exits, never an IO/peer-supplied message or details.
    let (code, message) = match data.code.as_str() {
        "mailbox-service-scope-denied" => return scope_denied(),
        "mailbox-service-unauthorized" => (
            "mailbox-service-unauthorized",
            "service submission is not authorized",
        ),
        "mailbox-service-request-invalid" => (
            "mailbox-service-request-invalid",
            "service request is invalid or oversized",
        ),
        "invalid-duration" => (
            "mailbox-expiry-invalid",
            "mailbox expiry must be positive and no more than 7 days",
        ),
        "mailbox-service-forbidden" => (
            "mailbox-service-forbidden",
            "service submission accepts direct loopback connections only",
        ),
        "mailbox-body-source-invalid" => (
            "mailbox-body-source-invalid",
            mailbox::BODY_SOURCE_INVALID_MESSAGE,
        ),
        "mailbox-body-invalid" => (
            "mailbox-body-invalid",
            "mailbox body is empty, invalid UTF-8 or contains forbidden controls",
        ),
        "mailbox-body-too-large" => ("mailbox-body-too-large", "mailbox body exceeds 16 KiB"),
        "mailbox-expiry-invalid" => (
            "mailbox-expiry-invalid",
            "mailbox expiry must be positive and no more than 7 days",
        ),
        "idempotency-key-conflict" => (
            "idempotency-key-conflict",
            "idempotency key has different content",
        ),
        "idempotency-key-reused" => (
            "idempotency-key-reused",
            "idempotency key has different content",
        ),
        "idempotency-key-invalid" => ("idempotency-key-invalid", "idempotency key is invalid"),
        "quota-exceeded" => ("quota-exceeded", "mailbox submission quota exceeded"),
        "rate-limited" => ("rate-limited", "mailbox submission rate exceeded"),
        "session-incarnation-conflict" => (
            "session-incarnation-conflict",
            "recipient incarnation changed",
        ),
        "session-not-found" | "message-not-found" => {
            ("message-not-found", "recipient is unavailable")
        }
        "remote-recipient-not-discovered" => (
            "remote-recipient-not-discovered",
            &*remote::recipient_not_discovered_message(),
        ),
        "remote-messaging-unsupported" => (
            "remote-messaging-unsupported",
            "remote recipient is unavailable",
        ),
        "coordination-lock-timeout" | "coordination-unavailable" => (
            "coordination-unavailable",
            "mailbox coordination is unavailable",
        ),
        "remote-messaging-unavailable" => (
            "remote-messaging-unavailable",
            "mailbox transport is unavailable",
        ),
        _ => (FALLBACK_CODE, "service submission is unavailable"),
    };
    let retryable = matches!(
        code,
        "remote-messaging-unavailable"
            | "coordination-unavailable"
            | "rate-limited"
            | "quota-exceeded"
    );
    let next_action = if code == "mailbox-service-unauthorized" {
        "request_service_admission"
    } else if retryable {
        "retry_same_submission"
    } else {
        "inspect_submission_contract"
    };
    if code == FALLBACK_CODE
        && let Some(service) = service
    {
        warn_submission(service, code, next_action, diagnostic_cause(&data.code));
    }
    let details = json!({"retryable":retryable, "next_action":next_action, "recovery":{"kind": if retryable { "same_idempotency_key" } else { "operator" }}});
    let exit_code = match code {
        "remote-messaging-unavailable"
        | "coordination-unavailable"
        | FALLBACK_CODE
        | "remote-messaging-unsupported" => nils_common::cli_contract::exit::UNAVAILABLE,
        "mailbox-service-request-invalid" | "mailbox-expiry-invalid" => {
            nils_common::cli_contract::exit::USAGE
        }
        _ => nils_common::cli_contract::exit::DATA,
    };
    CliError::with_exit_code(code, message, Some(details), exit_code)
}
fn diagnostic_cause(code: &str) -> &str {
    match code {
        "ambiguous-session-id"
        | "coordination-store-corrupt"
        | "coordination-store-untrusted"
        | "federation-journal-invalid"
        | "session-json-invalid"
        | "session-list-failed"
        | "session-path-escaped"
        | "session-read-failed"
        | "session-record-mismatch"
        | "session-root-unavailable"
        | "unsupported-session-version" => code,
        _ => remote::relay_reason_code(code).unwrap_or("unclassified"),
    }
}

fn warn_submission(service: (&str, &str), code: &str, next_action: &str, cause: &str) {
    let service_ref = digest_bytes(&serde_json::to_vec(&service).expect("string tuple"));
    let _ = writeln!(
        std::io::stderr(),
        "warning: service-send code={code} next_action={next_action} service_ref=sha256:{service_ref} cause={cause}"
    );
}

pub(crate) fn cli_send(
    context: &CliContext,
    args: cli::MessageServiceSendArgs,
) -> Result<Value, CliError> {
    let body = mailbox::read_body(&args.body_file)?;
    let token = credential(&args.credential_file)?;
    let url = remote::daemon_url(context)?;
    let response = remote::client()?
        .post(format!("{}{ROUTE}", url.as_str().trim_end_matches('/')))
        .bearer_auth(token)
        .json(&Submit {
            service_id: args.service,
            service_generation: args.service_generation,
            to_machine: args.to_machine,
            to_session: args.to_session,
            body,
            idempotency_key: args.idempotency_key,
            expires_in: args.expires_in,
            expected_recipient_incarnation: args.expected_recipient_incarnation,
            category: args.category,
        })
        .send()
        .map_err(|_| {
            CliError::unavailable(
                "remote-messaging-unavailable",
                "local mailbox daemon is unavailable",
                None,
            )
        })?;
    remote::local_response(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::fs;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::PathBuf;

    const TOKEN: &str = "fixture-service-credential-0123456789";
    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let credential = temp.path().join("credential");
        let admission = temp.path().join("admission.json");
        fs::write(&credential, TOKEN).unwrap();
        fs::write(&admission, serde_json::to_vec(&json!({"schema_version":"agent-session.mailbox-services.v2","retired":[],"services":[{"service_id":"reporter", "service_generation":"generation-1", "credential_file":credential}]})).unwrap()).unwrap();
        for path in [&credential, &admission] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        (temp, credential, admission)
    }
    #[test]
    fn admission_never_grants_operator_or_other_generation_authority() {
        let (_temp, _credential, admission) = fixture();
        assert!(authenticate(Some(&admission), "reporter", "generation-1", TOKEN, &[]).is_ok());
        for (id, generation, forbidden) in [
            ("missing", "generation-1", vec![]),
            ("reporter", "old", vec![]),
            ("reporter", "generation-1", vec![TOKEN]),
        ] {
            assert_eq!(
                authenticate(Some(&admission), id, generation, TOKEN, &forbidden)
                    .unwrap_err()
                    .code(),
                "mailbox-service-unauthorized"
            );
        }
        assert_eq!(
            authenticate(None, "reporter", "generation-1", TOKEN, &[])
                .unwrap_err()
                .code(),
            "mailbox-service-unauthorized"
        );
    }
    #[test]
    fn service_scope_requires_a_valid_declaration_and_unique_authenticated_credential() {
        let (_temp, credential, file) = fixture();
        let mut document: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let write = |doc: &Value| fs::write(&file, serde_json::to_vec(doc).unwrap()).unwrap();
        let submit = |token| authenticate(Some(&file), "reporter", "generation-1", token, &[]);
        let inbox = || authenticate_inbox(Some(&file), "reporter", "generation-1", TOKEN, &[]);

        document["services"][0]["scope"] = json!("mailbox");
        write(&document);
        assert!(submit(TOKEN).is_ok());
        assert!(inbox().is_ok());

        document["services"][0]["scope"] = json!("board-read-only");
        write(&document);
        assert_eq!(
            submit("incorrect-fixture-service-credential")
                .unwrap_err()
                .code(),
            "mailbox-service-unauthorized"
        );
        assert_eq!(
            submit(TOKEN).unwrap_err().code(),
            "mailbox-service-scope-denied"
        );
        assert_eq!(inbox().unwrap_err().code(), "mailbox-service-scope-denied");

        document["services"].as_array_mut().unwrap().push(json!({
            "service_id":"other", "service_generation":"generation-2",
            "credential_file":credential, "scope":"mailbox"
        }));
        write(&document);
        assert_eq!(inbox().unwrap_err().code(), "mailbox-service-unauthorized");
        assert_eq!(
            authenticate(Some(&file), "other", "generation-2", TOKEN, &[])
                .unwrap_err()
                .code(),
            "mailbox-service-unauthorized"
        );

        document["services"].as_array_mut().unwrap().pop();
        for invalid in [Value::Null, json!("unknown"), json!({"mailbox": null})] {
            document["services"][0]["scope"] = invalid;
            write(&document);
            assert_eq!(inbox().unwrap_err().code(), "mailbox-service-unavailable");
            assert_eq!(
                submit(TOKEN).unwrap_err().code(),
                "mailbox-service-unauthorized"
            );
        }
    }
    #[test]
    fn fifo_credential_is_rejected_without_waiting_for_a_writer() {
        let (_temp, credential, admission) = fixture();
        fs::remove_file(&credential).unwrap();
        let name = std::ffi::CString::new(credential.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            sender
                .send(authenticate(
                    Some(&admission),
                    "reporter",
                    "generation-1",
                    TOKEN,
                    &[],
                ))
                .unwrap()
        });
        let result = receiver.recv_timeout(std::time::Duration::from_secs(1));
        if result.is_err() {
            // Release a regressed blocking reader before asserting; leave no thread or FIFO leak.
            let _writer = fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&credential)
                .unwrap();
        }
        worker.join().unwrap();
        assert!(
            result.is_ok(),
            "unsafe credentials must not block a daemon worker"
        );
        assert_eq!(
            result.unwrap().unwrap_err().code(),
            "mailbox-service-unauthorized"
        );
    }
    #[test]
    fn recovery_is_content_free_even_for_io_or_peer_canaries() {
        let error = recovery(CliError::runtime(
            "unexpected-peer-code",
            "PRIVATE-CANARY-PATH-BODY-TOKEN",
            Some(json!({"body":"PRIVATE-CANARY"})),
        ));
        let data = error.into_inner();
        assert_eq!(data.code, "mailbox-service-unavailable");
        assert!(!data.message.contains("PRIVATE-CANARY"));
        assert!(!data.details.unwrap().to_string().contains("PRIVATE-CANARY"));
    }
}
