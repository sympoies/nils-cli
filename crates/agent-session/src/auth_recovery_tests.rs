use super::*;
#[path = "auth_failover_claude_tests.rs"]
mod failover;
#[path = "auth_generation_wait_tests.rs"]
mod generation_wait;
#[path = "auth_recovery_send_fixture.rs"]
mod guarded_send;
#[path = "auth_publication_acceptance_tests.rs"]
mod publication_acceptance;
#[path = "auth_recheck_tests.rs"]
mod recheck;
#[path = "auth_refresh_interval_tests.rs"]
mod refresh_interval;
#[path = "auth_subagent_failure_tests.rs"]
mod subagent_failure;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;

fn failed_runtime(context: &CliContext, root: &Path, tmux: &Path, bound: bool) -> SessionRecord {
    let record = launched_runtime(context, root, tmux, bound);
    fail_authentication(context, &record);
    record
}

fn launched_runtime(context: &CliContext, root: &Path, tmux: &Path, bound: bool) -> SessionRecord {
    seed_exited_session(context, root);
    let launch = running_session(context, tmux);
    session_ready(context, &launch);
    let mut record = load_session_record(context, ID).unwrap();
    if bound {
        crate::claude_account::bind_initial(&mut record, "alpha", "explicit").unwrap();
        crate::write_session_record(context, &record).unwrap();
    }
    record
}

fn fail_authentication(context: &CliContext, record: &SessionRecord) {
    crate::auth_incident::observe(
        context,
        record,
        "synthetic-auth-failure",
        crate::auth_incident::AuthSource::ClaudeStopFailure,
        crate::activity::Confidence::Authoritative,
        &jiff::Timestamp::now().to_string(),
    )
    .unwrap();
}

type BrokerFixture = (EnvGuard, [EnvGuard; 2]);

fn broker(root: &Path, lock: &GlobalStateLock) -> BrokerFixture {
    let dir = root.join("alpha");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join(".credentials.json"), "{}").unwrap();
    fs::write(root.join("inventory.json"), serde_json::to_vec(&json!({"schema_version":"agent-session.account-broker.v2","provider":"claude","capabilities":["credential_state_v1"]})).unwrap()).unwrap();
    publish(root, 1);
    let materialized = serde_json::to_string(&json!({"schema_version":"agent-session.account-broker.v2","provider":"claude","account":"alpha","config_dir":dir})).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$1\" >> {log}\ncase \"$1\" in\nlist) cat {list} ;;\ncredential-state) cat {state} ;;\nmaterialize) printf '%s\\n' {materialized} ;;\n*) exit 1 ;;\nesac\n",
        log = shell_words::quote(&root.join("broker.log").to_string_lossy()),
        list = shell_words::quote(&root.join("inventory.json").to_string_lossy()),
        state = shell_words::quote(&root.join("credential-state.json").to_string_lossy()),
        materialized = shell_words::quote(&materialized)
    );
    let path = executable(&root.join("broker"), &script);
    (
        EnvGuard::set(
            lock,
            "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER",
            &json!([path]).to_string(),
        ),
        fake_usage_provider(root, lock),
    )
}

fn publish(root: &Path, n: u64) {
    fs::write(
        root.join("alpha/.credentials.json"),
        json!({"synthetic": true, "generation": n}).to_string(),
    )
    .unwrap();
    fs::write(
        root.join("credential-state.json"),
        serde_json::to_vec(&crate::claude_account::generation::tests::envelope(n)).unwrap(),
    )
    .unwrap();
}

/// Each due Claude account check reads the focused pane before broker
/// selection. No other terminal command may run while the runtime waits.
fn assert_only_focus_checks(root: &Path, record: &SessionRecord, before: &str, count: usize) {
    let capture = format!("capture-pane -p -t ={}:0.0\n", record.tmux_session);
    assert_eq!(log(root), format!("{before}{}", capture.repeat(count)));
}

fn recovery_receipt(context: &CliContext) -> Value {
    let store: Value = serde_json::from_slice(
        &fs::read(crate::session_dir(context, ID).join("auth-incidents.json")).unwrap(),
    )
    .unwrap();
    store["incidents"][0]["same_account_recovery"].clone()
}

fn change_receipt(context: &CliContext, state: &str) {
    let path = crate::session_dir(context, ID).join("auth-incidents.json");
    let mut store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    store["incidents"][0]["same_account_recovery"]["state"] = json!(state);
    fs::write(path, serde_json::to_vec(&store).unwrap()).unwrap();
}

fn tick(context: &CliContext, record: &SessionRecord, tmux: &Path, now: i64) {
    crate::auth_incident::recovery::tick(context, record, tmux, now).unwrap();
}

