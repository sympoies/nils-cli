//! Lifecycle acceptance for the second provider, using the real broker runner.
use super::*;
use pretty_assertions::{assert_eq, assert_ne};

fn failover_broker(root: &Path, lock: &GlobalStateLock, candidate: Value) -> BrokerFixture {
    let guard = broker(root, lock);
    let beta = root.join("beta");
    fs::create_dir(&beta).unwrap();
    fs::set_permissions(&beta, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(beta.join(".credentials.json"), "{}").unwrap();
    fs::write(
        root.join("inventory.json"),
        json!({
            "schema_version":"agent-session.account-broker.v2", "provider":"claude",
            "capabilities":["credential_state_v1","auth_failover_v1"],
            "selection_strategies":["next_with_capacity"],
            "accounts":[{"account":"alpha"},{"account":"beta"}]
        })
        .to_string(),
    )
    .unwrap();
    let now = jiff::Timestamp::now().as_second();
    fs::write(root.join("selection.json"), json!({
        "schema_version":"agent-session.account-broker.v2","provider":"claude","account":candidate,
        "auth_failover":{"policy_allowed":true,"capacity_confirmed":true,
            "checked_at_epoch":now,"expires_at_epoch":now+10}
    }).to_string()).unwrap();
    for account in ["alpha", "beta"] {
        let mut state = crate::claude_account::generation::tests::envelope(1);
        state["account"] = json!(account);
        fs::write(
            root.join(format!("{account}-state.json")),
            state.to_string(),
        )
        .unwrap();
        fs::write(
            root.join(format!("{account}-materialized.json")),
            json!({
                "schema_version":"agent-session.account-broker.v2","provider":"claude",
                "account":account,"config_dir":root.join(account)
            })
            .to_string(),
        )
        .unwrap();
    }
    let script = format!(
        r#"#!/bin/sh
root={root}
printf '%s\n' "$*" >> "$root/broker.log"
account=alpha
for arg in "$@"; do
  [ "$arg" = beta ] && account=beta
done
case "$1" in
list) cat "$root/inventory.json" ;;
select)
  now=$(date +%s)
  sed -e "s/\"checked_at_epoch\":[0-9]*/\"checked_at_epoch\":$now/" \
      -e "s/\"expires_at_epoch\":[0-9]*/\"expires_at_epoch\":$((now+10))/" "$root/selection.json"
  ;;
credential-state) cat "$root/$account-state.json" ;;
materialize) cat "$root/$account-materialized.json" ;;
*) exit 1 ;;
esac
"#,
        root = shell_words::quote(&root.to_string_lossy())
    );
    executable(&root.join("broker"), &script);
    guard
}

fn exhausted(context: &CliContext, record: &SessionRecord, tmux: &Path) {
    tick(context, record, tmux, 100);
    tick(context, record, tmux, 220);
    assert_eq!(
        recovery_receipt(context)["last_reason"],
        "publication_deadline"
    );
}

fn failover_receipt(context: &CliContext) -> Value {
    let store: Value = serde_json::from_slice(
        &fs::read(crate::session_dir(context, ID).join("auth-incidents.json")).unwrap(),
    )
    .unwrap();
    store["incidents"][0]["failover"].clone()
}

#[test]
fn queued_switch_during_replacement_keeps_the_running_account() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, json!("beta"));
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let mut record = launched_runtime(&context, tmp.path(), &tmux, true);
    crate::claude_account::queue_next(&mut record, "beta").unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let _pair = hold_replacement(&context, &record);
    // The fixture pane exits at the first teardown identity probe.
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();

    let error = crate::session_account::claude_idle::apply_queued(&context, ID, &tmux).unwrap_err();
    assert_eq!(error.code(), "session-capacity-exceeded", "{error:?}");
    let current = load_session_record(&context, ID).unwrap();
    let account = json!(crate::claude_account::view_for_record(&current));
    assert_eq!(account["selected_account"], "alpha");
    assert_eq!(account["next"]["state"], "queued");
    assert_eq!(
        account["next"]["blocking_reason"],
        "session-capacity-exceeded"
    );
    assert_eq!(launch_id(&current), launch_id(&record));
    assert_eq!(crate::session_status(&context, &tmux, &current), "running");
}

