//! The operator recheck of a failed current runtime performs the guarded
//! same-account restart once a strictly newer publication exists, and reports
//! every other outcome with the fixed recheck state.
use super::*;
use pretty_assertions::{assert_eq, assert_ne};

/// The fixture envelope's publication time, normalized to RFC 3339 UTC.
const PUBLISHED_AT: &str = "2030-01-01T00:00:00Z";

fn operator_recheck(context: &CliContext, tmux: &Path) -> Result<Value, CliError> {
    crate::session_account::switch_unjournaled(context, ID, "alpha", None, tmux)
        .map(|result| serde_json::to_value(result).unwrap())
}

fn stores(context: &CliContext) -> (Vec<u8>, Vec<u8>) {
    let dir = crate::session_dir(context, ID);
    (
        fs::read(dir.join("auth-incidents.json")).unwrap(),
        fs::read(dir.join("session.json")).unwrap(),
    )
}

fn assert_no_lifecycle_effects(root: &Path, before: &str) {
    let effects = &log(root)[before.len()..];
    assert!(!effects.contains("kill-session"), "{effects}");
    assert!(!effects.contains("new-session"), "{effects}");
    assert!(!effects.contains("paste-buffer"), "{effects}");
}

#[test]
fn operator_recheck_restarts_failed_runtime_after_newer_publication() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = quarantined(&context, tmp.path(), &tmux);
    crate::auth_incident::tick(
        &context,
        &record,
        &tmux,
        "fixture",
        &mut crate::auth_incident::TerminalObservation::Absent,
    )
    .unwrap();
    publish(tmp.path(), 2);
    let launch = launch_id(&record).unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch);
    let result = operator_recheck(&context, &tmux);
    watcher.join().unwrap();
    let result = result.unwrap();
    let replacement = load_session_record(&context, ID).unwrap();
    let new_launch = launch_id(&replacement).unwrap();
    assert_ne!(new_launch, launch);
    assert_eq!(result["session_incarnation"], new_launch);
    assert_eq!(
        result["auth_recheck"],
        json!({
            "state": "restarted",
            "restart_performed": true,
            "last_published_at": PUBLISHED_AT,
            "runtime_incarnation": new_launch,
        })
    );
    assert_eq!(
        crate::claude_account::generation::baseline(&replacement)
            .unwrap()
            .version
            .generation,
        "2"
    );
    assert_eq!(
        serde_json::to_value(&replacement.provider_resume).unwrap(),
        serde_json::to_value(&record.provider_resume).unwrap()
    );
    assert_eq!(
        crate::claude_account::view_for_record(&replacement)
            .unwrap()
            .selected_account
            .as_deref(),
        Some("alpha")
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("pasted-input")).unwrap(),
        "/exit"
    );
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &replacement).is_ok());
    // Readiness is not provider health: the failed incident keeps its evidence.
    assert_eq!(
        incident_store(&context)["incidents"][0]["status"],
        "auth_failed"
    );
    super::super::guarded_send::assert_submitted(&context, tmp.path(), &tmux, &replacement);
    super::super::guarded_send::assert_retained_after_tick(&context, &tmux, &replacement);
}

#[test]
fn operator_recheck_defers_restart_while_the_composer_holds_a_draft() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = quarantined(&context, tmp.path(), &tmux);
    publish(tmp.path(), 2);
    fs::write(
        tmp.path().join("screen"),
        "────────────────────\n❯ synthetic draft\n────────────────────\n  status\n",
    )
    .unwrap();
    let before = log(tmp.path());
    let stores_before = stores(&context);
    let error = operator_recheck(&context, &tmux).unwrap_err();
    assert_eq!(error.code(), "claude-account-recheck-refused");
    let details = error.details().unwrap();
    assert_eq!(details["reason"], "runtime_adoption_required");
    assert_eq!(details["state"], "restart_deferred");
    assert_eq!(details["blocking_reason"], "composer_not_empty");
    assert_eq!(details["restart_performed"], false);
    assert_eq!(details["last_published_at"], PUBLISHED_AT);
    assert_eq!(details["next_action"], "restart_same_account");
    assert_eq!(stores(&context), stores_before);
    assert_no_lifecycle_effects(tmp.path(), &before);
    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(launch_id(&current), launch_id(&record));
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_err());
}

