use super::*;
use crate::session_account::claude_idle::apply_queued;
use pretty_assertions::{assert_eq, assert_ne};
use std::time::Instant;

pub(super) fn assert_live(record: &SessionRecord, tmux: &Path) {
    let timeout = Duration::from_millis(500);
    assert_eq!(
        crate::live_status_with_timeout(tmux, &record.tmux_session, timeout),
        "running"
    );
    let identity = crate::persisted_tmux_runtime_identity(record)
        .unwrap()
        .unwrap();
    assert!(crate::tmux_pane_identity_matches(
        tmux,
        record,
        &identity.session_id,
        &identity.pane_id,
        identity.pane_pid,
        timeout,
    ));
}

fn queue_then_idle(st: &ServeState, record: &SessionRecord) {
    let ingest = |id, kind| {
        crate::activity::ingest_event(
            &st.context,
            &record.id,
            idle_account_event(record, id, kind),
        )
        .unwrap();
    };
    ingest("start", "turn_started");
    let queued =
        crate::session_account::switch(&st.context, &record.id, "beta", None, &st.tmux_bin)
            .unwrap();
    assert_eq!(json!(queued)["claude_account"]["next"]["state"], "queued");
    ingest("done", "turn_completed");
}

#[test]
fn idle_switch_checks_claude_settings_before_cancelling_or_stopping() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, mut record, _probe) = idle_account_fixture(&lock, tmp.path());
    let context = &st.context;
    let rules = Path::new(&record.cwd).join("rules.json");
    fs::write(&rules, r#"{"model":"fixture-only"}"#).unwrap();
    record.agent_args = vec!["--settings".into(), "rules.json".into()];
    crate::write_session_record(context, &record).unwrap();
    for (id, kind) in [("start", "turn_started"), ("done", "turn_completed")] {
        crate::activity::ingest_event(context, &record.id, idle_account_event(&record, id, kind))
            .unwrap();
    }
    let now = jiff::Timestamp::now().to_string();
    crate::auto_resume::set_enabled(context, &record.id, true, &now).unwrap();
    assert!(
        crate::auto_resume::arm_usage_exhaustion(context, &record.id, "prior".into(), 1, &now)
            .unwrap()
    );
    let auto_resume = crate::session_dir(context, &record.id).join("auto-resume.json");
    let before = fs::read(&auto_resume).unwrap();
    let switch = || crate::session_account::switch(context, &record.id, "beta", None, &st.tmux_bin);
    let error = switch().unwrap_err();
    // The fixture can verify a stop without invoking tmux kill-session.
    let journal = crate::lifecycle::read(context, &record.id, 100).unwrap();
    let rows = journal["records"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["operation"] != "stop"));
    assert_eq!(error.code(), "invalid-claude-settings");
    assert!(!error.message().contains("fixture-only"));
    assert!(error.details().is_none());
    let current = load_session_record(context, &record.id).unwrap();
    let account = json!(crate::claude_account::view_for_record(&current));
    assert_eq!(account["selected_account"], "alpha");
    assert_eq!(account["next"]["blocking_reason"], error.code());
    assert_eq!(json!(current.runtime), json!(record.runtime));
    assert_eq!(fs::read(auto_resume).unwrap(), before);
    // Reset the fixture's one-shot live probe for the retry.
    fs::remove_file(tmp.path().join("idle-probe")).unwrap();
    fs::write(rules, r#"{"crossSessionInbound":"refuse"}"#).unwrap();
    let switched = json!(switch().unwrap());
    assert_eq!(switched["claude_account"]["selected_account"], "beta");
    let resumed = load_session_record(context, &record.id).unwrap();
    assert_live(&resumed, &st.tmux_bin);
    assert_ne!(
        resumed.runtime.unwrap().launch_id,
        record.runtime.unwrap().launch_id
    );
}