#[test]
fn auth_failover_during_replacement_preserves_the_live_runtime() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, json!("beta"));
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    exhausted(&context, &record, &tmux);
    let _pair = hold_replacement(&context, &record);
    // The fixture pane exits at the first teardown identity probe.
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();

    crate::auth_incident::failover::tick(
        &context,
        &record,
        &tmux,
        jiff::Timestamp::now().as_second(),
    )
    .unwrap();
    let receipt = failover_receipt(&context);
    assert_eq!(receipt["reason"], "session-capacity-exceeded", "{receipt}");
    assert_eq!(receipt["target_account"], Value::Null);
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
}

#[test]
fn different_account_after_exhaustion_retires_the_incident_and_accepts_input() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, Value::Null);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = launched_runtime(&context, tmp.path(), &tmux, true);
    let launch = launch_id(&record).unwrap();
    claude_hook(
        &context,
        &launch,
        json!({"hook_event_name":"StopFailure","error":"authentication_failed",
            "session_id":CONVERSATION}),
    );
    exhausted(&context, &record, &tmux);
    for now in [220, 340] {
        crate::auth_incident::failover::tick(&context, &record, &tmux, now).unwrap();
    }
    let path = crate::session_dir(&context, ID).join("auth-incidents.json");
    let incident = || {
        let store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        store["incidents"][0].clone()
    };
    fs::write(
        tmp.path().join("alpha-state.json"),
        crate::claude_account::generation::tests::envelope(2).to_string(),
    )
    .unwrap();
    let start = jiff::Timestamp::now().as_second();
    for age in [30, 120, 600] {
        crate::auth_incident::auto_settle::tick(&context, &record, start + age).unwrap();
    }
    let failed = incident();
    assert_eq!(failed["recovery_result"], "recheck_exhausted");
    assert_eq!(
        failed["auto_settle"]["attempts"][2]["result"],
        "runtime_adoption_required"
    );
    assert_eq!(
        crate::auth_incident::recovery::ensure_input_allowed(&context, &record)
            .unwrap_err()
            .code(),
        "auth-quarantined"
    );

    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    crate::session_account::switch(&context, ID, "beta", Some(&launch), &tmux).unwrap();
    let current = load_session_record(&context, ID).unwrap();
    let replacement = launch_id(&current).unwrap();
    assert_ne!(replacement, launch);
    session_ready(&context, &replacement);
    let shown = serde_json::to_value(crate::session_account::show(&context, ID).unwrap()).unwrap();
    let binding = &shown["claude_account"];
    assert_eq!(binding["state"], "bound");
    assert_eq!(binding["selected_account"], "beta");
    assert_eq!(binding["applied_runtime_id"], replacement);
    assert!(binding["next"].is_null());
    assert!(
        binding["revision"].as_u64().unwrap()
            > failed["failover"]["source_binding_revision"]
                .as_u64()
                .unwrap()
    );
    let current = load_session_record(&context, ID).unwrap();
    guarded_send::assert_submitted(&context, tmp.path(), &tmux, &current);
    crate::auth_incident::tick(
        &context,
        &current,
        &tmux,
        "fixture",
        &mut crate::auth_incident::TerminalObservation::Absent,
    )
    .unwrap();
    let settled = incident();
    assert_eq!(settled["incident_id"], failed["incident_id"]);
    assert_eq!(settled["status"], "runtime_replaced");
    assert_eq!(settled["recovery_result"], "runtime_replaced");
}