#[test]
fn operator_recheck_waits_for_credential_sync_with_the_last_publication_time() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = quarantined(&context, tmp.path(), &tmux);
    // A complete publication that is not newer than the failed launch's: the
    // same generation under another snapshot.
    let republished = crate::claude_account::generation::tests::envelope(1)
        .to_string()
        .replace(
            "30000000-0000-4000-8000-000000000001",
            "30000000-0000-4000-8000-000000000009",
        );
    fs::write(tmp.path().join("credential-state.json"), republished).unwrap();
    let before = log(tmp.path());
    let stores_before = stores(&context);
    let error = operator_recheck(&context, &tmux).unwrap_err();
    assert_eq!(error.code(), "claude-account-recheck-refused");
    let details = error.details().unwrap();
    assert_eq!(details["reason"], "credentials_not_republished");
    assert_eq!(details["state"], "waiting_for_credential_sync");
    assert_eq!(details["restart_performed"], false);
    assert_eq!(details["last_published_at"], PUBLISHED_AT);
    assert!(details.get("blocking_reason").is_none(), "{details}");
    assert_eq!(stores(&context), stores_before);
    assert_no_lifecycle_effects(tmp.path(), &before);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
}

#[test]
fn operator_recheck_releases_a_carried_quarantine_without_restarting() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = quarantined(&context, tmp.path(), &tmux);
    let mut replacement = record.clone();
    let runtime = replacement.runtime.as_mut().unwrap();
    runtime.launch_id = "replacement-runtime".into();
    runtime.generation += 1;
    replacement.extra.get_mut("claude_account_binding").unwrap()["applied_runtime_id"] =
        json!("replacement-runtime");
    crate::write_session_record(&context, &replacement).unwrap();
    let path = crate::session_dir(&context, ID).join("auth-incidents.json");
    let mut store = incident_store(&context);
    store["incidents"][0]["failover"]["new_runtime_incarnation"] = json!("replacement-runtime");
    store["incidents"][0]["failover"]["new_runtime_generation"] =
        json!(replacement.runtime.as_ref().unwrap().generation);
    fs::write(path, serde_json::to_vec(&store).unwrap()).unwrap();
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &replacement).is_err());
    publish(tmp.path(), 2);
    let before = log(tmp.path());
    let result = operator_recheck(&context, &tmux).unwrap();
    assert_eq!(
        result["auth_recheck"],
        json!({
            "state": "released",
            "restart_performed": false,
            "last_published_at": PUBLISHED_AT,
            "runtime_incarnation": "replacement-runtime",
        })
    );
    let store = incident_store(&context);
    assert_eq!(store["incidents"][0]["status"], "recovered", "{store}");
    assert_eq!(
        store["incidents"][0]["recovery_result"],
        "credentials_refreshed"
    );
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &replacement).is_ok());
    assert_no_lifecycle_effects(tmp.path(), &before);
}

#[test]
fn operator_recheck_reports_a_restart_that_fails_after_relaunch() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = quarantined(&context, tmp.path(), &tmux);
    publish(tmp.path(), 2);
    arm_post_launch_failure(&context);
    let error = operator_recheck(&context, &tmux).unwrap_err();
    assert_eq!(error.code(), "claude-account-recheck-refused");
    let details = error.details().unwrap();
    assert_eq!(details["reason"], "same_account_restart_failed");
    assert_eq!(details["state"], "restart_failed");
    assert_eq!(details["restart_performed"], true);
    assert_eq!(details["last_published_at"], PUBLISHED_AT);
    assert_eq!(details["cause"], "restart-post-launch-failed");
    assert!(details.get("blocking_reason").is_none(), "{details}");
    assert_eq!(
        incident_store(&context)["incidents"][0]["status"],
        "auth_failed"
    );
    assert_ne!(
        launch_id(&load_session_record(&context, ID).unwrap()),
        launch_id(&record)
    );
}

#[test]
fn operator_recheck_with_nothing_quarantined_has_no_recheck_object() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = quarantined(&context, tmp.path(), &tmux);
    crate::auth_incident::recover(
        &context,
        &record,
        "healthy",
        &jiff::Timestamp::now().to_string(),
    )
    .unwrap();
    let result = operator_recheck(&context, &tmux).unwrap();
    assert!(result.get("auth_recheck").is_none(), "{result}");
}

/// A launch without a publication checkpoint cannot prove a strictly newer
/// generation, so the recheck never restarts it (documented contract gap).
#[test]
fn operator_recheck_without_a_launch_baseline_never_restarts() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let mut record = quarantined(&context, tmp.path(), &tmux);
    record.extra.remove("claude_launch_publication");
    crate::write_session_record(&context, &record).unwrap();
    let path = crate::session_dir(&context, ID).join("auth-incidents.json");
    let mut store = incident_store(&context);
    store["incidents"][0]["same_account_recovery"]["baseline"] = Value::Null;
    fs::write(path, serde_json::to_vec(&store).unwrap()).unwrap();
    assert!(crate::claude_account::generation::baseline(&record).is_none());
    publish(tmp.path(), 2);
    let before = log(tmp.path());
    let stores_before = stores(&context);
    let error = operator_recheck(&context, &tmux).unwrap_err();
    assert_eq!(error.code(), "claude-account-recheck-refused");
    let details = error.details().unwrap();
    assert_eq!(details["reason"], "runtime_adoption_required");
    assert_eq!(details["state"], "provider_verification_required");
    assert_eq!(details["restart_performed"], false);
    assert_eq!(details["last_published_at"], Value::Null);
    assert!(details.get("blocking_reason").is_none(), "{details}");
    assert_eq!(stores(&context), stores_before);
    assert_no_lifecycle_effects(tmp.path(), &before);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
}

