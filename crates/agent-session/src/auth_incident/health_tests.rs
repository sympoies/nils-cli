//! A verified recovery waits for its restart, unless the running process itself
//! proves healthy with a turn that began after the incident.
use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

const FAILED_AT: &str = "2030-01-01T00:00:00Z";

fn record() -> SessionRecord {
    let mut record: SessionRecord = serde_json::from_value(json!({
        "schema_version":"agent-session.session.v1", "id":"auth-health", "agent":"claude", "mode":"interactive", "title":null,
        "cwd":"/fixture/repository", "tmux_session":"auth-health", "prompt_file":null, "log_file":null,
        "created_at":"2030-01-01T00:00:00Z", "updated_at":"2030-01-01T00:00:00Z",
        "runtime":{"kind":"tmux", "tmux_session":"auth-health", "generation":1, "started_at":"2030-01-01T00:00:00Z", "launch_id":"runtime-a"}
    })).unwrap();
    record.extra.insert(
        "claude_account_binding".into(),
        json!({
            "schema_version": crate::claude_account::BINDING_SCHEMA_VERSION,
            "selected_account": "alpha",
            "selection_source": "explicit",
            "revision": 1,
            "state": "bound",
            "applied_runtime_id": "runtime-a",
            "config_dir": "/fixture/alpha",
            "updated_at": FAILED_AT,
        }),
    );
    record
}

/// An incident whose verified recovery waits in `deferred_until_idle`.
fn stranded(tmp: &tempfile::TempDir) -> (CliContext, SessionRecord) {
    stranded_at(tmp, FAILED_AT)
}

fn session(tmp: &tempfile::TempDir) -> (CliContext, SessionRecord) {
    let context = CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let record = record();
    fs::create_dir_all(session_dir(&context, &record.id)).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    (context, record)
}

fn stranded_at(tmp: &tempfile::TempDir, failed_at: &str) -> (CliContext, SessionRecord) {
    let (context, record) = session(tmp);
    verified_pending_incident(&context, &record, failed_at);
    (context, record)
}

/// An incident observed at `failed_at` whose verified recovery waits in
/// `deferred_until_idle`.
fn verified_pending_incident(context: &CliContext, record: &SessionRecord, failed_at: &str) {
    observe(
        context,
        record,
        "event",
        AuthSource::ClaudeStopFailure,
        Confidence::Authoritative,
        failed_at,
    )
    .unwrap();
    let mut store = read(context, record).unwrap();
    store.incidents[0].same_account_recovery = Some(
        serde_json::from_value(json!({
            "schema_version": "agent-session.auth-recovery.v1",
            "operation_id": "op",
            "state": "deferred_until_idle",
            "started_at_epoch": 1_893_456_000,
            "deadline_epoch": 1_893_456_120,
            "polls": 0,
            "last_reason": "working",
            "provider_session_id": "p",
            "baseline": null,
            "replacement": null,
            "verification": "verified",
            "new_runtime_incarnation": null,
            "new_runtime_generation": null,
            "reread": "unsupported",
            "unknown_in_flight_effects": [],
            "unknown_operation_count": 0,
            "untracked_effects": "none",
            "replayed": false,
        }))
        .unwrap(),
    );
    save(context, record, &store).unwrap();
}

fn status(context: &CliContext, record: &SessionRecord) -> String {
    read(context, record).unwrap().incidents[0].status.clone()
}

#[test]
fn a_turn_that_began_after_the_incident_heals_a_verified_pending_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    recover_for_turn(
        &context,
        &record,
        "healthy",
        "2030-01-01T05:00:00Z",
        Some("2030-01-01T04:00:00Z"),
    )
    .unwrap();
    assert_eq!(status(&context, &record), "recovered");
}

#[test]
fn a_turn_that_began_before_the_incident_does_not_heal_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    for started in [Some("2029-12-31T23:00:00Z"), None] {
        recover_for_turn(
            &context,
            &record,
            "healthy",
            "2030-01-01T05:00:00Z",
            started,
        )
        .unwrap();
        assert_eq!(status(&context, &record), "auth_failed");
    }
}

#[test]
fn a_pending_account_change_does_not_heal_the_incident() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, mut record) = stranded(&tmp);
    record
        .extra
        .insert("claude_account_next".into(), json!({"account": "beta"}));
    crate::write_session_record(&context, &record).unwrap();
    recover_for_turn(
        &context,
        &record,
        "healthy",
        "2030-01-01T05:00:00Z",
        Some("2030-01-01T04:00:00Z"),
    )
    .unwrap();
    assert_eq!(status(&context, &record), "auth_failed");
}

#[test]
fn a_replacement_runtime_is_not_healed_by_the_old_runtimes_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    let mut replacement = record.clone();
    replacement.runtime.as_mut().unwrap().launch_id = "runtime-b".into();
    replacement.runtime.as_mut().unwrap().generation = 2;
    crate::write_session_record(&context, &replacement).unwrap();
    // The turn belongs to the replaced runtime: the identity check refuses it.
    assert!(
        recover_for_turn(
            &context,
            &record,
            "healthy",
            "2030-01-01T05:00:00Z",
            Some("2030-01-01T04:00:00Z"),
        )
        .is_err()
    );
    assert_eq!(status(&context, &replacement), "auth_failed");
}