#[test]
fn auth_failover_claude_preserves_conversation_retires_claims_and_never_replays() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, json!("beta"));
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    crate::coordination::auth_effects::test_support::seed(&context, &record);
    exhausted(&context, &record, &tmux);
    let before = log(tmp.path());
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    // The broker stamps during select, after this controller clock sample.
    let before_broker = jiff::Timestamp::now().as_second() - 1;
    // The daemon's own wiring, over a real read cache.
    let cache = std::sync::Arc::new(crate::glance::ReadCache::default());
    let generation = cache.generation();
    crate::serve::tmux_poll::with_runtime_fence(cache.clone(), || {
        crate::auth_incident::failover::tick(&context, &record, &tmux, before_broker).unwrap()
    });
    let receipt = failover_receipt(&context);
    assert_eq!(receipt["state"], "account_switched", "{receipt}");
    assert!(
        cache.generation() > generation,
        "the stop and resume segment must advance the daemon read cache"
    );
    watcher.join().unwrap();
    assert!(receipt["proof"]["checked_at_epoch"].as_i64().unwrap() > before_broker);
    assert_eq!(receipt["replayed"], false);
    assert_eq!(receipt["unknown_operation_count"], 2);
    assert_eq!(receipt["unknown_in_flight_effects"][0]["state"], "unknown");
    assert!(!receipt.to_string().contains("sensitive-canary"));
    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(current.id, record.id);
    assert_eq!(
        current.provider_resume.as_ref().unwrap().session_id,
        CONVERSATION
    );
    assert_eq!(
        current.runtime.as_ref().unwrap().generation,
        record.runtime.as_ref().unwrap().generation + 1
    );
    assert_ne!(launch_id(&current), launch_id(&record));
    assert_eq!(
        crate::claude_account::view_for_record(&current)
            .unwrap()
            .selected_account
            .as_deref(),
        Some("beta")
    );
    crate::coordination::auth_effects::test_support::assert_retired(&context, &record);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_ok());
    let effects = &log(tmp.path())[before.len()..];
    assert!(!effects.contains("load-buffer"));
    assert!(!effects.contains("send-keys"));
    let launches = log(tmp.path()).matches("new-session").count();
    crate::auth_incident::failover::tick(
        &context,
        &current,
        &tmux,
        jiff::Timestamp::now().as_second(),
    )
    .unwrap();
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
    crate::auth_incident::observe(
        &context,
        &current,
        "consecutive-auth-fault",
        crate::auth_incident::AuthSource::ClaudeStopFailure,
        crate::activity::Confidence::Authoritative,
        &jiff::Timestamp::now().to_string(),
    )
    .unwrap();
    // Runtime readiness is insufficient to reset the failure chain.
    tick(&context, &current, &tmux, 100);
    tick(&context, &current, &tmux, 220);
    let broker_calls = fs::read_to_string(tmp.path().join("broker.log")).unwrap();
    crate::auth_incident::failover::tick(
        &context,
        &current,
        &tmux,
        jiff::Timestamp::now().as_second(),
    )
    .unwrap();
    let store: Value = serde_json::from_slice(
        &fs::read(crate::session_dir(&context, ID).join("auth-incidents.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        store["incidents"][1]["failover"]["reason"],
        "consecutive_fault"
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("broker.log")).unwrap(),
        broker_calls
    );
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
    crate::auth_incident::recover(
        &context,
        &current,
        "healthy",
        &jiff::Timestamp::now().to_string(),
    )
    .unwrap();
    assert_eq!(failover_receipt(&context)["state"], "healthy");
}

#[test]
fn auth_failover_claude_switch_to_fork_refuses_before_candidate_selection() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, json!("beta"));
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    exhausted(&context, &record, &tmux);
    fs::write(
        tmp.path().join("screen"),
        "──────── @task ─\n❯ \n────────────────\n",
    )
    .unwrap();
    let broker = tmp.path().join("broker.log");
    let before = fs::read(&broker).unwrap();
    crate::auth_incident::failover::tick(
        &context,
        &record,
        &tmux,
        jiff::Timestamp::now().as_second(),
    )
    .unwrap();
    assert_eq!(
        failover_receipt(&context)["reason"],
        "conversation-switch-unfollowed"
    );
    assert_eq!(fs::read(broker).unwrap(), before);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
}

#[test]
fn auth_failover_claude_no_candidate_keeps_the_failed_runtime_quarantined() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, Value::Null);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    exhausted(&context, &record, &tmux);
    let before = log(tmp.path());
    crate::auth_incident::failover::tick(
        &context,
        &record,
        &tmux,
        jiff::Timestamp::now().as_second(),
    )
    .unwrap();
    assert_eq!(failover_receipt(&context)["reason"], "no_candidate");
    assert_only_focus_checks(tmp.path(), &record, &before, 1);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
}