#[test]
fn auth_recovery_waits_for_publication_and_resumes_once_without_replaying_input() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    crate::coordination::auth_effects::test_support::seed(&context, &record);
    let before = log(tmp.path());
    tick(&context, &record, &tmux, 100);
    let pending = recovery_receipt(&context);
    assert_eq!(pending["state"], "waiting_generation");
    assert_eq!(pending["polls"], 1);
    assert!(!log(tmp.path())[before.len()..].contains("kill-session"));
    publish(tmp.path(), 2);
    // The fixture provider exits as the controlled stop probes it. Live
    // force-stop requires a private cgroup, covered by lifecycle owner tests.
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    // The daemon's own wiring, over a real read cache.
    let cache = std::sync::Arc::new(crate::glance::ReadCache::default());
    let generation = cache.generation();
    crate::serve::tmux_poll::with_runtime_fence(cache.clone(), || {
        tick(&context, &record, &tmux, 115)
    });
    watcher.join().unwrap();
    assert!(
        cache.generation() > generation,
        "the stop and resume segment must advance the daemon read cache"
    );
    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["state"], "runtime_resumed", "{receipt}");
    assert_eq!(receipt["operation_id"], pending["operation_id"]);
    assert_eq!(receipt["replayed"], false);
    assert_eq!(receipt["reread"], "unsupported");
    assert_eq!(receipt["unknown_operation_count"], 2);
    assert_eq!(receipt["unknown_in_flight_effects"][0]["state"], "unknown");
    assert_eq!(receipt["untracked_effects"], "unknown");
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
        Some("alpha")
    );
    crate::coordination::auth_effects::test_support::assert_retired(&context, &record);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_ok());
    assert_eq!(
        crate::auth_incident::recovery::report::for_record(&context, &current)
            .map(|report| serde_json::to_value(report).unwrap()["state"].clone()),
        Some(json!("restarted")),
    );
    crate::auth_incident::tick(
        &context,
        &current,
        &tmux,
        "fixture",
        &mut crate::auth_incident::TerminalObservation::Absent,
    )
    .unwrap();
    let store: Value = serde_json::from_slice(
        &fs::read(crate::session_dir(&context, ID).join("auth-incidents.json")).unwrap(),
    )
    .unwrap();
    let incident = &store["incidents"][0];
    assert_eq!(incident["status"], "runtime_replaced");
    let alerts = crate::auth_incident::alert_delivery::list(&context, 100).unwrap();
    for (phase, result) in [
        ("incident", "authentication"),
        ("recovery", "runtime_replaced"),
    ] {
        assert!(
            alerts["alerts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|alert| alert["incident_id"] == incident["incident_id"]
                    && alert["phase"] == phase
                    && alert["result"] == result),
            "missing {phase}/{result}: {alerts}"
        );
    }
    assert_eq!(
        crate::auth_incident::recovery::report::for_record(&context, &current)
            .map(|report| serde_json::to_value(report).unwrap()["state"].clone()),
        Some(json!("restarted")),
    );
    let effects = &log(tmp.path())[before.len()..];
    assert!(!effects.contains("load-buffer"));
    assert!(!effects.contains("send-keys"));
    assert!(effects.contains("--resume"));
    let launches = log(tmp.path()).matches("new-session").count();
    tick(&context, &current, &tmux, 130);
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
    // Simulate the controller dying after the replacement identity was saved.
    change_receipt(&context, "resuming");
    tick(&context, &current, &tmux, 145);
    assert_eq!(recovery_receipt(&context)["state"], "runtime_resumed");
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches);

    // A consecutive fault needs another generation of this same account.
    crate::auth_incident::observe(
        &context,
        &current,
        "second-auth-failure",
        crate::auth_incident::AuthSource::ClaudeStopFailure,
        crate::activity::Confidence::Authoritative,
        &jiff::Timestamp::now().to_string(),
    )
    .unwrap();
    tick(&context, &current, &tmux, 160);
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
    publish(tmp.path(), 3);
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let root = tmp.path().to_path_buf();
    let watcher = on_relaunch(
        &context,
        &launch_id(&current).unwrap(),
        move |context, launch| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while log(&root).matches("new-session").count() < 3 && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            session_ready(context, launch);
        },
    );
    tick(&context, &current, &tmux, 175);
    watcher.join().unwrap();
    let final_record = load_session_record(&context, ID).unwrap();
    assert_eq!(
        crate::claude_account::view_for_record(&final_record)
            .unwrap()
            .selected_account
            .as_deref(),
        Some("alpha")
    );
    assert_eq!(log(tmp.path()).matches("new-session").count(), launches + 1);
    let store: Value = serde_json::from_slice(
        &fs::read(crate::session_dir(&context, ID).join("auth-incidents.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        store["incidents"][1]["same_account_recovery"]["state"],
        "runtime_resumed"
    );
    assert_ne!(
        store["incidents"][1]["same_account_recovery"]["operation_id"],
        receipt["operation_id"]
    );
    assert!(
        !fs::read_to_string(tmp.path().join("broker.log"))
            .unwrap()
            .lines()
            .any(|verb| verb == "select")
    );
}

/// Why a relaunch would not open the conversation the user works in.
#[derive(Clone, Copy)]
enum Unsafe {
    SwitchedProvider,
    OtherWriter,
}

impl Unsafe {
    const ALL: [(Self, &'static str); 2] = [
        (Self::SwitchedProvider, "conversation-switch-unfollowed"),
        (Self::OtherWriter, "resume-source-live"),
    ];

    fn start(self, context: &CliContext, record: &SessionRecord) {
        match self {
            Self::SwitchedProvider => {
                crate::conversation::retain_observation(context, record, "other-conversation")
                    .unwrap();
            }
            Self::OtherWriter => {
                let mut other = load_session_record(context, ID).unwrap();
                other.id = "other-writer".into();
                fs::create_dir_all(crate::session_dir(context, &other.id)).unwrap();
                crate::write_session_record(context, &other).unwrap();
                drop(crate::acquire_session_record_lock(context, &other.id).unwrap());
            }
        }
    }

    fn end(self, context: &CliContext, record: &SessionRecord) {
        match self {
            Self::SwitchedProvider => {
                crate::conversation::retain_observation(context, record, CONVERSATION).unwrap();
            }
            Self::OtherWriter => {
                fs::remove_dir_all(crate::session_dir(context, "other-writer")).unwrap();
            }
        }
    }
}

#[test]
fn auth_recovery_waits_while_a_relaunch_would_not_open_the_shown_conversation() {
    for (case, reason) in Unsafe::ALL {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::tempdir().unwrap();
        let _broker = broker(tmp.path(), &lock);
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let record = failed_runtime(&context, tmp.path(), &tmux, true);
        tick(&context, &record, &tmux, 100);
        publish(tmp.path(), 2);
        case.start(&context, &record);
        fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
        let launches = log(tmp.path()).matches("new-session").count();

        tick(&context, &record, &tmux, 115);

        let receipt = recovery_receipt(&context);
        assert_eq!(receipt["last_reason"], reason, "{receipt}");
        assert_eq!(receipt["state"], "deferred_until_idle");
        let current = load_session_record(&context, ID).unwrap();
        assert_eq!(launch_id(&current), launch_id(&record));
        assert_eq!(crate::session_status(&context, &tmux, &current), "running");
        assert_eq!(log(tmp.path()).matches("new-session").count(), launches);
        assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &current).is_err());

        case.end(&context, &record);
        let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
        tick(&context, &record, &tmux, 130);
        watcher.join().unwrap();
        assert_eq!(recovery_receipt(&context)["state"], "runtime_resumed");
    }
}

