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