#[test]
fn vanished_replacement_fails_and_explicit_resume_recovers() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    let tmux = &st.tmux_bin;
    queue_then_idle(&st, &record);
    // Let the pane exit only after broker provisioning and gate release.
    let script = fs::read_to_string(tmux).unwrap().replace(
        "    time.sleep(0.02)",
        r#"    if os.path.exists(os.path.join(parent, "sessions/idle-switch/coordination/launch-ready")):
        break
    time.sleep(0.01)"#,
    );
    fs::write(tmux, script).unwrap();
    let result = apply_queued(&st.context, &record.id, tmux);
    let failed = load_session_record(&st.context, &record.id).unwrap();
    assert!(crate::launch_gate_path(tmp.path(), &failed).is_file());
    assert_ne!(
        failed.runtime.as_ref().unwrap().launch_id,
        record.runtime.as_ref().unwrap().launch_id
    );
    let account = json!(crate::claude_account::view_for_record(&failed));
    assert_eq!(account["next"]["state"], "failed");
    let error = result.unwrap_err();
    assert_eq!(error.code(), "claude-account-switch-resume-failed");
    assert_eq!(
        account["next"]["failure_reason"],
        error.details().unwrap()["cause"]
    );
    assert_eq!(account["next"]["account"], "beta");
    let view = json!(crate::session_view(&st.context, &failed, None, Some(tmux)));
    assert_eq!(view["startup"]["state"], "failed");
    assert_eq!(view["status"], "stopped");
    assert_eq!(view["turn_state"]["phase"], "unknown");
    let board = crate::board::project_record(&view, MACHINE, None, false).unwrap();
    assert_eq!(board["turn_state"]["phase"], "unknown");
    assert_eq!(
        board["turn_state"]["diagnostic"]["reason"],
        "claude_runtime_stopped"
    );

    apply_queued(&st.context, &record.id, tmux).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.path().join("tmux.log"))
            .unwrap()
            .matches("new-session")
            .count(),
        1
    );
    let retry = startup_fixtures::live_resume_tmux(tmp.path(), &tmp.path().join("retry.log"));
    crate::resume_session_by_id(&st.context, &record.id, &retry).unwrap();
    let resumed = load_session_record(&st.context, &record.id).unwrap();
    assert_live(&resumed, &retry);
    assert_eq!(
        json!(resumed.provider_resume),
        json!(record.provider_resume)
    );
    let account = json!(crate::claude_account::view_for_record(&resumed));
    assert_eq!(account["selected_account"], "beta");
    assert!(account.get("next").is_none());
}

#[test]
fn unverified_replacement_never_claims_safe_recovery() {
    let lock = GlobalStateLock::new();
    for (probe, fault, expected) in [
        // remain-on-exit retains all three identifiers even for a dead pane.
        (
            "display-message",
            "pane_dead=1",
            "restart-identity-unverified",
        ),
        (
            "display-message",
            "pane_dead=''",
            "restart-identity-unverified",
        ),
        // Change only the second post-gate identity sample.
        (
            "display-message",
            r#"sample="$NILS_TEST_PANE_PARENT/seen-pane"; if [ -f "$sample" ]; then printf '$77\t%%78\t1 0\n'; exit 0; fi; touch "$sample""#,
            "restart-identity-unverified",
        ),
        ("has-session", "exec sleep 10", "session-status-unknown"),
        (
            "display-message",
            "printf '$77\\t%%78\\t1\\n'; exit 0",
            "restart-identity-unverified",
        ),
        (
            "has-session",
            r#"echo 1 > "$NILS_TEST_PANE_PARENT/sessions/idle-switch/.runtime-exit-status""#,
            "runtime-exited-during-startup",
        ),
        // Only the cleanup probe is inconclusive, after the provider reported exit.
        (
            "has-session",
            r#"marker="$NILS_TEST_PANE_PARENT/sessions/idle-switch/.runtime-exit-status"; if [ -f "$marker" ]; then exit 2; fi; echo 1 > "$marker""#,
            "runtime-exited-during-startup",
        ),
    ] {
        let (tmp, _runtime) = short_runtime_tempdir(&lock);
        let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
        queue_then_idle(&st, &record);
        let tmux = &st.tmux_bin;
        let script = fs::read_to_string(tmux).unwrap().replace(
            &format!("{probe}) "),
            &format!("{probe}) if [ -f \"$NILS_TEST_PANE_PARENT/sessions/idle-switch/coordination/launch-ready\" ]; then {fault}; fi; "),
        );
        fs::write(tmux, script).unwrap();
        let start = Instant::now();
        let error = apply_queued(&st.context, &record.id, tmux).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(6));
        assert_eq!(error.code(), expected);
        let current = load_session_record(&st.context, &record.id).unwrap();
        let view = json!(crate::session_view(
            &st.context,
            &current,
            Some("unknown".into()),
            Some(tmux)
        ));
        assert_eq!(view["claude_account"]["next"]["state"], "failed");
        assert_eq!(
            view["claude_account"]["next"]["failure_reason"],
            error.code()
        );
        assert_eq!(view["startup"]["state"], "failed");
        assert_eq!(view["startup"]["retry_safe"], false);
    }
}

