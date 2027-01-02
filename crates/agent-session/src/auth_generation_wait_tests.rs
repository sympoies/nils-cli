//! Elapsed-time publication wait; controller cadence must not consume it early.
use super::*;
use pretty_assertions::{assert_eq, assert_ne};

#[test]
fn credential_wait_delayed_publication_survives_rapid_ticks_and_restarts_once() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    publish(tmp.path(), 3);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    crate::coordination::auth_effects::test_support::seed(&context, &record);
    let before = log(tmp.path());
    for age in 0..6 {
        // Equal, older and another account's publication are never recovery.
        let mut publication =
            crate::claude_account::generation::tests::envelope(if age % 3 == 1 { 2 } else { 3 });
        if age % 3 == 2 {
            publication = crate::claude_account::generation::tests::envelope(4);
            publication["account"] = json!("beta");
        }
        fs::write(
            tmp.path().join("credential-state.json"),
            publication.to_string(),
        )
        .unwrap();
        for _ in 0..2 {
            tick(&context, &record, &tmux, 100 + age);
            crate::auth_incident::failover::tick(&context, &record, &tmux, 100 + age).unwrap();
            assert_eq!(recovery_receipt(&context)["state"], "waiting_generation");
            assert!(failover_receipt(&context).is_null());
            // A pending wait retains neither lock between controller ticks.
            let _record_lock =
                crate::acquire_session_record_lock_timed(&context, ID, Duration::ZERO).unwrap();
            let _operation_lock = crate::coordination::lock_private_store(
                &context,
                &format!("auth-recovery-{ID}.lock"),
            )
            .unwrap();
        }
    }
    assert_eq!(log(tmp.path()), before);
    publish(tmp.path(), 4);
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    tick(&context, &record, &tmux, 106);
    watcher.join().unwrap();
    let current = load_session_record(&context, ID).unwrap();
    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["state"], "runtime_resumed");
    assert_eq!(receipt["replayed"], false);
    assert_eq!(receipt["unknown_operation_count"], 2);
    assert!(!receipt.to_string().contains("sensitive-canary"));
    assert_eq!(
        current.runtime.as_ref().unwrap().generation,
        record.runtime.as_ref().unwrap().generation + 1
    );
    assert_eq!(
        crate::claude_account::view_for_record(&current)
            .unwrap()
            .selected_account
            .as_deref(),
        Some("alpha")
    );
    let launches = log(tmp.path()).matches("new-session").count();
    assert_eq!(launches, 2);
    tick(&context, &current, &tmux, 107);
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
    let effects = &log(tmp.path())[before.len()..];
    assert!(!effects.contains("load-buffer"));
    assert!(!effects.contains("send-keys"));
}

#[test]
fn credential_wait_runtime_without_launch_generation_adopts_the_published_generation() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let mut record = failed_runtime(&context, tmp.path(), &tmux, true);
    // The running launch recorded no publication, and the new generation was
    // already delivered to this host before the first recovery tick.
    record.extra.remove("claude_launch_publication");
    crate::write_session_record(&context, &record).unwrap();
    crate::coordination::auth_effects::test_support::seed(&context, &record);
    publish(tmp.path(), 2);
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    tick(&context, &record, &tmux, 100);
    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["state"], "runtime_resumed", "{receipt}");
    watcher.join().unwrap();
    assert_eq!(receipt["polls"], 1);
    assert_eq!(receipt["replayed"], false);
    assert!(!receipt.to_string().contains("sensitive-canary"));
    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(
        current.runtime.as_ref().unwrap().generation,
        record.runtime.as_ref().unwrap().generation + 1
    );
    assert!(failover_receipt(&context).is_null());
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_ok());
    tick(&context, &current, &tmux, 101);
    assert_eq!(log(tmp.path()).matches("new-session").count(), 2);
    // The replacement records its own checkpoint. A second failure on the
    // same published generation waits for a newer one instead of adopting it
    // again.
    assert!(crate::claude_account::generation::baseline(&current).is_some());
    crate::auth_incident::observe(
        &context,
        &current,
        "synthetic-auth-failure",
        crate::auth_incident::AuthSource::ClaudeStopFailure,
        crate::activity::Confidence::Authoritative,
        &jiff::Timestamp::now().to_string(),
    )
    .unwrap();
    tick(&context, &current, &tmux, 110);
    tick(&context, &current, &tmux, 140);
    let store: Value = serde_json::from_slice(
        &fs::read(crate::session_dir(&context, ID).join("auth-incidents.json")).unwrap(),
    )
    .unwrap();
    let second = &store["incidents"][1]["same_account_recovery"];
    assert_eq!(second["state"], "blocked", "{second}");
    assert_eq!(second["last_reason"], "publication_deadline");
    assert_eq!(log(tmp.path()).matches("new-session").count(), 2);
}