#[test]
fn the_start_bound_is_strict_and_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    for started in [Some(FAILED_AT), Some("not-a-time"), Some("")] {
        recover_for_turn(
            &context,
            &record,
            "healthy",
            "2030-01-01T05:00:00Z",
            started,
        )
        .unwrap();
        assert_eq!(status(&context, &record), "auth_failed", "{started:?}");
    }
}

#[test]
fn another_runtime_never_relaxes_the_restart_wait() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    let incident = read(&context, &record).unwrap().incidents.remove(0);
    let started = Some("2030-01-01T04:00:00Z");
    assert!(!recovery::restart_blocks_health(
        &incident, &record, started
    ));
    let mut replacement = record.clone();
    replacement.runtime.as_mut().unwrap().launch_id = "runtime-b".into();
    replacement.runtime.as_mut().unwrap().generation = 2;
    assert!(recovery::restart_blocks_health(
        &incident,
        &replacement,
        started
    ));
}

#[test]
fn an_unbound_account_does_not_heal_so_the_receipt_never_ends_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    let mut unbound = record.clone();
    unbound.extra.remove("claude_account_binding");
    crate::write_session_record(&context, &unbound).unwrap();
    recover_for_turn(
        &context,
        &unbound,
        "healthy",
        "2030-01-01T05:00:00Z",
        Some("2030-01-01T04:00:00Z"),
    )
    .unwrap();
    assert_eq!(status(&context, &unbound), "auth_failed");
}

#[test]
fn a_failure_after_the_heal_quarantines_the_runtime_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    recover_for_turn(
        &context,
        &record,
        "healthy",
        "2030-01-01T05:00:00Z",
        Some("2030-01-01T04:00:00Z"),
    )
    .unwrap();
    assert!(recovery::ensure_input_allowed(&context, &record).is_ok());
    observe(
        &context,
        &record,
        "later-event",
        AuthSource::ClaudeStopFailure,
        Confidence::Authoritative,
        "2030-01-01T06:00:00Z",
    )
    .unwrap();
    assert_eq!(
        recovery::ensure_input_allowed(&context, &record)
            .unwrap_err()
            .code(),
        "auth-quarantined"
    );
}

/// A real hook event on the runtime, so `observe_activity` is exercised.
fn hook_event(context: &CliContext, record: &SessionRecord, id: &str, kind: &str) {
    let event: crate::activity::TurnEvent = serde_json::from_value(json!({
        "schema_version": crate::activity::TURN_EVENT_VERSION,
        "event_id": id,
        "runtime_id": "runtime-a",
        "provider": "claude",
        "provider_session_id": "conversation",
        "provider_turn_id": "turn-1",
        "kind": kind,
        "confidence": "observed",
        "source_kind": "provider_hook",
    }))
    .unwrap();
    crate::activity::ingest_event(context, &record.id, event).unwrap();
}

#[test]
fn a_turn_in_flight_at_the_failure_that_completes_leaves_the_restart_scheduled() {
    // started_at < observed_at <= completed_at: the #4199 case. Only the start
    // bound refuses it, because the completion is after the incident.
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = session(&tmp);
    crate::activity::activate_runtime(&context, &record).unwrap();
    hook_event(&context, &record, "start", "turn_started");
    std::thread::sleep(std::time::Duration::from_millis(20));
    verified_pending_incident(&context, &record, &jiff::Timestamp::now().to_string());
    std::thread::sleep(std::time::Duration::from_millis(20));
    hook_event(&context, &record, "done", "turn_completed");
    let store = read(&context, &record).unwrap();
    assert_eq!(store.incidents[0].status, "auth_failed");
    assert_eq!(
        store.incidents[0]
            .same_account_recovery
            .as_ref()
            .unwrap()
            .state,
        "deferred_until_idle"
    );
}

#[test]
fn a_turn_that_begins_after_the_failure_and_completes_heals_through_the_hook_path() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded_at(&tmp, "2020-01-01T00:00:00Z");
    crate::activity::activate_runtime(&context, &record).unwrap();
    hook_event(&context, &record, "start", "turn_started");
    hook_event(&context, &record, "done", "turn_completed");
    assert_eq!(status(&context, &record), "recovered");
}

#[test]
fn a_bound_account_that_differs_from_the_incident_does_not_heal() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = stranded(&tmp);
    let mut switched = record.clone();
    switched.extra.get_mut("claude_account_binding").unwrap()["selected_account"] = json!("beta");
    crate::write_session_record(&context, &switched).unwrap();
    recover_for_turn(
        &context,
        &switched,
        "healthy",
        "2030-01-01T05:00:00Z",
        Some("2030-01-01T04:00:00Z"),
    )
    .unwrap();
    assert_eq!(status(&context, &switched), "auth_failed");
}