#[test]
fn auth_recovery_observed_health_cancels_a_waiting_replacement() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    tick(&context, &record, &tmux, 100);
    crate::auth_incident::recover(
        &context,
        &record,
        "healthy",
        &jiff::Timestamp::now().to_string(),
    )
    .unwrap();
    publish(tmp.path(), 2);
    tick(&context, &record, &tmux, 115);
    assert_eq!(recovery_receipt(&context)["state"], "recovered_in_place");
    assert_eq!(log(tmp.path()).matches("new-session").count(), 1);
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_ok());
}

#[test]
fn auth_recovery_deadline_and_crash_ambiguity_never_restart_blindly() {
    let lock = GlobalStateLock::new();
    for scenario in [
        "deadline",
        "resume_unknown",
        "other_account_baseline",
        "capability",
        "queued_account",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let _broker = broker(tmp.path(), &lock);
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let mut record = failed_runtime(&context, tmp.path(), &tmux, true);
        if scenario == "other_account_baseline" {
            record.extra.get_mut("claude_launch_publication").unwrap()["publication"]["account"] =
                json!("beta");
            crate::write_session_record(&context, &record).unwrap();
        }
        if scenario == "capability" {
            fs::write(
                tmp.path().join("inventory.json"),
                r#"{"schema_version":"agent-session.account-broker.v2","provider":"claude"}"#,
            )
            .unwrap();
        }
        if scenario == "queued_account" {
            record
                .extra
                .insert("claude_account_next".into(), json!({"state":"queued"}));
            crate::write_session_record(&context, &record).unwrap();
        }
        let before = log(tmp.path());
        tick(&context, &record, &tmux, 100);
        if scenario == "resume_unknown" {
            change_receipt(&context, "resuming");
        }
        tick(&context, &record, &tmux, 221);
        let receipt = recovery_receipt(&context);
        assert_eq!(receipt["state"], "blocked", "{scenario}: {receipt}");
        assert_eq!(
            receipt["last_reason"],
            match scenario {
                "deadline" => "publication_deadline",
                "resume_unknown" => "resume_outcome_unknown",
                "other_account_baseline" => "launch_generation_missing",
                "capability" => "capability_missing",
                _ => "binding_or_conversation_changed",
            }
        );
        assert!(!log(tmp.path())[before.len()..].contains("kill-session"));
        assert_eq!(log(tmp.path()).matches("new-session").count(), 1);
        assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
    }
}

#[test]
fn auth_recovery_refuses_partial_and_changed_epoch_publication() {
    let lock = GlobalStateLock::new();
    for scenario in ["partial", "epoch", "old", "unreachable"] {
        let tmp = tempfile::tempdir().unwrap();
        let _broker = broker(tmp.path(), &lock);
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let record = failed_runtime(&context, tmp.path(), &tmux, true);
        let mut value = crate::claude_account::generation::tests::envelope(if scenario == "old" {
            1
        } else {
            2
        });
        match scenario {
            "partial" => value["state"]["publication"]["status"] = json!("partial"),
            "epoch" => {
                for path in ["target", "last_published"] {
                    if path == "target" {
                        value["state"]["publication"][path]["authority_epoch"] =
                            json!("20000000-0000-4000-8000-000000000002");
                    } else {
                        value["state"]["publication"][path]["version"]["authority_epoch"] =
                            json!("20000000-0000-4000-8000-000000000002");
                    }
                }
                value["state"]["authority"]["version"]["authority_epoch"] =
                    json!("20000000-0000-4000-8000-000000000002");
            }
            "unreachable" => value = Value::Null,
            _ => {}
        }
        fs::write(tmp.path().join("credential-state.json"), value.to_string()).unwrap();
        let before = log(tmp.path());
        tick(&context, &record, &tmux, 100);
        assert_eq!(
            recovery_receipt(&context)["state"],
            "waiting_generation",
            "{scenario}"
        );
        assert!(!log(tmp.path())[before.len()..].contains("kill-session"));
        // A later publication recovers without a human or another incident.
        publish(tmp.path(), 2);
        fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
        let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
        tick(&context, &record, &tmux, 115);
        watcher.join().unwrap();
        assert_eq!(
            recovery_receipt(&context)["state"],
            "runtime_resumed",
            "{scenario}"
        );
    }
}

#[test]
fn auth_recovery_stop_without_a_safe_boundary_never_relaunches() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    publish(tmp.path(), 2);
    tick(&context, &record, &tmux, 100);
    assert_eq!(recovery_receipt(&context)["state"], "blocked");
    assert_eq!(
        recovery_receipt(&context)["last_reason"],
        "session-termination-failed"
    );
    assert_eq!(log(tmp.path()).matches("new-session").count(), 1);
    assert_eq!(
        launch_id(&load_session_record(&context, ID).unwrap()),
        launch_id(&record)
    );
}

#[test]
fn auth_quarantine_blocks_bare_enter_even_with_allow_blocked() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    failed_runtime(&context, tmp.path(), &tmux, false);
    let before = log(tmp.path());
    let args = crate::send::unguarded_args(
        ID.to_string(),
        None,
        vec![SpecialKey::Enter],
        true,
        tmux.to_path_buf(),
    );
    let result = crate::send::send_to_session(&context, args);
    assert_eq!(
        result.err().map(|e| e.code().to_string()),
        Some("auth-quarantined".into())
    );
    assert!(!log(tmp.path())[before.len()..].contains("send-keys"));
}

