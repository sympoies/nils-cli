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

fn capture(context: &CliContext, record: &SessionRecord, text: Option<&str>) {
    use std::os::unix::process::ExitStatusExt;
    sample_pane(
        context,
        record,
        &mut PanePoll::default(),
        None,
        jiff::Timestamp::now(),
        || {
            let text = text.ok_or(std::io::ErrorKind::TimedOut)?;
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: text.as_bytes().to_vec(),
                stderr: Vec::new(),
            })
        },
    )
    .unwrap();
}

fn list_row(context: &CliContext, record: &SessionRecord) -> Value {
    serde_json::to_value(crate::session_view(
        context,
        record,
        Some("running".into()),
        Some(Path::new("unused")),
    ))
    .unwrap()
}

#[test]
fn native_hook_survives_pane_observations_until_runtime_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, mut record) = session(&tmp);
    crate::activity::activate_runtime(&context, &record).unwrap();
    hook_event(&context, &record, "start", "turn_started");
    for text in [Some("idle"), None] {
        capture(&context, &record, text);
        let row = list_row(&context, &record);
        assert_eq!(row["auth_detection_health"], "structured");
        assert!(row.get("auth_detection_detail").is_none());
        assert!(row.get("auth_incident").is_none());
    }
    tick(
        &context,
        &record,
        Path::new("unused"),
        "fixture",
        &mut TerminalObservation::Unavailable,
    )
    .unwrap();
    assert_eq!(
        detection_health(&context, &record).as_deref(),
        Some("structured")
    );

    capture(
        &context,
        &record,
        Some("⎿  Invalid authentication credentials · Please run /login\n❯"),
    );
    let row = list_row(&context, &record);
    assert_eq!(row["auth_detection_health"], "structured");
    assert_eq!(row["auth_incident"]["source"], "terminal_pattern");
    assert_eq!(row["auth_incident"]["confidence"], "inferred");

    let runtime = record.runtime.as_mut().unwrap();
    runtime.launch_id = "replacement".into();
    runtime.generation += 1;
    crate::write_session_record(&context, &record).unwrap();
    capture(&context, &record, Some("idle"));
    assert_eq!(
        list_row(&context, &record)["auth_detection_health"],
        "degraded_terminal_fallback"
    );
}

#[test]
fn carried_failed_turn_does_not_prove_a_replacement_hook_works() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, mut record) = session(&tmp);
    crate::activity::activate_runtime(&context, &record).unwrap();
    assert!(crate::activity::ingest_provider_hook_input(
        &context,
        crate::AgentKind::Claude,
        None,
        crate::activity::ProviderHookInput {
            id: &record.id,
            runtime_id: "runtime-a",
            payload: br#"{"hook_event_name":"StopFailure","error":"authentication_failed","session_id":"conversation"}"#,
            attention_authority: None,
        },
    ).unwrap());
    assert_eq!(
        list_row(&context, &record)["auth_detection_health"],
        "structured"
    );
    let runtime = record.runtime.as_mut().unwrap();
    runtime.launch_id = "replacement".into();
    runtime.generation += 1;
    crate::write_session_record(&context, &record).unwrap();
    crate::activity::activate_runtime(&context, &record).unwrap();
    sample(
        &context,
        &record,
        Path::new("unused"),
        &mut PanePoll::default(),
    )
    .unwrap();
    let carried = list_row(&context, &record);
    assert!(carried["auth_detection_health"] != "structured");
    assert_eq!(carried["auth_incident"]["source"], "claude_stop_failure");
    fs::write(
        session_dir(&context, &record.id).join("activity.replay.bin"),
        b"invalid",
    )
    .unwrap();
    let row = list_row(&context, &record);
    assert_eq!(
        row["turn_state"]["diagnostic"]["reason"],
        "activity_state_unavailable"
    );
    assert_eq!(row["auth_incident"], carried["auth_incident"]);
    assert!(row["auth_detection_health"] != "structured");
}

#[test]
fn later_codex_turn_preserves_only_a_current_runtime_failure_as_evidence() {
    for replace in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (context, mut record) = session(&tmp);
        record.agent = "codex".into();
        record.extra.clear();
        crate::write_session_record(&context, &record).unwrap();
        crate::activity::activate_runtime(&context, &record).unwrap();
        let emit = |record: &SessionRecord, turn: &str, kind: &str| {
            let event = serde_json::from_value(json!({
                "schema_version": crate::activity::TURN_EVENT_VERSION,
                "event_id": kind,
                "runtime_id": record.runtime.as_ref().unwrap().launch_id,
                "provider": "codex",
                "provider_session_id": "conversation",
                "provider_turn_id": turn,
                "kind": kind,
                "failure_reason": (kind == "turn_failed").then_some("authentication"),
                "confidence": "authoritative",
                "source_kind": "provider_hook",
            }))
            .unwrap();
            crate::activity::ingest_event(&context, &record.id, event).unwrap();
        };
        emit(&record, "first", "turn_failed");
        assert_eq!(
            list_row(&context, &record)["auth_detection_health"],
            "structured"
        );
        if replace {
            let runtime = record.runtime.as_mut().unwrap();
            runtime.launch_id = "replacement".into();
            runtime.generation += 1;
            crate::write_session_record(&context, &record).unwrap();
            crate::activity::activate_runtime(&context, &record).unwrap();
            sample(
                &context,
                &record,
                Path::new("unused"),
                &mut PanePoll::default(),
            )
            .unwrap();
        }
        emit(&record, "next", "turn_started");
        emit(&record, "next", "turn_completed");
        let row = list_row(&context, &record);
        assert_eq!(row["turn_state"]["last_turn"]["outcome"], "completed");
        assert_eq!(row["auth_incident"]["source"], "codex_app_server");
        assert_eq!(row["auth_detection_health"] == "structured", !replace);
    }
}

#[test]
fn missing_native_evidence_explains_degradation_on_list_and_board() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = session(&tmp);
    crate::activity::activate_runtime(&context, &record).unwrap();
    for (text, expected) in [
        (Some("idle"), "degraded_terminal_fallback"),
        (None, "degraded_source_unavailable"),
    ] {
        capture(&context, &record, text);
        let row = list_row(&context, &record);
        let board = crate::board::project_record(&row, "fixture", None, false).unwrap();
        for value in [&row, &board] {
            assert_eq!(value["auth_detection_health"], expected);
            let detail = &value["auth_detection_detail"];
            assert_eq!(detail["reason"], "native_source_unconfirmed");
            assert_eq!(detail["remedy"], "check_hooks_and_restart_if_missing");
        }
    }
}

#[test]
fn native_hook_cannot_mask_queue_or_store_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, record) = session(&tmp);
    crate::activity::activate_runtime(&context, &record).unwrap();
    hook_event(&context, &record, "start", "turn_started");
    let mut store = read(&context, &record).unwrap();
    store.detection_health = Some("degraded_queue_capacity".into());
    save(&context, &record, &store).unwrap();
    for text in [Some("idle"), None] {
        capture(&context, &record, text);
        assert_eq!(
            detection_health(&context, &record).as_deref(),
            Some("degraded_queue_capacity")
        );
    }
    tick(
        &context,
        &record,
        Path::new("unused"),
        "fixture",
        &mut TerminalObservation::Unavailable,
    )
    .unwrap();
    assert_eq!(
        detection_health(&context, &record).as_deref(),
        Some("degraded_queue_capacity")
    );
    fs::write(session_dir(&context, &record.id).join(FILE), b"invalid").unwrap();
    assert_eq!(
        list_row(&context, &record)["auth_detection_health"],
        "degraded_store_unavailable"
    );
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