#[test]
fn credential_wait_expires_at_thirty_seconds_without_new_publication() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    let before = log(tmp.path());
    tick(&context, &record, &tmux, 100);
    tick(&context, &record, &tmux, 129);
    assert_eq!(recovery_receipt(&context)["state"], "waiting_generation");
    tick(&context, &record, &tmux, 130);
    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["state"], "blocked");
    assert_eq!(receipt["deadline_epoch"], 130);
    assert_eq!(receipt["last_reason"], "publication_deadline");
    crate::auth_incident::failover::tick(&context, &record, &tmux, 130).unwrap();
    assert_eq!(failover_receipt(&context)["state"], "blocked_no_credential");
    tick(&context, &record, &tmux, 131);
    assert_eq!(recovery_receipt(&context)["state"], "blocked");
    assert_only_focus_checks(tmp.path(), &record, &before, 1);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
}

#[test]
fn credential_wait_adopts_a_generation_delivered_before_the_revoke() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = launched_runtime(&context, tmp.path(), &tmux, true);
    // Rotation completed while the runtime kept running; only afterwards is
    // the old credential revoked.
    publish(tmp.path(), 2);
    fail_authentication(&context, &record);
    crate::coordination::auth_effects::test_support::seed(&context, &record);
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    tick(&context, &record, &tmux, 100);
    watcher.join().unwrap();
    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["state"], "runtime_resumed", "{receipt}");
    assert_eq!(receipt["replayed"], false);
    assert!(!receipt.to_string().contains("sensitive-canary"));
    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(
        current.runtime.as_ref().unwrap().generation,
        record.runtime.as_ref().unwrap().generation + 1
    );
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_ok());
    let effects = log(tmp.path());
    assert_eq!(effects.matches("new-session").count(), 2);
    assert!(!effects.contains("send-keys"));
}

#[test]
fn credential_wait_changed_epoch_delivered_before_oauth_revoke() {
    use crate::auth_incident::{auto_settle, failover, recovery};
    use crate::claude_account::generation;

    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let _broker = broker(root, &lock);
    let context = context(root);
    let tmux = fake_tmux(root);
    let record = launched_runtime(&context, root, &tmux, true);
    let baseline = generation::baseline(&record).unwrap();

    // All stores agree on the delivered snapshot. The receipt does not
    // establish which epoch follows the other.
    publish(root, 2);
    let mut publication = generation::tests::envelope(2);
    for pointer in [
        "/state/authority/version",
        "/state/publication/target",
        "/state/publication/last_published/version",
    ] {
        publication.pointer_mut(pointer).unwrap()["authority_epoch"] =
            json!("20000000-0000-4000-8000-000000000002");
    }
    fs::write(root.join("credential-state.json"), publication.to_string()).unwrap();
    let delivered = generation::published("alpha").unwrap().unwrap();
    assert_eq!(delivered.host_id, baseline.host_id);
    assert_eq!(delivered.account, baseline.account);
    assert_eq!(
        delivered.version.authority_id,
        baseline.version.authority_id
    );
    assert_ne!(
        delivered.version.authority_epoch,
        baseline.version.authority_epoch
    );

    claude_hook(
        &context,
        &launch_id(&record).unwrap(),
        json!({"hook_event_name": "StopFailure", "error": "authentication_failed",
            "last_assistant_message": "OAuth access token has been revoked",
            "session_id": CONVERSATION}),
    );
    let incident = crate::auth_incident::view(&context, &record).unwrap();
    assert!(incident.oauth_revoked);
    let start = incident
        .observed_at
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_second();
    let before = log(root);
    for age in [0, 30, 119, 120, 600] {
        let now = start + age;
        auto_settle::tick(&context, &record, now).unwrap();
        tick(&context, &record, &tmux, now);
        failover::tick(&context, &record, &tmux, now).unwrap();
        let receipt = recovery_receipt(&context);
        if age < 120 {
            assert_eq!(receipt["state"], "waiting_generation");
            assert_eq!(receipt["last_reason"], "newer_publication_pending");
        } else {
            assert_eq!(receipt["state"], "blocked");
            assert_eq!(receipt["last_reason"], "publication_deadline");
        }
        assert!(receipt["replacement"].is_null());
        assert!(receipt["continuation"].is_null());
        assert_eq!(receipt["replayed"], false);
    }
    let incident = crate::auth_incident::view(&context, &record).unwrap();
    let schedule = serde_json::to_value(incident.auto_settle).unwrap();
    assert_eq!(schedule["state"], "exhausted");
    assert_eq!(
        schedule["attempts"][2]["result"],
        "credentials_not_republished"
    );
    assert_eq!(
        recovery::ensure_input_allowed(&context, &record)
            .unwrap_err()
            .code(),
        "auth-quarantined"
    );
    assert_eq!(provider_probes(root), 0);
    assert_only_focus_checks(root, &record, &before, 1);

    // An explicit same-account restart captures a fresh launch checkpoint.
    let _observations = tmux.synchronous_observations();
    let launch = launch_id(&record).unwrap();
    let exited = tmux.observe_provider_exit(&context, &launch);
    let watcher = on_relaunched_prompt(&context, root, &launch);
    restart(&context, &restart_args(&tmux, false, 10)).unwrap();
    exited.join().unwrap();
    watcher.join().unwrap();
    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(generation::baseline(&current), Some(delivered));
    assert!(recovery::ensure_input_allowed(&context, &current).is_ok());
    assert_eq!(log(root)[before.len()..].matches("new-session").count(), 1);
    assert_eq!(
        fs::read_to_string(root.join("pasted-input")).unwrap(),
        "/exit"
    );
}