#[test]
fn auth_quarantine_blocks_structured_and_auto_resume_prompts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, false);
    let before = log(tmp.path());
    let result = crate::deliver_claude_structured_prompt_locked(
        &context,
        ID,
        &launch_id(&record).unwrap(),
        "synthetic prompt",
        &tmux,
        &|| Ok(()),
        None,
    );
    assert_eq!(
        result.err().map(|e| e.code().to_string()),
        Some("auth-quarantined".into())
    );
    let _lock = crate::acquire_session_record_lock(&context, ID).unwrap();
    let result = crate::send_auto_resume_input(&context, &record, _lock, "continue", &tmux);
    assert_eq!(
        result.err().map(|e| e.code().to_string()),
        Some("auth-quarantined".into())
    );
    assert!(!log(tmp.path())[before.len()..].contains("paste-buffer"));
}

#[test]
fn auth_quarantine_blocks_raw_terminal_and_notifications_but_allows_interrupt() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, false);
    let error =
        crate::send_input_serialized(&context, &record, Some("prompt"), &[], &tmux).unwrap_err();
    assert_eq!(error.code(), "auth-quarantined");
    let candidate = queued_notification(&context, tmp.path());
    assert!(!try_notification(&context, &candidate));
    crate::send::send_to_session(
        &context,
        crate::send::unguarded_args(
            ID.into(),
            None,
            vec![SpecialKey::CtrlC],
            false,
            tmux.to_path_buf(),
        ),
    )
    .unwrap();
}

fn assert_quarantined_operator_restart(force: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let _observations = tmux.synchronous_observations();
    let record = failed_runtime(&context, tmp.path(), &tmux, false);
    let candidate = queued_notification(&context, tmp.path());
    // Restore the durable state left by a submission interrupted before quarantine.
    assert!(coordination::begin_notification_attempt(&context, &candidate).unwrap());
    let old_launch = launch_id(&record).unwrap();
    let before = log(tmp.path());
    // The same text from external input must remain quarantined. The
    // lifecycle controller alone may submit its fixed exit command.
    let error = crate::send_input_serialized(&context, &record, Some("/exit"), &[], &tmux)
        .expect_err("text-only external /exit must stay quarantined");
    assert_eq!(error.code(), "auth-quarantined");
    for text in ["/exit", "synthetic prompt"] {
        let error = crate::send_input_serialized(
            &context,
            &record,
            Some(text),
            &[SpecialKey::Enter],
            &tmux,
        )
        .unwrap_err();
        assert_eq!(error.code(), "auth-quarantined");
    }
    assert!(!log(tmp.path())[before.len()..].contains("paste-buffer"));
    assert!(!log(tmp.path())[before.len()..].contains("send-keys"));
    let exited = tmux.observe_provider_exit(&context, &old_launch);
    let watcher = on_relaunched_prompt(&context, tmp.path(), &old_launch);

    let result = restart(&context, &restart_args(&tmux, force, 10));
    // Fail on the admission regression before waiting for a relaunch that
    // cannot happen. The fixture watcher is independently bounded.
    let receipt = serde_json::to_value(result.expect("restart quarantined runtime")).unwrap();
    exited.join().unwrap();
    watcher.join().unwrap();
    let registry: Value = serde_json::from_slice(
        &fs::read(context.state_dir.join("coordination/registry.json")).unwrap(),
    )
    .unwrap();
    let notification = registry["notifications"]
        .as_object()
        .unwrap()
        .values()
        .find(|receipt| receipt["target_incarnation"] == old_launch)
        .expect("original notification retained");
    assert_eq!(notification["state"], "attempt_unknown");
    assert_eq!(notification["notified_generation"], 0);

    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(receipt["outcome"], "ready");
    assert_eq!(receipt["stop_method"], "provider-exit");
    assert_eq!(current.id, record.id);
    assert_eq!(current.tmux_session, record.tmux_session);
    assert_eq!(
        current.provider_resume.as_ref().unwrap().session_id,
        CONVERSATION
    );
    assert_ne!(launch_id(&current), Some(old_launch));
    assert_eq!(
        current.runtime.as_ref().unwrap().generation,
        record.runtime.as_ref().unwrap().generation + 1
    );
    let effects = log(tmp.path());
    let effects = &effects[before.len()..];
    assert_eq!(
        fs::read_to_string(tmp.path().join("pasted-input")).unwrap(),
        "/exit"
    );
    assert_eq!(effects.matches("paste-buffer").count(), 1);
    assert_eq!(effects.matches("send-keys").count(), 1);
    assert_eq!(effects.matches("new-session").count(), 1);
    assert!(!effects.contains("if-shell"));
}

#[test]
fn auth_quarantined_operator_restart_without_force_preserves_conversation() {
    assert_quarantined_operator_restart(false);
}

#[test]
fn auth_quarantined_operator_restart_with_force_preserves_conversation() {
    assert_quarantined_operator_restart(true);
}

