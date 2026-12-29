//! Exercise the actual daemon, including its stderr writer and HTTP body lifetime.
use super::*;
use pretty_assertions::assert_eq;
use reqwest::blocking::{Client, Response};

fn capture(fixture: &Fixture, count: usize) -> String {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let stderr = fs::read_to_string(fixture.root.join("serve.stderr")).unwrap();
        if stderr.matches("\nmethod=").count() >= count || Instant::now() >= deadline {
            return stderr;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|s| s.starts_with("method="))
        .collect()
}

/// The serve's periodic tmp sweep logs one success line per pass. Its first
/// pass runs on an immediate tick, so the line can land before, during, or
/// after a capture; it is not request traffic and must not fail an
/// exact-output comparison. Match only the success line's exact shape,
/// `session-tmp-sweep: removed=<usize> retained=<usize>`; look-alikes such
/// as `warning: session-tmp-sweep-failed` are left for the comparison.
fn is_tmp_sweep_line(line: &str) -> bool {
    let Some((removed, retained)) = line
        .strip_prefix("session-tmp-sweep: removed=")
        .and_then(|rest| rest.split_once(" retained="))
    else {
        return false;
    };
    removed.parse::<usize>().is_ok() && retained.parse::<usize>().is_ok()
}

fn check(line: &str, expected: &str) {
    let (fields, duration) = line.split_once(" duration_ms=").unwrap();
    assert_eq!(fields, expected);
    assert!(duration.parse::<u64>().is_ok());
}

fn size(response: Response, status: u16) -> usize {
    assert_eq!(response.status().as_u16(), status);
    response.bytes().unwrap().len()
}

#[test]
fn refused_prompt_logs_only_the_template_and_response_metrics() {
    let fixture = Fixture::new();
    let serve = fixture.serve(&[], None);
    let response = Client::new()
        .post(format!(
            "http://{}/sessions/path-canary/prompt/v2?input=query-canary",
            serve.addr
        ))
        .bearer_auth("token-canary")
        .header("x-private", "header-canary")
        .json(&json!({"text":"body-canary","expected_session_incarnation":"incarnation-canary"}))
        .send()
        .unwrap();
    let bytes = size(response, 401);
    let stderr = capture(&fixture, 1);
    for value in [
        "path-canary",
        "query-canary",
        "token-canary",
        "header-canary",
        "body-canary",
        "incarnation-canary",
        "missing or invalid bearer token",
    ] {
        assert!(!stderr.contains(value), "leaked {value} in stderr");
    }
    let entries = lines(&stderr);
    assert_eq!(entries.len(), 1);
    check(
        entries[0],
        &format!("method=POST route=/sessions/{{id}}/prompt/v2 status=401 bytes={bytes}"),
    );
}

#[test]
fn unmatched_paths_and_extension_methods_are_never_echoed() {
    let fixture = Fixture::new();
    let serve = fixture.serve(&[], None);
    let client = Client::new();
    let url = format!("http://{}", serve.addr);
    let missing = size(
        client.get(format!("{url}/unknown-canary")).send().unwrap(),
        404,
    );
    let refused = size(
        client
            .request("METHOD-CANARY".parse().unwrap(), format!("{url}/healthz"))
            .send()
            .unwrap(),
        405,
    );
    let stderr = capture(&fixture, 2);
    for value in ["unknown-canary", "METHOD-CANARY"] {
        assert!(!stderr.contains(value), "leaked {value} in stderr");
    }
    let entries = lines(&stderr);
    assert_eq!(entries.len(), 2);
    check(
        entries[0],
        &format!("method=GET route=- status=404 bytes={missing}"),
    );
    check(
        entries[1],
        &format!("method=- route=/healthz status=405 bytes={refused}"),
    );
}

