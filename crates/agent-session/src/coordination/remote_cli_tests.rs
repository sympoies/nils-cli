use super::super::tests::fixture;
use super::*;
use nils_test_support::http::{HttpResponse, LoopbackServer};
use pretty_assertions::assert_eq;

const DELIVERY: &str = "/sessions/recipient/messages/example/delivery/v1";

fn delivery(
    context: &CliContext,
    build: fn() -> Result<reqwest::blocking::Client, CliError>,
) -> CliError {
    let capability =
        crate::coordination::capability_path(context, "recipient", "recipient-incarnation");
    request_daemon(
        context,
        "recipient",
        Some(&capability),
        DELIVERY,
        None,
        build,
    )
    .unwrap_err()
}

fn assert_unavailable(error: CliError, reason: &str) {
    assert_eq!(error.code(), "remote-messaging-unavailable");
    assert_eq!(error.message(), "remote mailbox service is unavailable");
    assert_eq!(error.details(), Some(&json!({"reason": reason})));
    assert_eq!(error.into_inner().exit_code, 1);
}

#[test]
fn missing_endpoint_identifies_the_failed_step() {
    let (_root, context) = fixture();
    assert_unavailable(delivery(&context, client), "endpoint-missing");
}

#[test]
fn private_endpoint_checks_precede_client_construction() {
    let (_root, context) = fixture();
    let path = context.state_dir.join("coordination/daemon-endpoint.json");
    for (bytes, mode, reason) in [
        ("private contents", 0o644, "endpoint-unreadable"),
        ("private contents", SECRET_FILE_MODE, "endpoint-invalid"),
        (
            r#"{"url":"https://example.invalid/private"}"#,
            SECRET_FILE_MODE,
            "endpoint-invalid",
        ),
        (
            r#"{"url":"http://localhost"}"#,
            SECRET_FILE_MODE,
            "client-build",
        ),
    ] {
        write_atomic(&path, bytes.as_bytes(), mode).unwrap();
        assert_unavailable(delivery(&context, || Err(unavailable())), reason);
    }
}

#[test]
fn connection_refused_and_request_timeout_are_distinct() {
    let (_root, context) = fixture();
    // Nothing listens on a connected client's own port, and the open connection
    // reserves it. macOS ignores attempts on a port that is only bound.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    write_endpoint(&context, peer.local_addr().unwrap(), "local").unwrap();
    assert_unavailable(delivery(&context, daemon_client), "request-connect");

    // The listener accepts connections but never answers.
    write_endpoint(&context, listener.local_addr().unwrap(), "local").unwrap();
    let error = delivery(&context, || {
        Ok(client_builder()
            .no_proxy()
            .timeout(Duration::from_millis(200))
            .build()
            .unwrap())
    });
    assert_unavailable(error, "request-timeout");
}

fn refused(response: HttpResponse) -> CliError {
    let (_root, context) = fixture();
    let server = LoopbackServer::new().unwrap();
    server.add_route("GET", DELIVERY, response);
    write_atomic(
        &context.state_dir.join("coordination/daemon-endpoint.json"),
        json!({"url": server.url()}).to_string().as_bytes(),
        SECRET_FILE_MODE,
    )
    .unwrap();
    let error = delivery(&context, daemon_client);
    assert_eq!(server.take_requests().len(), 1);
    error
}

#[test]
fn unusable_responses_expose_only_the_failed_step() {
    for (response, reason) in [
        // A malformed status line fails before response headers arrive.
        (HttpResponse::new(99, ""), "request-send"),
        (
            HttpResponse::new(200, "invalid chunk").with_header("Transfer-Encoding", "chunked"),
            "response-read",
        ),
        (
            HttpResponse::new(200, " ".repeat(1024 * 1024 + 1)),
            "response-too-large",
        ),
        (
            HttpResponse::new(200, "private upstream text"),
            "response-invalid-json",
        ),
        (
            HttpResponse::new(
                503,
                r#"{"error":{"code":"Bad Code","message":"private upstream text"}}"#,
            ),
            "response-invalid-error",
        ),
    ] {
        assert_unavailable(refused(response), reason);
    }
}

#[test]
fn daemon_unavailable_preserves_its_own_details_and_exit() {
    let body = json!({"error": {
        "code": "remote-messaging-unavailable",
        "message": "daemon refusal",
        "details": {"reason": "daemon-busy", "retryable": false}
    }});
    let error = refused(HttpResponse::new(503, body.to_string()));
    assert_eq!(error.code(), "remote-messaging-unavailable");
    assert_eq!(error.message(), "daemon refusal");
    assert_eq!(error.details(), body.pointer("/error/details"));
    assert_eq!(error.into_inner().exit_code, 65);
}