#[test]
fn auth_failover_claude_refuses_when_a_relaunch_would_not_open_the_shown_conversation() {
    for (case, reason) in Unsafe::ALL {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::tempdir().unwrap();
        let _broker = failover_broker(tmp.path(), &lock, json!("beta"));
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let record = failed_runtime(&context, tmp.path(), &tmux, true);
        let launch = launch_id(&record).unwrap();
        exhausted(&context, &record, &tmux);
        case.start(&context, &record);
        fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
        let launches = log(tmp.path()).matches("new-session").count();

        crate::auth_incident::failover::tick(
            &context,
            &record,
            &tmux,
            jiff::Timestamp::now().as_second(),
        )
        .unwrap();

        let receipt = failover_receipt(&context);
        assert_eq!(receipt["reason"], reason, "{receipt}");
        assert_eq!(receipt["target_account"], Value::Null);
        let current = load_session_record(&context, ID).unwrap();
        assert_eq!(launch_id(&current).as_deref(), Some(launch.as_str()));
        assert_eq!(crate::session_status(&context, &tmux, &current), "running");
        assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
        assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_err());

        // The way out: settle the conversation, then switch by hand.
        case.end(&context, &record);
        crate::session_account::claude_switch(&context, ID, "beta", &launch, &tmux, true).unwrap();
        let switched = load_session_record(&context, ID).unwrap();
        assert_ne!(launch_id(&switched).as_deref(), Some(launch.as_str()));
        assert_eq!(
            crate::claude_account::view_for_record(&switched)
                .unwrap()
                .selected_account
                .as_deref(),
            Some("beta")
        );
        assert_eq!(
            switched.provider_resume.as_ref().unwrap().session_id,
            CONVERSATION
        );
    }
}

#[test]
fn replica_credential_wait_resumes_once_after_publication() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, json!("beta"));
    let target_state = tmp.path().join("beta-state.json");
    let mut published = crate::claude_account::generation::tests::envelope(2);
    published["account"] = json!("beta");
    let mut pending = published.clone();
    pending["state"]["publication"]["status"] = json!("publishing");
    fs::write(&target_state, pending.to_string()).unwrap();
    let target_credentials = tmp.path().join("beta/.credentials.json");
    fs::remove_file(&target_credentials).unwrap();

    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    exhausted(&context, &record, &tmux);
    let before = log(tmp.path());
    let old_launch = launch_id(&record).unwrap();
    crate::auth_incident::failover::tick(&context, &record, &tmux, 220).unwrap();
    let waiting = failover_receipt(&context);
    assert_eq!(waiting["state"], "waiting_credential");
    assert_eq!(waiting["reason"], "target_publication_pending");
    assert_only_focus_checks(tmp.path(), &record, &before, 1);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
    let broker_log = fs::read_to_string(tmp.path().join("broker.log")).unwrap();
    crate::auth_incident::failover::tick(&context, &record, &tmux, 221).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.path().join("broker.log")).unwrap(),
        broker_log
    );

    assert_only_focus_checks(tmp.path(), &record, &before, 1);
    fs::write(&target_credentials, r#"{"synthetic":true,"generation":2}"#).unwrap();
    crate::auth_incident::failover::tick(&context, &record, &tmux, 235).unwrap();
    assert_eq!(
        failover_receipt(&context)["reason"],
        "target_publication_pending"
    );
    assert_only_focus_checks(tmp.path(), &record, &before, 2);
    fs::write(&target_state, published.to_string()).unwrap();
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let readiness = on_relaunched_prompt(&context, tmp.path(), &old_launch);
    crate::auth_incident::failover::tick(&context, &record, &tmux, 265).unwrap();
    readiness.join().unwrap();
    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(
        current.runtime.as_ref().unwrap().generation,
        record.runtime.as_ref().unwrap().generation + 1
    );
    assert_eq!(failover_receipt(&context)["state"], "account_switched");
    assert_eq!(
        failover_receipt(&context)["operation_id"],
        waiting["operation_id"]
    );
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_ok());
    crate::auth_incident::failover::tick(&context, &current, &tmux, 280).unwrap();
    assert_eq!(log(tmp.path()).matches("new-session").count(), 2);
}

#[test]
fn replica_credential_wait_gives_up_with_no_resume() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, Value::Null);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    exhausted(&context, &record, &tmux);
    let before = log(tmp.path());
    crate::auth_incident::failover::tick(&context, &record, &tmux, 220).unwrap();
    assert_eq!(failover_receipt(&context)["state"], "waiting_credential");
    assert_only_focus_checks(tmp.path(), &record, &before, 1);
    for (now, checks) in [(235, 2), (265, 3), (325, 4), (339, 4)] {
        crate::auth_incident::failover::tick(&context, &record, &tmux, now).unwrap();
        assert_eq!(failover_receipt(&context)["state"], "waiting_credential");
        assert_only_focus_checks(tmp.path(), &record, &before, checks);
    }
    crate::auth_incident::failover::tick(&context, &record, &tmux, 340).unwrap();
    assert_eq!(failover_receipt(&context)["state"], "blocked_no_credential");
    assert_eq!(
        failover_receipt(&context)["reason"],
        "credential_wait_deadline"
    );
    let broker_log = fs::read_to_string(tmp.path().join("broker.log")).unwrap();
    crate::auth_incident::failover::tick(&context, &record, &tmux, 355).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.path().join("broker.log")).unwrap(),
        broker_log
    );
    assert_only_focus_checks(tmp.path(), &record, &before, 4);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
}