fn assert_replacement_quarantine(become_ready: bool) {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let _publication = crate::account_broker::publication_fixture::install(tmp.path());
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    tick(&context, &record, &tmux, 100);
    publish(tmp.path(), 2);
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let readiness = on_relaunch(
        &context,
        &launch_id(&record).unwrap(),
        move |context, launch| {
            let receipt = recovery_receipt(context);
            assert_eq!(receipt["state"], "awaiting_ready");
            assert_eq!(receipt["new_runtime_incarnation"], launch);
            let replacement = load_session_record(context, ID).unwrap();
            assert_eq!(launch_id(&replacement).as_deref(), Some(launch));
            if become_ready {
                let error =
                    crate::auth_incident::recovery::ensure_input_allowed(context, &replacement)
                        .expect_err("replacement must stay quarantined before readiness");
                assert_eq!(error.code(), "auth-quarantined");
                session_ready(context, launch);
            }
        },
    );

    tick(&context, &record, &tmux, 115);
    assert!(
        readiness.join().is_ok(),
        "replacement readiness was not reached: {}",
        recovery_receipt(&context)["last_reason"]
    );

    let replacement = load_session_record(&context, ID).unwrap();
    let receipt = recovery_receipt(&context);
    let before = log(tmp.path());
    if become_ready {
        assert_eq!(receipt["state"], "runtime_resumed");
        assert!(
            crate::auth_incident::recovery::ensure_input_allowed(&context, &replacement).is_ok()
        );
    } else {
        assert_eq!(receipt["state"], "blocked");
        assert_eq!(receipt["last_reason"], "runtime_not_ready");
        assert_eq!(
            receipt["new_runtime_incarnation"],
            launch_id(&replacement).unwrap()
        );
        let error = crate::auth_incident::recovery::ensure_input_allowed(&context, &replacement)
            .expect_err("failed readiness must keep replacement quarantined");
        assert_eq!(error.code(), "auth-quarantined");
        let error = crate::send_input_serialized(
            &context,
            &replacement,
            Some("synthetic prompt"),
            &[SpecialKey::Enter],
            &tmux,
        )
        .unwrap_err();
        assert_eq!(error.code(), "auth-quarantined");
    }
    assert!(!log(tmp.path())[before.len()..].contains("paste-buffer"));
    assert!(!log(tmp.path())[before.len()..].contains("send-keys"));
}

#[test]
fn auth_guard_regression_replacement_holds_until_readiness_completes() {
    assert_replacement_quarantine(true);
}

#[test]
fn auth_guard_regression_replacement_survives_blocked_runtime_not_ready() {
    assert_replacement_quarantine(false);
}

fn assert_activity_capacity_quarantine(structured: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    seed_exited_session(&context, tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let record = load_session_record(&context, ID).unwrap();
    // Fill the store through its observation API with unsettled incidents
    // belonging to prior runtimes. Discover its capacity without coupling
    // the regression to the configured incident count.
    for n in 0..64 {
        let mut prior = record.clone();
        let runtime = prior.runtime.as_mut().unwrap();
        runtime.launch_id = format!("prior-auth-runtime-{n}");
        runtime.generation = n + 10;
        crate::write_session_record(&context, &prior).unwrap();
        crate::auth_incident::observe(
            &context,
            &prior,
            &format!("prior-auth-failure-{n}"),
            crate::auth_incident::AuthSource::ClaudeStopFailure,
            crate::activity::Confidence::Authoritative,
            &jiff::Timestamp::now().to_string(),
        )
        .unwrap();
        if crate::auth_incident::detection_health(&context, &prior).as_deref()
            == Some("degraded_queue_capacity")
        {
            break;
        }
    }
    crate::write_session_record(&context, &record).unwrap();
    assert_eq!(
        crate::auth_incident::detection_health(&context, &record).as_deref(),
        Some("degraded_queue_capacity")
    );
    assert!(crate::auth_incident::view(&context, &record).is_none());
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_ok());
    claude_hook(
        &context,
        &launch,
        json!({
            "hook_event_name": "StopFailure", "error": "authentication_failed",
            "session_id": CONVERSATION,
        }),
    );
    // The bounded store cannot commit this runtime's incident. Its activity
    // evidence alone must fence both external prompt paths.
    assert!(crate::auth_incident::view(&context, &record).is_none());
    assert_eq!(
        crate::auth_incident::detection_health(&context, &record).as_deref(),
        Some("degraded_queue_capacity")
    );
    assert_eq!(
        crate::activity::state_for_view(&context, &record)
            .unwrap()
            .last_turn
            .unwrap()
            .provider_failure_kind(),
        Some("authentication")
    );
    let before = log(tmp.path());
    let error = if structured {
        crate::deliver_claude_structured_prompt_locked(
            &context,
            ID,
            &launch,
            "synthetic prompt",
            &tmux,
            &|| Ok(()),
            None,
        )
        .expect_err("structured prompt must be refused")
    } else {
        crate::send::send_to_session(
            &context,
            crate::send::unguarded_args(
                ID.into(),
                Some("synthetic prompt".into()),
                vec![SpecialKey::Enter],
                true,
                tmux.to_path_buf(),
            ),
        )
        .unwrap_err()
    };
    assert_eq!(error.code(), "auth-quarantined");
    assert!(!log(tmp.path())[before.len()..].contains("paste-buffer"));
    assert!(!log(tmp.path())[before.len()..].contains("send-keys"));
}

#[test]
fn auth_guard_regression_activity_blocks_cli_when_incident_store_is_full() {
    assert_activity_capacity_quarantine(false);
}

#[test]
fn auth_guard_regression_activity_blocks_structured_prompt_when_incident_store_is_full() {
    assert_activity_capacity_quarantine(true);
}

fn assert_printable_key_quarantine(raw: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, false);
    let parsed = <crate::cli::Cli as clap::Parser>::try_parse_from([
        "agent-session",
        "send",
        ID,
        "--key",
        "x",
    ])
    .unwrap();
    let crate::cli::Command::Send(mut args) = parsed.command else {
        panic!("send command expected");
    };
    assert!(matches!(args.keys.as_slice(), [SpecialKey::Printable(_)]));
    let before = log(tmp.path());
    let error = if raw {
        crate::send_input_serialized(&context, &record, None, &args.keys, &tmux).unwrap_err()
    } else {
        args.tmux_bin = Some(tmux.to_path_buf());
        args.allow_blocked = true;
        crate::send::send_to_session(&context, args).unwrap_err()
    };
    assert_eq!(error.code(), "auth-quarantined");
    assert!(!log(tmp.path())[before.len()..].contains("paste-buffer"));
    assert!(!log(tmp.path())[before.len()..].contains("send-keys"));
}

