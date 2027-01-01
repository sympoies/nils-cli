//! A start whose session exists must never read as "not started".
use super::*;
use pretty_assertions::assert_eq;

/// Exit code of `start --via-console` when the session exists but a later step failed.
const CREATED_WITH_ERRORS_EXIT: i32 = 20;

fn operation_id() -> &'static str {
    static ID: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        uuid::Uuid::from_u128((ms << 80) | (7 << 76) | (2 << 62) | 3).to_string()
    });
    ID.as_str()
}

fn account_refusal() -> Value {
    json!({"ok":false,"error":{"code":"example-account-step-refused","message":"account step refused",
        "details":{"created_session_id":"created-child","prompt":"fixture-sensitive-text"}}})
}

fn start_args(format: &'static str) -> Vec<&'static str> {
    vec![
        "--agent",
        "claude",
        "--account",
        "fixture-account",
        "--operation-id",
        operation_id(),
        "--format",
        format,
    ]
}

#[test]
fn refusal_after_creation_returns_the_session_id_and_a_distinct_status() {
    let fixture = Fixture::new();
    let aggregator = Aggregator::start();
    let _serve = fixture.serve(&[], Some(&aggregator));
    aggregator.reply_json(409, &account_refusal());
    let output = fixture.start_via_console(&start_args("json"), true);
    assert_eq!(
        output.code,
        CREATED_WITH_ERRORS_EXIT,
        "{}",
        output.stdout_text()
    );
    let error = error_of(&output);
    assert_eq!(error["code"], "example-account-step-refused");
    assert_eq!(error["details"]["outcome"], "created_with_errors");
    assert_eq!(error["details"]["created_session_id"], "created-child");
    assert_eq!(error["details"]["safe_to_retry"], false);
    assert!(!output.stdout_text().contains("fixture-sensitive-text"));

    let text = fixture.start_via_console(&start_args("text"), true);
    assert_eq!(text.code, CREATED_WITH_ERRORS_EXIT);
    assert!(
        text.stderr_text().contains("created-child"),
        "{}",
        text.stderr_text()
    );
}

#[test]
fn retry_with_the_same_operation_id_reports_the_same_session_once() {
    let fixture = Fixture::new();
    let aggregator = Aggregator::start();
    let _serve = fixture.serve(&[], Some(&aggregator));
    aggregator.reply_json(409, &account_refusal());
    for _ in 0..2 {
        let output = fixture.start_via_console(&start_args("json"), true);
        assert_eq!(
            output.code,
            CREATED_WITH_ERRORS_EXIT,
            "{}",
            output.stdout_text()
        );
        let error = error_of(&output);
        assert_eq!(error["details"]["outcome"], "created_with_errors");
        assert_eq!(error["details"]["created_session_id"], "created-child");
    }
    assert_eq!(
        aggregator.seen().len(),
        1,
        "retry must not create a second session"
    );
}

#[test]
fn refusal_before_creation_keeps_the_not_created_contract() {
    let fixture = Fixture::new();
    let aggregator = Aggregator::start();
    let _serve = fixture.serve(&[], Some(&aggregator));
    aggregator.reply_json(
        409,
        &json!({"ok":false,"error":{"code":"agent-profile-unavailable","message":"no profile"}}),
    );
    let output = fixture.start_via_console(&start_args("json"), true);
    assert_eq!(output.code, 1, "{}", output.stdout_text());
    let error = error_of(&output);
    assert_eq!(error["code"], "agent-profile-unavailable");
    assert!(
        error["details"].get("created_session_id").is_none(),
        "{error}"
    );
    assert!(error["details"].get("outcome").is_none(), "{error}");
}

#[test]
fn unrecordable_outcome_after_creation_keeps_the_created_with_errors_envelope() {
    let fixture = Fixture::new();
    let aggregator = Aggregator::start();
    let _serve = fixture.serve(&[], Some(&aggregator));
    aggregator.reply_json(409, &account_refusal());
    // The daemon holds no lock during the aggregator call: make the receipt unwritable meanwhile.
    let coordination = fixture.state_dir.join("coordination");
    aggregator.before_reply(move || {
        for entry in fs::read_dir(&coordination).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("console-start-") && name.ends_with(".json") {
                fs::remove_file(entry.path()).unwrap();
                fs::create_dir_all(entry.path().join("blocked")).unwrap();
            }
        }
    });
    let output = fixture.start_via_console(&start_args("json"), true);
    assert_eq!(
        output.code,
        CREATED_WITH_ERRORS_EXIT,
        "{}",
        output.stdout_text()
    );
    let error = error_of(&output);
    assert_eq!(error["details"]["outcome"], "created_with_errors");
    assert_eq!(error["details"]["created_session_id"], "created-child");
    assert_eq!(error["details"]["failure_cause"], "persist_failed");
    assert_eq!(aggregator.seen().len(), 1);
}