#[test]
fn local_claude_refuses_account_switch_before_queue_or_stop() {
    use crate::runtime_environment::local_claude_fixture as fixture;
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let _broker = failover_broker(root, &lock, json!("beta"));
    let mut record = load_session_record(&context, ID).unwrap();
    let launch = launch_id(&record).unwrap();
    claude_hook(
        &context,
        &launch,
        json!({"hook_event_name":"SessionStart","source":"startup",
        "session_id":record.provider_resume.as_ref().unwrap().session_id}),
    );
    let path = crate::session_dir(&context, ID).join("session.json");
    let before = fs::read(&path).unwrap();
    fs::write(root.join("exit-on-probe"), "").unwrap();
    for may_restart in [true, false] {
        let result = crate::session_account::claude_switch(
            &context,
            ID,
            "beta",
            &launch,
            &tmux,
            may_restart,
        );
        assert!(
            !crate::claude_account::has_binding_state(&load_session_record(&context, ID).unwrap()),
            "switch wrote an account intent"
        );
        assert_eq!(crate::session_status(&context, &tmux, &record), "running");
        assert_eq!(
            result.err().unwrap().code(),
            "local-claude-account-conflict"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    // A daemon may still see a switch queued before the isolation check.
    record.extra.insert(
        "claude_account_next".into(),
        json!({
            "schema_version":crate::claude_account::NEXT_SCHEMA_VERSION,
            "account":"beta","revision":1,"state":"queued","updated_at":record.updated_at
        }),
    );
    crate::write_session_record(&context, &record).unwrap();
    let before = fs::read(&path).unwrap();
    let result = crate::session_account::claude_idle::apply_queued(&context, ID, &tmux);
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
    assert_eq!(result.unwrap_err().code(), "local-claude-account-conflict");
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn quarantine_admits_a_switch_during_a_working_turn() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = failover_broker(tmp.path(), &lock, json!("beta"));
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = launched_runtime(&context, tmp.path(), &tmux, true);
    let launch = launch_id(&record).unwrap();
    claude_hook(
        &context,
        &launch,
        json!({"hook_event_name":"UserPromptSubmit","session_id":CONVERSATION,"prompt":"work"}),
    );
    fail_authentication(&context, &record);
    assert_eq!(
        crate::activity::state_for_view(&context, &record)
            .unwrap()
            .phase,
        crate::activity::TurnPhase::Working
    );
    assert_eq!(
        crate::auth_incident::recovery::ensure_input_allowed(&context, &record)
            .unwrap_err()
            .code(),
        "auth-quarantined"
    );
    let before = fs::read(crate::session_dir(&context, ID).join("session.json")).unwrap();
    for (account, expected, code) in [
        (
            "beta",
            "stale",
            "claude-account-session-incarnation-conflict",
        ),
        ("unknown", launch.as_str(), "claude-account-unknown"),
    ] {
        let error = crate::session_account::switch_unjournaled(
            &context,
            ID,
            account,
            Some(expected),
            &tmux,
        )
        .unwrap_err();
        assert_eq!(error.code(), code);
        assert_eq!(
            fs::read(crate::session_dir(&context, ID).join("session.json")).unwrap(),
            before
        );
    }
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let result =
        crate::session_account::switch_unjournaled(&context, ID, "beta", Some(&launch), &tmux)
            .unwrap();
    let receipt = serde_json::to_value(result).unwrap();
    assert_ne!(receipt["session_incarnation"], launch, "{receipt}");
    assert_eq!(receipt["claude_account"]["selected_account"], "beta");
    assert_eq!(receipt["admission_reason"], "auth_quarantine");
}

#[path = "account_preflight_tests.rs"]
mod preflight_tests;