#[test]
fn auth_guard_regression_printable_key_is_quarantined_in_cli_send() {
    assert_printable_key_quarantine(false);
}

#[test]
fn auth_guard_regression_printable_key_is_quarantined_in_raw_input() {
    assert_printable_key_quarantine(true);
}

#[test]
fn auth_recovery_unrelated_capability_does_not_capture_or_restart() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    assert!(crate::claude_account::generation::baseline(&record).is_some());
    fs::write(
        tmp.path().join("inventory.json"),
        serde_json::to_vec(&json!({
            "schema_version": "agent-session.account-broker.v2", "provider": "claude",
            "capabilities": ["unrelated_v1"],
        }))
        .unwrap(),
    )
    .unwrap();
    let broker_before = fs::read_to_string(tmp.path().join("broker.log")).unwrap();
    let before = log(tmp.path());

    let error = crate::claude_account::generation::published("alpha").unwrap_err();
    assert_eq!(error.code(), "claude-publication-unavailable");
    assert_eq!(error.details().unwrap()["reason"], "capability_missing");
    let mut compatibility_launch = record.clone();
    crate::claude_account::generation::capture(&mut compatibility_launch, "alpha");
    assert!(crate::claude_account::generation::baseline(&compatibility_launch).is_none());
    assert!(
        !compatibility_launch
            .extra
            .contains_key("claude_launch_publication")
    );
    for (now, state) in [(100, "waiting_generation"), (220, "blocked")] {
        tick(&context, &record, &tmux, now);
        let receipt = recovery_receipt(&context);
        assert_eq!(receipt["state"], state, "{receipt}");
        assert_eq!(receipt["last_reason"], "capability_missing");
    }
    assert!(crate::auth_incident::recovery::ensure_input_allowed(&context, &record).is_err());
    let calls = fs::read_to_string(tmp.path().join("broker.log")).unwrap();
    assert!(!calls[broker_before.len()..].contains("credential-state"));
    let effects = log(tmp.path());
    assert!(!effects[before.len()..].contains("kill-session"));
    assert!(!effects[before.len()..].contains("new-session"));
}

#[test]
fn review_guard_regression_checkpoint_is_bound_to_its_runtime_incarnation() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    assert!(crate::claude_account::generation::baseline(&record).is_some());
    let mut replacement = record.clone();
    let runtime = replacement.runtime.as_mut().unwrap();
    runtime.launch_id = uuid::Uuid::new_v4().to_string();
    runtime.generation += 1;
    assert_eq!(
        replacement.extra["claude_launch_publication"],
        record.extra["claude_launch_publication"]
    );
    assert!(
        crate::claude_account::generation::baseline(&replacement).is_none(),
        "a prior runtime's checkpoint cannot be the replacement's baseline"
    );
}

#[test]
fn auth_recovery_unknown_effect_sample_is_bounded_without_losing_the_total() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    crate::coordination::auth_effects::test_support::seed_many(&context, &record, 12);
    tick(&context, &record, &tmux, 100);
    publish(tmp.path(), 2);
    fs::write(tmp.path().join("exit-on-probe"), "").unwrap();
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch_id(&record).unwrap());
    tick(&context, &record, &tmux, 115);
    watcher.join().unwrap();

    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["state"], "runtime_resumed");
    assert_eq!(receipt["unknown_operation_count"], 12);
    let sample = receipt["unknown_in_flight_effects"].as_array().unwrap();
    assert_eq!(sample.len(), 8);
    let leases: std::collections::BTreeSet<_> = sample
        .iter()
        .map(|entry| entry["lease_id"].as_str().unwrap())
        .collect();
    assert_eq!(leases.len(), 8);
    for entry in sample {
        assert_eq!(entry["state"], "unknown");
        let mut fields: Vec<_> = entry
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(fields, ["claim_id", "lease_id", "revision", "state"]);
    }
    assert!(!receipt.to_string().contains("sensitive-canary"));
}

// The provider command must use only the materialized account and must not
// inherit a caller OAuth override. A response body can contain sensitive text.
fn fake_usage_provider(root: &Path, lock: &GlobalStateLock) -> [EnvGuard; 2] {
    let helper = format!(
        r#"#!/bin/sh
root={root}
[ "$*" = 'diag rate-limits --format json' ] || exit 2
[ "$CLAUDE_CONFIG_DIR" = "$root/alpha" ] || exit 2
[ "$CLAUDE_AUTH_KEYCHAIN" = off ] || exit 2
[ -z "${{CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN:-}}" ] || exit 2
grep -q synthetic "$CLAUDE_CONFIG_DIR/.credentials.json" || exit 2
printf '%s\n' probe >> "$root/provider.log"
reason=$(cat "$root/provider-reason" 2>/dev/null || printf auth_expired)
if [ -f "$root/provider-verified" ]; then
  printf '%s\n' '{{"schema_version":"claude-cli.diag.rate-limits.v1","command":"diag rate-limits","mode":"single","ok":true,"result":{{"provider":"claude","ok":true,"source":"network"}}}}'
else
  printf '%s\n' '{{"schema_version":"claude-cli.diag.rate-limits.v1","command":"diag rate-limits","mode":"single","ok":false,"result":{{"provider":"claude","ok":false,"source":"network","reason_code":"'"$reason"'","error":{{"message":"synthetic-sensitive-canary"}}}}}}'
  printf '%s\n' synthetic-sensitive-canary >&2
  exit 1
fi
"#,
        root = shell_words::quote(&root.to_string_lossy()),
    );
    executable(&root.join("claude-cli"), &helper);
    fs::write(root.join("provider-verified"), "").unwrap();
    let old = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(root.to_path_buf()).chain(std::env::split_paths(&old)),
    )
    .unwrap();
    let native = executable(
        &root.join("claude-agents"),
        &format!(
            "#!/bin/sh\n[ \"$*\" = 'agents --json' ] || exit 2\nprintf '%s\\n' '{}'\n",
            json!([{"sessionId": CONVERSATION, "status": "idle"}])
        ),
    );
    [
        EnvGuard::set(lock, "PATH", path.to_str().unwrap()),
        EnvGuard::set(lock, "AGENT_SESSION_CLAUDE_BIN", native.to_str().unwrap()),
    ]
}