#[test]
fn operator_recheck_restart_cancels_a_queued_switch_and_keeps_the_bound_account() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let mut record = quarantined(&context, tmp.path(), &tmux);
    record.extra.insert(
        "claude_account_next".into(),
        json!({
            "schema_version":"agent-session.claude-account-next.v1", "account":"beta",
            "revision":3, "state":"queued", "updated_at":"2030-01-01T00:00:00Z"
        }),
    );
    crate::write_session_record(&context, &record).unwrap();
    publish(tmp.path(), 2);
    let launch = launch_id(&record).unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch);
    let result = operator_recheck(&context, &tmux);
    watcher.join().unwrap();
    assert_eq!(result.unwrap()["auth_recheck"]["state"], "restarted");
    let replacement = load_session_record(&context, ID).unwrap();
    assert_ne!(launch_id(&replacement), Some(launch));
    assert!(!replacement.extra.contains_key("claude_account_next"));
    assert_eq!(
        crate::claude_account::view_for_record(&replacement)
            .unwrap()
            .selected_account
            .as_deref(),
        Some("alpha")
    );
}

fn queue_switch(context: &CliContext, record: &mut SessionRecord) {
    record.extra.insert(
        "claude_account_next".into(),
        json!({
            "schema_version":"agent-session.claude-account-next.v1", "account":"beta",
            "revision":3, "state":"queued", "updated_at":"2030-01-01T00:00:00Z"
        }),
    );
    crate::write_session_record(context, record).unwrap();
}

#[test]
fn operator_recheck_defers_on_background_exit_dialog() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let mut record = quarantined(&context, tmp.path(), &tmux);
    queue_switch(&context, &mut record);
    publish(tmp.path(), 2);
    fs::write(
        tmp.path().join("exit-dialog"),
        claude_exit_tests::BACKGROUND_DIALOG,
    )
    .unwrap();
    fs::copy(tmp.path().join("screen"), tmp.path().join("after-escape")).unwrap();
    let before = stores(&context);

    let error = operator_recheck(&context, &tmux).unwrap_err();

    assert!(log(tmp.path()).contains(" Escape\n"));
    assert_eq!(error.code(), "claude-account-recheck-refused");
    let details = error.details().unwrap();
    assert_eq!(details["state"], "restart_deferred");
    assert_eq!(details["blocking_reason"], "turn_busy");
    assert_eq!(details["restart_performed"], false);
    assert_eq!(stores(&context), before);
}

#[test]
fn operator_recheck_preserves_restart_failure_when_queue_restore_fails() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let mut record = quarantined(&context, tmp.path(), &tmux);
    queue_switch(&context, &mut record);
    publish(tmp.path(), 2);
    // Lose access to the record after cancellation, before restart revalidation
    // and the subsequent attempt to restore the queued switch.
    let moved = test_control::on(
        &context,
        test_control::Phase::ExitRequested,
        "",
        |ctx, _| {
            let current = load_session_record(ctx, ID).unwrap();
            assert!(!crate::claude_account::has_queued_next(&current));
            let dir = crate::session_dir(ctx, ID);
            fs::rename(dir.join("session.json"), dir.join("cancelled.json")).unwrap();
        },
    );

    let error = operator_recheck(&context, &tmux).unwrap_err();
    moved.join().unwrap();

    assert_eq!(error.code(), "claude-account-recheck-refused");
    let details = error.details().unwrap();
    assert_eq!(details["state"], "restart_failed");
    assert_eq!(details["cause"], "restart-superseded");
    assert_eq!(details["restart_performed"], true);
    assert!(error.message().contains("session-not-found"));
    assert!(
        error
            .message()
            .contains("queued switch may still be cancelled")
    );
}