#[test]
fn credential_wait_never_adopts_an_equal_or_older_generation_at_revoke() {
    for delivered in [3, 2] {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::tempdir().unwrap();
        let _broker = broker(tmp.path(), &lock);
        publish(tmp.path(), 3);
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let record = launched_runtime(&context, tmp.path(), &tmux, true);
        publish(tmp.path(), delivered);
        fail_authentication(&context, &record);
        let before = log(tmp.path());
        tick(&context, &record, &tmux, 100);
        assert_eq!(recovery_receipt(&context)["state"], "waiting_generation");
        tick(&context, &record, &tmux, 130);
        let receipt = recovery_receipt(&context);
        assert_eq!(receipt["state"], "blocked", "{delivered}: {receipt}");
        assert_eq!(receipt["last_reason"], "publication_deadline");
        assert_eq!(log(tmp.path()), before);
        assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
    }
}

fn provider_probes(root: &Path) -> usize {
    fs::read_to_string(root.join("provider.log")).map_or(0, |log| log.lines().count())
}

#[test]
fn credential_wait_retries_a_delivered_generation_after_a_transient_verification_failure() {
    for reason in ["timeout", "service_unavailable"] {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::tempdir().unwrap();
        let _broker = broker(tmp.path(), &lock);
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let record = launched_runtime(&context, tmp.path(), &tmux, true);
        publish(tmp.path(), 2);
        fail_authentication(&context, &record);
        crate::coordination::auth_effects::test_support::seed(&context, &record);
        fs::write(tmp.path().join("provider-reason"), reason).unwrap();
        fs::remove_file(tmp.path().join("provider-verified")).unwrap();
        tick(&context, &record, &tmux, 100);
        // The provider could not answer, which says nothing about the
        // generation: keep waiting inside the bounded window, never restart.
        let receipt = recovery_receipt(&context);
        assert_eq!(
            receipt["state"], "waiting_generation",
            "{reason}: {receipt}"
        );
        assert_eq!(receipt["last_reason"], reason);
        assert_eq!(provider_probes(tmp.path()), 1);
        assert_eq!(log(tmp.path()).matches("new-session").count(), 1);
        assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
        fs::write(tmp.path().join("provider-verified"), "").unwrap();
        fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
        let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
        tick(&context, &record, &tmux, 115);
        watcher.join().unwrap();
        let receipt = recovery_receipt(&context);
        assert_eq!(receipt["state"], "runtime_resumed", "{reason}: {receipt}");
        assert_eq!(receipt["replayed"], false);
        assert_eq!(provider_probes(tmp.path()), 2);
        assert!(!receipt.to_string().contains("sensitive-canary"));
        assert!(!log(tmp.path()).contains("send-keys"));
    }
}

#[test]
fn credential_wait_transient_verification_retry_ends_at_the_wait_deadline() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = launched_runtime(&context, tmp.path(), &tmux, true);
    publish(tmp.path(), 2);
    fail_authentication(&context, &record);
    fs::write(tmp.path().join("provider-reason"), "timeout").unwrap();
    fs::remove_file(tmp.path().join("provider-verified")).unwrap();
    tick(&context, &record, &tmux, 100);
    tick(&context, &record, &tmux, 115);
    assert_eq!(provider_probes(tmp.path()), 2);
    tick(&context, &record, &tmux, 130);
    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["state"], "blocked", "{receipt}");
    assert_eq!(receipt["last_reason"], "publication_deadline");
    // Past the deadline the same generation is no longer probed.
    tick(&context, &record, &tmux, 145);
    assert_eq!(provider_probes(tmp.path()), 2);
    assert_eq!(log(tmp.path()).matches("new-session").count(), 1);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
}

fn failover_receipt(context: &CliContext) -> Value {
    let store: Value = serde_json::from_slice(
        &fs::read(crate::session_dir(context, ID).join("auth-incidents.json")).unwrap(),
    )
    .unwrap();
    store["incidents"][0]["failover"].clone()
}