#[test]
fn new_publication_without_provider_success_does_not_restart_or_clear_quarantine() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    fs::remove_file(tmp.path().join("provider-verified")).unwrap();
    let _override = EnvGuard::set(
        &lock,
        "CLAUDE_PROMPT_SEGMENT_ACCESS_TOKEN",
        "synthetic-other-account",
    );
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    let launch = launch_id(&record).unwrap();
    tick(&context, &record, &tmux, 100);
    publish(tmp.path(), 2);
    let before = log(tmp.path()).matches("new-session").count();
    tick(&context, &record, &tmux, 115);
    assert_eq!(log(tmp.path()).matches("new-session").count(), before);

    let current = load_session_record(&context, ID).unwrap();
    assert_eq!(
        launch_id(&current).as_deref(),
        Some(launch.as_str()),
        "publication must not restart the session without provider success",
    );
    assert_eq!(
        crate::auth_incident::recovery::ensure_input_allowed(&context, &current)
            .unwrap_err()
            .code(),
        "auth-quarantined"
    );
    let receipt = recovery_receipt(&context);
    assert_eq!(receipt["last_reason"], "auth_expired");
    assert!(!receipt.to_string().contains("synthetic-sensitive-canary"));
    let board = crate::board::snapshot(&context, &tmux, "fixture", false).unwrap();
    assert_eq!(
        board["records"][0]["auth_recovery"]["state"],
        "still_failing"
    );
    assert_eq!(
        board["records"][0]["auth_recovery"]["reason"],
        "auth_expired"
    );
    assert_eq!(board["auth_recovery_summary"][0]["still_failing"], 1);
    assert!(!board.to_string().contains("synthetic-sensitive-canary"));
    let glance = crate::glance::glance_session(
        &context,
        crate::cli::GlanceArgs {
            id: ID.into(),
            tail: 1,
            tmux_bin: Some(tmux.to_path_buf()),
            format: nils_common::cli_contract::OutputFormat::Json,
        },
    )
    .unwrap();
    let glance = serde_json::to_value(glance).unwrap();
    assert_eq!(
        glance["auth_recovery"],
        board["records"][0]["auth_recovery"]
    );
    assert!(!glance.to_string().contains("synthetic-sensitive-canary"));
    tick(&context, &current, &tmux, 130);
    assert_eq!(
        fs::read_to_string(tmp.path().join("provider.log")).unwrap(),
        "probe\n"
    );
}

/// A second incident for the same runtime must not orphan an earlier
/// `verifying` receipt: the first receipt has to reach a terminal state.
#[test]
fn auth_recovery_second_incident_does_not_orphan_a_verifying_receipt() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    tick(&context, &record, &tmux, 100);
    assert_eq!(recovery_receipt(&context)["state"], "waiting_generation");
    publish(tmp.path(), 2);
    // Simulate a verification read interrupted before its verdict landed.
    let path = crate::session_dir(&context, ID).join("auth-incidents.json");
    let mut store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    store["incidents"][0]["same_account_recovery"]["state"] = json!("verifying");
    store["incidents"][0]["same_account_recovery"]["verification"] = json!("started");
    fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();
    // A later failure on a different account opens a second incident for the
    // same runtime, as `observe_locked` would push it.
    let mut store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut second = store["incidents"][0].clone();
    second["incident_id"] = json!("second-auth-failure");
    second["account_nickname"] = json!("beta");
    second
        .as_object_mut()
        .unwrap()
        .remove("same_account_recovery");
    second.as_object_mut().unwrap().remove("failover");
    store["incidents"].as_array_mut().unwrap().push(second);
    fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();
    let store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(store["incidents"].as_array().unwrap().len(), 2, "{store}");
    tick(&context, &record, &tmux, 115);
    let store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_ne!(
        store["incidents"][0]["same_account_recovery"]["state"], "verifying",
        "first receipt must not stay verifying: {store}"
    );
}

/// A fake `claude-cli` that signals entry, counts the read, and blocks until
/// the test releases it, so an interleaving can land inside the verification
/// read deterministically.
fn gated_claude_cli(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let reads = root.join("provider-reads.log");
    let entered = root.join("provider-entered");
    let release = root.join("provider-release");
    let script = format!(
        "#!/bin/sh\n[ \"$*\" = 'diag rate-limits --format json' ] || exit 2\nprintf 'read\\n' >> {reads}\n: > {entered}\ni=0\nwhile [ ! -e {release} ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done\n[ -e {release} ] || exit 3\nprintf '%s\\n' '{{\"schema_version\":\"claude-cli.diag.rate-limits.v1\",\"command\":\"diag rate-limits\",\"mode\":\"single\",\"ok\":true,\"result\":{{\"provider\":\"claude\",\"ok\":true,\"source\":\"network\"}}}}'\n",
        reads = shell_words::quote(&reads.to_string_lossy()),
        entered = shell_words::quote(&entered.to_string_lossy()),
        release = shell_words::quote(&release.to_string_lossy()),
    );
    executable(&root.join("claude-cli"), &script);
    (reads, entered, release)
}