#[test]
fn only_matching_late_exit_settles_claude_starting() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    queue_then_idle(&st, &record);
    apply_queued(&st.context, &record.id, &st.tmux_bin).unwrap();
    let current = load_session_record(&st.context, &record.id).unwrap();
    let state = || crate::activity::state_for_view(&st.context, &current).unwrap();
    let starting = state();
    assert_eq!(starting.phase, crate::activity::TurnPhase::Starting);
    let mut stale = current.clone();
    stale.runtime.as_mut().unwrap().generation -= 1;
    // The fixture pane is still alive. Model the late wrapper report
    // explicitly, independently of what an inventory probe can see.
    let report_exit = |record: &SessionRecord| {
        crate::lifecycle::record(
            &st.context,
            Some(record),
            &record.id,
            "exit-observed",
            "controller",
            Ok(()),
            Some(json!({"reason":"runtime-exited","code":1})),
        );
    };
    report_exit(&stale);
    assert_eq!(state().phase, starting.phase);
    assert!(!crate::lifecycle::observe_stopped(&st.context, &current));
    assert_eq!(state().phase, starting.phase);
    report_exit(&current);
    let exited = state();
    assert_eq!(exited.phase, crate::activity::TurnPhase::Unknown);
    assert_eq!(exited.revision, starting.revision);
    assert_eq!(json!(exited.last_turn), json!(starting.last_turn));

    let history = || crate::lifecycle::read(&st.context, &current.id, 1000).unwrap();
    let confirmed = history();
    report_exit(&stale);
    let after_stale = state();
    assert_eq!(after_stale.phase, crate::activity::TurnPhase::Unknown);
    assert_eq!(
        after_stale.diagnostic.unwrap().reason,
        "claude_runtime_stopped"
    );
    report_exit(&current);
    assert_eq!(history(), confirmed);

    // A first report from another launch can still replace the session marker.
    stale.runtime.as_mut().unwrap().launch_id = "earlier-launch".into();
    report_exit(&stale);
    assert_eq!(state().phase, crate::activity::TurnPhase::Unknown);
    assert_eq!(state().phase_changed_at, exited.phase_changed_at);
}

#[test]
fn queued_drain_observes_cancellation_while_recovery_owns_the_operation() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, tmp.path());
    queue_then_idle(&st, &record);
    let recovery = crate::coordination::lock_private_store(
        &st.context,
        &format!("auth-recovery-{}.lock", record.id),
    )
    .unwrap();

    // Recovery can release the record lock during verification. The drain
    // must still wait for the operation and then re-read the intent.
    let (started, ready) = std::sync::mpsc::sync_channel(0);
    std::thread::scope(|scope| {
        let drain = scope.spawn(|| {
            started.send(()).unwrap();
            apply_queued(&st.context, &record.id, &st.tmux_bin)
        });
        ready.recv().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        {
            let _guard =
                crate::acquire_session_record_lock_timed(&st.context, &record.id, Duration::ZERO)
                    .unwrap();
            let mut current = load_session_record(&st.context, &record.id).unwrap();
            crate::claude_account::queue_next(&mut current, "alpha").unwrap();
            crate::write_session_record(&st.context, &current).unwrap();
        }
        drop(recovery);
        drain.join().unwrap().unwrap();
    });
    let current = load_session_record(&st.context, &record.id).unwrap();
    assert!(!crate::claude_account::has_queued_next(&current));
    assert_eq!(
        current.runtime.unwrap().launch_id,
        record.runtime.unwrap().launch_id
    );
    let log = fs::read_to_string(tmp.path().join("tmux.log")).unwrap_or_default();
    for action in ["kill-session", "if-shell", "new-session"] {
        assert!(!log.contains(action), "unexpected {action}");
    }
}

#[derive(Clone, Copy)]
enum Relaunch {
    Switch,
    Restart,
    Resume,
}