fn fresh_operation_id(seq: u128) -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    uuid::Uuid::from_u128((ms << 80) | (7 << 76) | (2 << 62) | (100 + seq)).to_string()
}

#[test]
fn create_outcome_unknown_keeps_error_session_id_and_reconciles_without_recreating() {
    let cases = [
        (
            "edge-created-child",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create failed after registering session",
                    "session_id": "edge-created-child"
                }
            }),
        ),
        (
            "edge-created-child-with-incarnation",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create failed after registering session",
                    "session_id": "edge-created-child-with-incarnation",
                    "session_incarnation": "inc-fixture-1"
                }
            }),
        ),
    ];
    for (idx, (expected_id, body)) in cases.iter().enumerate() {
        let fixture = Fixture::new();
        let aggregator = Aggregator::start();
        let _serve = fixture.serve(&[], Some(&aggregator));
        aggregator.reply_json(502, body);
        let op = fresh_operation_id(idx as u128);
        let output = fixture.start_via_console(
            &[
                "--agent",
                "claude",
                "--operation-id",
                &op,
                "--format",
                "json",
            ],
            true,
        );
        assert_eq!(
            output.code,
            CREATED_WITH_ERRORS_EXIT,
            "case {idx}: {}",
            output.stdout_text()
        );
        let error = error_of(&output);
        assert_eq!(error["code"], "console-start-unavailable");
        assert_eq!(error["details"]["created_session_id"], *expected_id);
        assert_eq!(error["details"]["outcome"], "created_with_errors");
        assert_eq!(error["details"]["safe_to_retry"], false);
        assert_eq!(error["details"]["recovery"]["safe_to_retry"], false);

        let reconciled = fixture.start_via_console(
            &["--operation-id", &op, "--reconcile", "--format", "json"],
            true,
        );
        assert_eq!(reconciled.code, 0, "{}", reconciled.stdout_text());
        let data = &reconciled.stdout_json()["data"];
        assert_eq!(data["session"]["id"], *expected_id);
        assert_eq!(data["reconciliation"]["state"], "created_with_errors");
        assert_eq!(data["reconciliation"]["safe_to_retry"], false);
        assert_eq!(
            aggregator.seen().len(),
            1,
            "reconcile must return the recorded session ID without calling the aggregator again"
        );
    }
}

#[test]
fn create_outcome_unknown_missing_malformed_conflicting_or_codeless_502_stays_unconfirmed() {
    let cases = [
        (
            "missing_id",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create outcome unknown"
                }
            }),
        ),
        (
            "malformed_session_id",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create outcome unknown",
                    "session_id": "bad id/with spaces"
                }
            }),
        ),
        (
            "empty_session_id",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create outcome unknown",
                    "session_id": ""
                }
            }),
        ),
        (
            "conflicting_ids",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create outcome unknown",
                    "session_id": "edge-session-a",
                    "details": {
                        "created_session_id": "details-session-b"
                    }
                }
            }),
        ),
        (
            "conflicting_with_malformed_details_id",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create outcome unknown",
                    "session_id": "edge-session-a",
                    "details": {
                        "created_session_id": "bad id!"
                    }
                }
            }),
        ),
        (
            "codeless_error_object_502",
            json!({
                "ok": false,
                "error": {
                    "message": "bad gateway"
                }
            }),
        ),
        (
            "codeless_top_level_message_502",
            json!({
                "message": "bad gateway"
            }),
        ),
        (
            "codeless_502_with_session_id",
            json!({
                "ok": false,
                "error": {
                    "message": "bad gateway",
                    "session_id": "ignored-session"
                }
            }),
        ),
    ];
    for (idx, (label, body)) in cases.iter().enumerate() {
        assert_ambiguous_start(label, 502, body, 200 + idx as u128);
    }
}

#[test]
fn create_outcome_unknown_409_ignores_session_id() {
    assert_ambiguous_start(
        "non_502",
        409,
        &json!({"error":{"code":"create-outcome-unknown","session_id":"edge-child"}}),
        501,
    );
}

#[test]
fn create_outcome_unknown_502_rejects_null_session_id() {
    assert_ambiguous_start(
        "null_session_id",
        502,
        &json!({"error":{
            "code":"create-outcome-unknown",
            "session_id":null,
            "details":{"created_session_id":"details-child"}
        }}),
        502,
    );
}

#[test]
fn create_outcome_unknown_502_rejects_null_created_session_id() {
    assert_ambiguous_start(
        "null_created_session_id",
        502,
        &json!({"error":{
            "code":"create-outcome-unknown",
            "session_id":"edge-child",
            "details":{"created_session_id":null}
        }}),
        503,
    );
}