fn wait_for_provider_entry(entered: &Path, context: &CliContext) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !entered.exists() {
        assert!(
            Instant::now() < deadline,
            "verification never entered the provider: {}",
            recovery_receipt(context)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(recovery_receipt(context)["state"], "verifying");
}

fn provider_read_count(reads: &Path) -> usize {
    fs::read_to_string(reads)
        .unwrap_or_default()
        .lines()
        .count()
}

/// A health observation during the verification read settles the incident as
/// recovered, then a distinct auth failure on the same runtime opens a newer
/// incident. The older receipt must keep its recovered outcome instead of
/// staying `verifying` behind the newer incident forever.
#[test]
fn auth_recovery_healthy_during_verification_read_keeps_recovered_outcome() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    tick(&context, &record, &tmux, 100);
    assert_eq!(recovery_receipt(&context)["state"], "waiting_generation");
    publish(tmp.path(), 2);
    let (_reads, entered, release) = gated_claude_cli(tmp.path());
    let tick_context = context.clone();
    let tick_record = record.clone();
    let tick_tmux = tmux.clone();
    let ticking = std::thread::spawn(move || {
        crate::auth_incident::recovery::tick(&tick_context, &tick_record, &tick_tmux, 115).unwrap();
    });
    wait_for_provider_entry(&entered, &context);
    // While the read is running, health settles incident 0 and a distinct
    // failure opens incident 1 for the same runtime.
    let path = crate::session_dir(&context, ID).join("auth-incidents.json");
    let mut store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    store["incidents"][0]["status"] = json!("recovered");
    store["incidents"][0]["recovery_result"] = json!("healthy");
    let mut second = store["incidents"][0].clone();
    second["incident_id"] = json!("second-auth-failure");
    second["status"] = json!("auth_failed");
    second.as_object_mut().unwrap().remove("recovery_result");
    second["account_nickname"] = json!("beta");
    second
        .as_object_mut()
        .unwrap()
        .remove("same_account_recovery");
    second.as_object_mut().unwrap().remove("failover");
    store["incidents"].as_array_mut().unwrap().push(second);
    fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();
    fs::write(&release, "").unwrap();
    ticking.join().unwrap();
    tick(&context, &record, &tmux, 117);
    tick(&context, &record, &tmux, 118);
    let store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let receipt = &store["incidents"][0]["same_account_recovery"];
    assert_eq!(
        receipt["state"], "recovered_in_place",
        "healthy incident must keep its recovered outcome: {store}"
    );
    assert_eq!(receipt["last_reason"], Value::Null, "{receipt}");
    assert_eq!(store["incidents"].as_array().unwrap().len(), 2, "{store}");
    assert_eq!(store["incidents"][1]["status"], "auth_failed", "{store}");
    assert_eq!(store["incidents"][1]["account_nickname"], "beta", "{store}");
}

/// A completed failover during the verification read changes the binding and
/// opens a new incident for the target account. The original receipt must
/// settle as an interrupted verification (the verdict is discarded), the
/// provider must not be read again, and the new incident must be preserved.
#[test]
fn auth_recovery_failover_during_verification_read_reaches_terminal_state() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let _broker = broker(tmp.path(), &lock);
    let context = context(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let record = failed_runtime(&context, tmp.path(), &tmux, true);
    tick(&context, &record, &tmux, 100);
    assert_eq!(recovery_receipt(&context)["state"], "waiting_generation");
    publish(tmp.path(), 2);
    let (reads, entered, release) = gated_claude_cli(tmp.path());
    let tick_context = context.clone();
    let tick_record = record.clone();
    let tick_tmux = tmux.clone();
    let ticking = std::thread::spawn(move || {
        crate::auth_incident::recovery::tick(&tick_context, &tick_record, &tick_tmux, 115).unwrap();
    });
    wait_for_provider_entry(&entered, &context);
    // While the read is running, a failover completes: the binding moves to
    // beta, a terminal account_switched receipt is recorded, and a new
    // auth_failed incident opens for beta.
    let mut record = crate::load_session_record(&context, ID).unwrap();
    record
        .extra
        .get_mut("claude_account_binding")
        .and_then(|binding| binding.get_mut("selected_account"))
        .map(|account| *account = json!("beta"))
        .unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let path = crate::session_dir(&context, ID).join("auth-incidents.json");
    let mut store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    store["incidents"][0]["failover"] = json!({
        "schema_version": "agent-session.auth-failover.v1",
        "operation_id": "failover-during-verification",
        "state": "account_switched",
        "reason": null,
        "source_account": "alpha",
        "source_binding_revision": 1,
        "target_account": "beta",
        "provider_session_id": CONVERSATION,
        "started_at_epoch": 115,
        "deadline_epoch": 145,
        "proof": null,
        "new_runtime_incarnation": null,
        "new_runtime_generation": null,
        "unknown_operation_count": 0,
        "unknown_in_flight_effects": [],
        "untracked_effects": "unknown",
        "replayed": false,
    });
    let mut second = store["incidents"][0].clone();
    second["incident_id"] = json!("second-auth-failure");
    second["account_nickname"] = json!("beta");
    second
        .as_object_mut()
        .unwrap()
        .remove("same_account_recovery");
    second.as_object_mut().unwrap().remove("failover");
    store["incidents"].as_array_mut().unwrap().push(second);
    fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();
    fs::write(&release, "").unwrap();
    ticking.join().unwrap();
    assert_eq!(provider_read_count(&reads), 1);
    tick(&context, &record, &tmux, 117);
    tick(&context, &record, &tmux, 118);
    let store: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let receipt = &store["incidents"][0]["same_account_recovery"];
    assert_eq!(receipt["state"], "blocked", "{store}");
    assert_eq!(
        receipt["last_reason"], "verification_interrupted",
        "{receipt}"
    );
    assert_eq!(
        receipt["verification"],
        json!({"failed": "verification_interrupted"}),
        "{receipt}"
    );
    assert_eq!(store["incidents"].as_array().unwrap().len(), 2, "{store}");
    assert_eq!(store["incidents"][1]["status"], "auth_failed", "{store}");
    assert_eq!(store["incidents"][1]["account_nickname"], "beta", "{store}");
    assert_eq!(
        provider_read_count(&reads),
        1,
        "the committed verification must not be repeated"
    );
    assert_eq!(log(tmp.path()).matches("new-session").count(), 1);
}