#[test]
fn health_completes_while_the_event_stream_waits_for_disconnect() {
    let fixture = Fixture::new();
    let serve = fixture.serve(&[], None);
    let client = Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let url = format!("http://{}", serve.addr);
    let mut stream = client
        .get(format!("{url}/activity/events"))
        .bearer_auth(OPERATOR)
        .send()
        .unwrap();
    assert_eq!(stream.status().as_u16(), 200);
    stream.read_exact(&mut [0]).unwrap();
    let bytes = size(client.get(format!("{url}/healthz")).send().unwrap(), 200);
    let stderr = capture(&fixture, 1);
    let entries = lines(&stderr);
    assert_eq!(entries.len(), 1);
    check(
        entries[0],
        &format!("method=GET route=/healthz status=200 bytes={bytes}"),
    );
    drop(stream);
    let stderr = capture(&fixture, 2);
    assert!(!stderr.contains(OPERATOR));
    let entries = lines(&stderr);
    assert_eq!(entries.len(), 2);
    let (fields, rest) = entries[1].split_once(" bytes=").unwrap();
    assert_eq!(fields, "method=GET route=/activity/events status=200");
    let (bytes, duration) = rest.split_once(" duration_ms=").unwrap();
    assert!(bytes.parse::<u64>().unwrap() > 0);
    assert!(duration.parse::<u64>().is_ok());
}

#[test]
fn concurrent_requests_keep_prompt_receipt_errors_and_request_lines_intact() {
    const PROMPTS: usize = 64;
    const CHECKS: usize = 256;
    let fixture = Fixture::new();
    let serve = fixture.serve(&[], None);
    let startup = capture(&fixture, 0);
    let client = Client::new();
    let url = format!("http://{}", serve.addr);
    let mut expected = thread::scope(|scope| {
        let health = scope.spawn(|| {
            let mut lines = Vec::new();
            for _ in 0..CHECKS {
                let bytes = size(client.get(format!("{url}/healthz")).send().unwrap(), 200);
                lines.push(format!(
                    "method=GET route=/healthz status=200 bytes={bytes}"
                ));
            }
            lines
        });
        let mut lines = Vec::new();
        for i in 0..PROMPTS {
            // Each new receipt produces its own diagnostic, unlike a replay.
            let id = format!("empty-input-{i}");
            let response = client
                .post(format!("{url}/sessions/{SESSION}/prompt/v2"))
                .bearer_auth(OPERATOR)
                .json(&json!({
                    "text":" ", "expected_session_incarnation":INCARNATION,
                    "request_id":id, "require_idle":true
                }))
                .send()
                .unwrap();
            let bytes = size(response, 400);
            lines.push(format!(
                "prompt-receipt request={id} status=400 code=empty-prompt"
            ));
            lines.push(format!(
                "method=POST route=/sessions/{{id}}/prompt/v2 status=400 bytes={bytes}"
            ));
        }
        lines.extend(health.join().unwrap());
        lines
    });

    let stderr = capture(&fixture, PROMPTS + CHECKS);
    let output = stderr.strip_prefix(&startup).unwrap();
    assert!(output.ends_with('\n'));
    let mut actual = Vec::new();
    for line in output.lines() {
        if is_tmp_sweep_line(line) {
            // Periodic maintenance, not request or receipt traffic.
            continue;
        }
        if line.starts_with("method=") {
            let (fields, duration) = line.split_once(" duration_ms=").unwrap();
            assert!(duration.parse::<u64>().is_ok(), "{line}");
            actual.push(fields.to_owned());
        } else {
            actual.push(line.to_owned());
        }
    }
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn tmp_sweep_line_match_is_exact() {
    for line in [
        "session-tmp-sweep: removed=0 retained=0",
        "session-tmp-sweep: removed=3 retained=12",
    ] {
        assert!(is_tmp_sweep_line(line), "{line}");
    }
    for line in [
        "warning: session-tmp-sweep-failed",
        "session-tmp-sweep: removed=0",
        "session-tmp-sweep: retained=0 removed=0",
        "session-tmp-sweep: removed=-1 retained=0",
        "session-tmp-sweep: removed=0 retained=0 extra",
        "xsession-tmp-sweep: removed=0 retained=0",
        "method=GET route=/healthz status=200 bytes=350 duration_ms=1",
        "prompt-receipt request=empty-input-0 status=400 code=empty-prompt",
    ] {
        assert!(!is_tmp_sweep_line(line), "{line}");
    }
}