fn assert_ambiguous_start(label: &str, status: u16, body: &Value, seq: u128) {
    let fixture = Fixture::new();
    let aggregator = Aggregator::start();
    let _serve = fixture.serve(&[], Some(&aggregator));
    aggregator.reply_json(status, body);
    let op = fresh_operation_id(seq);
    let output = fixture.start_via_console(
        &[
            "--agent",
            "claude",
            "--operation-id",
            &op,
            "--format",
            "json",
        ],
        true,
    );
    assert_eq!(output.code, 1, "{label}: {}", output.stdout_text());
    let error = error_of(&output);
    assert!(
        error["details"].get("created_session_id").is_none(),
        "{label}: {error}"
    );
    assert!(
        error["details"].get("outcome").is_none(),
        "{label}: {error}"
    );

    let reconciled = fixture.start_via_console(
        &["--operation-id", &op, "--reconcile", "--format", "json"],
        true,
    );
    assert_eq!(reconciled.code, 0, "{label}: {}", reconciled.stdout_text());
    let data = &reconciled.stdout_json()["data"];
    assert_eq!(data["reconciliation"]["state"], "ambiguous", "{label}");
    assert_eq!(data["reconciliation"]["safe_to_retry"], false, "{label}");
    assert!(data.get("session").is_none(), "{label}: {data}");
}

#[test]
fn other_error_codes_do_not_accept_error_session_id() {
    let cases = [
        (502, "console-start-unavailable", "ignored-unavailable-id"),
        (409, "agent-profile-unavailable", "ignored-profile-id"),
        (409, "example-account-step-refused", "ignored-refusal-id"),
    ];
    for (idx, (status, code, session_id)) in cases.iter().enumerate() {
        let fixture = Fixture::new();
        let aggregator = Aggregator::start();
        let _serve = fixture.serve(&[], Some(&aggregator));
        aggregator.reply_json(
            *status,
            &json!({
                "ok": false,
                "error": {
                    "code": code,
                    "message": "upstream failure",
                    "session_id": session_id
                }
            }),
        );
        let op = fresh_operation_id(300 + idx as u128);
        let output = fixture.start_via_console(
            &[
                "--agent",
                "claude",
                "--operation-id",
                &op,
                "--format",
                "json",
            ],
            true,
        );
        assert_eq!(output.code, 1, "{code}: {}", output.stdout_text());
        let error = error_of(&output);
        assert_eq!(error["code"], *code, "{code}: {error}");
        assert!(
            error["details"].get("created_session_id").is_none(),
            "{code}: {error}"
        );
        assert!(error["details"].get("outcome").is_none(), "{code}: {error}");
    }
}

#[test]
fn details_created_session_id_keeps_its_behavior_including_matching_session_id() {
    let cases = [
        (
            "details_only_on_create_outcome_unknown",
            "details-only-child",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create failed after registering session",
                    "details": {
                        "created_session_id": "details-only-child"
                    }
                }
            }),
        ),
        (
            "matching_session_id_and_details_id",
            "matching-child",
            json!({
                "ok": false,
                "error": {
                    "code": "create-outcome-unknown",
                    "message": "create failed after registering session",
                    "session_id": "matching-child",
                    "details": {
                        "created_session_id": "matching-child"
                    }
                }
            }),
        ),
        (
            "other_code_uses_details_id_and_ignores_session_id",
            "unavailable-details-child",
            json!({
                "ok": false,
                "error": {
                    "code": "console-start-unavailable",
                    "message": "unavailable after create",
                    "session_id": "ignored-other-id",
                    "details": {
                        "created_session_id": "unavailable-details-child"
                    }
                }
            }),
        ),
    ];
    for (idx, (label, expected_id, body)) in cases.iter().enumerate() {
        let fixture = Fixture::new();
        let aggregator = Aggregator::start();
        let _serve = fixture.serve(&[], Some(&aggregator));
        aggregator.reply_json(502, body);
        let op = fresh_operation_id(400 + idx as u128);
        let output = fixture.start_via_console(
            &[
                "--agent",
                "claude",
                "--operation-id",
                &op,
                "--format",
                "json",
            ],
            true,
        );
        assert_eq!(
            output.code,
            CREATED_WITH_ERRORS_EXIT,
            "{label}: {}",
            output.stdout_text()
        );
        let error = error_of(&output);
        assert_eq!(error["code"], "console-start-unavailable", "{label}");
        assert_eq!(
            error["details"]["created_session_id"], *expected_id,
            "{label}"
        );
        assert_eq!(
            error["details"]["outcome"], "created_with_errors",
            "{label}"
        );
        assert_eq!(error["details"]["safe_to_retry"], false, "{label}");
        assert_eq!(
            error["details"]["recovery"]["safe_to_retry"], false,
            "{label}"
        );

        let reconciled = fixture.start_via_console(
            &["--operation-id", &op, "--reconcile", "--format", "json"],
            true,
        );
        assert_eq!(reconciled.code, 0, "{label}: {}", reconciled.stdout_text());
        let data = &reconciled.stdout_json()["data"];
        assert_eq!(data["session"]["id"], *expected_id, "{label}");
        assert_eq!(
            data["reconciliation"]["state"], "created_with_errors",
            "{label}"
        );
        assert_eq!(aggregator.seen().len(), 1, "{label}");
    }
}