/// A refused recheck keeps an operator's queued switch: only a restart that
/// replaces the runtime consumes the cancellation.
#[test]
fn operator_recheck_refusals_keep_a_queued_switch() {
    let lock = GlobalStateLock::new();
    for scenario in ["composer_draft", "operation_lock_held"] {
        let tmp = tempfile::tempdir().unwrap();
        let _broker = broker(tmp.path(), &lock);
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let mut record = quarantined(&context, tmp.path(), &tmux);
        queue_switch(&context, &mut record);
        publish(tmp.path(), 2);
        let _held = (scenario == "operation_lock_held").then(|| {
            crate::coordination::lock_private_store(&context, &format!("auth-recovery-{ID}.lock"))
                .unwrap()
        });
        if scenario == "composer_draft" {
            fs::write(
                tmp.path().join("screen"),
                "────────────────────\n❯ synthetic draft\n────────────────────\n  status\n",
            )
            .unwrap();
        }
        let before = log(tmp.path());
        let stores_before = stores(&context);
        let error = operator_recheck(&context, &tmux).unwrap_err();
        let details = error.details().unwrap();
        if scenario == "composer_draft" {
            assert_eq!(details["state"], "restart_deferred", "{scenario}");
            assert_eq!(
                details["blocking_reason"], "composer_not_empty",
                "{scenario}"
            );
        } else {
            assert_eq!(details["state"], "recovery_in_progress", "{scenario}");
        }
        assert_eq!(details["restart_performed"], false, "{scenario}");
        assert_eq!(stores(&context), stores_before, "{scenario}");
        assert_no_lifecycle_effects(tmp.path(), &before);
    }
}

#[test]
fn operator_recheck_inside_its_own_session_defers_without_effects() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    quarantined(&context, tmp.path(), &tmux);
    publish(tmp.path(), 2);
    let _inside = EnvGuard::set(&lock, "AGENT_SESSION_ID", ID);
    let before = log(tmp.path());
    let stores_before = stores(&context);
    let error = operator_recheck(&context, &tmux).unwrap_err();
    let details = error.details().unwrap();
    assert_eq!(details["state"], "restart_deferred");
    assert_eq!(details["blocking_reason"], "turn_busy");
    assert_eq!(details["restart_performed"], false);
    assert_eq!(stores(&context), stores_before);
    assert_no_lifecycle_effects(tmp.path(), &before);
}

fn advertise(root: &Path, capabilities: &[&str]) {
    fs::write(
        root.join("inventory.json"),
        json!({"schema_version": "agent-session.account-broker.v2", "provider": "claude",
            "capabilities": capabilities})
        .to_string(),
    )
    .unwrap();
}

/// The recovery controller waits for the broker capability while an external
/// party rechecks the same account. The session restarts once, and the
/// controller settles its incident without another effect.
#[test]
fn operator_recheck_during_the_capability_wait_restarts_only_once() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_by_hook(&context, tmp.path(), &tmux);
    advertise(tmp.path(), &[]);
    tick(&context, &record, &tmux, jiff::Timestamp::now().as_second());
    assert_eq!(recovery_receipt(&context)["state"], "waiting_generation");
    advertise(tmp.path(), &["credential_state_v1"]);
    publish(tmp.path(), 2);
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    let result = operator_recheck(&context, &tmux);
    watcher.join().unwrap();
    assert_eq!(result.unwrap()["auth_recheck"]["state"], "restarted");
    let replacement = load_session_record(&context, ID).unwrap();
    let launches = log(tmp.path()).matches("new-session").count();
    for _ in 0..2 {
        crate::auth_incident::tick(
            &context,
            &replacement,
            &tmux,
            "fixture",
            &mut crate::auth_incident::TerminalObservation::Absent,
        )
        .unwrap();
    }
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
    assert_eq!(
        launch_id(&load_session_record(&context, ID).unwrap()),
        launch_id(&replacement)
    );
    let incident = &incident_store(&context)["incidents"][0];
    assert_eq!(incident["status"], "runtime_replaced", "{incident}");
    assert!(incident["failover"].is_null(), "{incident}");
    let alerts = crate::auth_incident::alert_delivery::list(&context, 100).unwrap();
    assert!(
        alerts["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|alert| alert["state"] != "pending"),
        "{alerts}"
    );
}

/// A verified recovery that could not restart before its deadline no longer
/// holds the explicit switch back.
#[test]
fn operator_recheck_restarts_once_a_deferred_recovery_passed_its_deadline() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = quarantined(&context, tmp.path(), &tmux);
    publish(tmp.path(), 2);
    let now = jiff::Timestamp::now().as_second();
    let path = crate::session_dir(&context, ID).join("auth-incidents.json");
    let mut store = incident_store(&context);
    let receipt = &mut store["incidents"][0]["same_account_recovery"];
    receipt["state"] = json!("deferred_until_idle");
    receipt["started_at_epoch"] = json!(now - 130);
    receipt["deadline_epoch"] = json!(now + 60);
    fs::write(&path, store.to_string()).unwrap();
    let error = operator_recheck(&context, &tmux).unwrap_err();
    assert_eq!(error.details().unwrap()["reason"], "recovery_in_progress");
    store["incidents"][0]["same_account_recovery"]["deadline_epoch"] = json!(now - 10);
    fs::write(&path, store.to_string()).unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    let result = operator_recheck(&context, &tmux);
    watcher.join().unwrap();
    assert_eq!(result.unwrap()["auth_recheck"]["state"], "restarted");
}