fn relaunch_creation_id(action: Relaunch, shared: bool, with_transcript: bool) {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let root = tmp.path();
    let broker = claude_broker_fixture(&lock, root);
    let context = CliContext {
        state_dir: root.into(),
        host: None,
    };
    let id = "first-turn";
    seed_bound_claude_session(root, id, root, "alpha");
    let mut record = load_session_record(&context, id).unwrap();
    record.provider_resume =
        crate::session_record::initial_provider_resume_plan(crate::AgentKind::Claude)
            .unwrap()
            .provider_resume;
    let conversation = &record.provider_resume.as_ref().unwrap().session_id;
    let projects = broker.config_dir("alpha").join("projects");
    if shared {
        let target = root.join("shared");
        assert!(
            std::process::Command::new("mkdir")
                .args(["-m", "0770"])
                .arg(&target)
                .status()
                .unwrap()
                .success()
        );
        std::os::unix::fs::symlink(&target, &projects).unwrap();
        std::os::unix::fs::symlink(&target, broker.config_dir("beta").join("projects")).unwrap();
    }
    let project = projects.join("project");
    fs::create_dir_all(&project).unwrap();
    if with_transcript {
        fs::write(
            project.join(format!("{conversation}.jsonl")),
            json!({"sessionId": conversation, "cwd": root, "type": "user"}).to_string(),
        )
        .unwrap();
    }
    crate::claude_account::bind_initial(&mut record, "alpha", "explicit").unwrap();
    let selected = if matches!(action, Relaunch::Switch) {
        crate::claude_account::queue_next(&mut record, "beta").unwrap();
        "beta"
    } else {
        "alpha"
    };
    crate::write_session_record(&context, &record).unwrap();
    crate::activity::activate_runtime(&context, &record).unwrap();
    let tmux = startup_fixtures::live_resume_tmux(root, &root.join("tmux.log"));
    match action {
        Relaunch::Switch => {
            let _guard = crate::acquire_session_record_lock(&context, id).unwrap();
            crate::session_account::resume_after_switch_stop(&context, id, &tmux).unwrap();
        }
        Relaunch::Restart => {
            // Restart's relaunch boundary after the old runtime has stopped.
            let guard = crate::acquire_session_record_lock(&context, id).unwrap();
            let outcome = crate::resume_session::resume_session_with_kind(
                &context,
                record.clone(),
                &tmux,
                crate::provider_continuity::Kind::Restart,
            )
            .unwrap();
            crate::restart::release_bootstrap(outcome.bootstrap, guard);
        }
        Relaunch::Resume => {
            crate::resume_session_by_id(&context, id, &tmux).unwrap();
        }
    }
    let after = load_session_record(&context, id).unwrap();
    assert_live(&after, &tmux);
    assert_eq!(json!(after.provider_resume), json!(record.provider_resume));
    let account = json!(crate::claude_account::view_for_record(&after));
    assert_eq!(account["selected_account"], selected);
    assert!(account.get("next").is_none());
    let log = fs::read_to_string(root.join("tmux.log")).unwrap();
    assert!(log.contains(&format!(
        "CLAUDE_CONFIG_DIR={}",
        broker.config_dir(selected).display()
    )));
    let conversation = &record.provider_resume.as_ref().unwrap().session_id;
    assert_eq!(
        log.contains(&format!("--session-id {conversation}")),
        !with_transcript
    );
    assert_eq!(
        log.contains(&format!("--resume {conversation}")),
        with_transcript
    );
}

#[test]
fn switch_before_first_turn_reuses_the_creation_id_on_the_new_account() {
    relaunch_creation_id(Relaunch::Switch, false, false);
}

#[test]
fn switch_resumes_a_transcript_in_the_previous_account_directory() {
    relaunch_creation_id(Relaunch::Switch, false, true);
}

#[test]
fn shared_projects_switch_reuses_unused_id() {
    relaunch_creation_id(Relaunch::Switch, true, false);
}

#[test]
fn shared_projects_restart_reuses_unused_id() {
    relaunch_creation_id(Relaunch::Restart, true, false);
}

#[test]
fn shared_projects_resume_after_stop_reuses_unused_id() {
    relaunch_creation_id(Relaunch::Resume, true, false);
}

#[test]
fn shared_projects_switch_resumes_existing_transcript() {
    relaunch_creation_id(Relaunch::Switch, true, true);
}

#[test]
fn relaunch_settings_account_switch_keeps_the_observed_effort() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let (st, _broker, mut record, _probe) = idle_account_fixture(&lock, tmp.path());
    record.agent_args = vec!["--effort=high".into()];
    crate::write_session_record(&st.context, &record).unwrap();
    crate::session_model::observe(
        &st.context,
        &record.id,
        &record.runtime.as_ref().unwrap().launch_id,
        "claude",
        &record.provider_resume.as_ref().unwrap().session_id,
        &json!({"effort":"medium"}),
    )
    .unwrap();
    queue_then_idle(&st, &record);
    apply_queued(&st.context, &record.id, &st.tmux_bin).unwrap();
    let log = fs::read_to_string(tmp.path().join("tmux.log")).unwrap();
    assert!(log.contains("--effort=medium"));
    assert!(!log.contains("--effort=high"));
}
