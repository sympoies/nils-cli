use super::*;
use pretty_assertions::assert_eq;

pub(super) fn bind_idle(fixture: &WakeFixture) {
    bind_transcript(fixture);
    let path = fixture.temp.path().join("sessions/beta/activity.json");
    let mut activity: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    activity["state"]["phase"] = json!("waiting");
    activity["state"]["current_turn"] = Value::Null;
    fs::write(path, serde_json::to_vec(&activity).unwrap()).unwrap();
}

#[tokio::test]
async fn quiet_blocking_stop_allows_one_mailbox_wake_only_without_an_open_tool() {
    use crate::activity::state_view::claude_quiet::fixture::quiet_blocking_stop;

    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    for (pending_tool, statuses, expect_wake) in [
        (true, &[][..], false),
        (false, &[][..], true),
        (false, &["busy"][..], false),
        (false, &["busy", "idle"][..], false),
    ] {
        let fixture = WakeFixture::new(AgentKind::Claude).await;
        bind_transcript(&fixture);
        let record = load_session_record(&fixture.state.context, "beta").unwrap();
        activity::activate_runtime(&fixture.state.context, &record).unwrap();
        quiet_blocking_stop(&fixture.state.context, &record, pending_tool);
        let provider = fixture.temp.path().join("fake-claude");
        let script = if statuses.is_empty() {
            // An unavailable listing leaves the decision to Stop evidence.
            "#!/bin/sh\nexit 1\n"
        } else {
            let listing: Vec<_> = statuses.iter()
                .map(|status| json!({"sessionId": "provider-beta", "status": status}))
                .collect();
            fs::write(fixture.temp.path().join("listing.json"), json!(listing).to_string())
                .unwrap();
            "#!/bin/sh\nexec cat \"${0%/*}/listing.json\"\n"
        };
        fs::write(&provider, script).unwrap();
        fs::set_permissions(&provider, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let _claude = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", provider.to_str().unwrap());

        drain_coordination_notifications(fixture.state.clone()).await;
        let receipt = notification_fixture(fixture.temp.path());
        if !expect_wake {
            assert_eq!(receipt["attempted_generation"], 0, "{receipt}");
            fixture.assert_no_input("");
        } else {
            assert_eq!(receipt["state"], "prompt_submitted", "{receipt}");
            dispatch_wake(&fixture).await;
            let submissions = fs::read_to_string(fixture.temp.path().join("submissions")).unwrap();
            assert_eq!(submissions.lines().count(), 1);
        }
    }
}

#[tokio::test]
async fn quiet_stop_does_not_wake_after_busy_sample_and_failed_refresh() {
    use crate::activity::state_view::claude_quiet::fixture::quiet_blocking_stop;

    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_transcript(&fixture);
    let context = &fixture.state.context;
    let record = load_session_record(context, "beta").unwrap();
    activity::activate_runtime(context, &record).unwrap();
    quiet_blocking_stop(context, &record, false);
    let revision = activity::state_for_view(context, &record).unwrap().revision;
    let runtime = record.runtime.as_ref().unwrap();
    let observed = jiff::Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_secs(16))
        .unwrap();
    let shadow = session_dir(context, "beta").join("activity.shadow.json");
    fs::write(
        &shadow,
        json!({
            "schema_version": "agent-session.activity-shadow.v1",
            "runtime_id": runtime.launch_id, "runtime_generation": runtime.generation,
            "activity_revision": revision,
            "observation": {"observer_version": "claude-agents.v1", "rule_id": "claude_agents_busy",
                "projection": "working", "observed_at": observed.to_string(), "disagrees": false}
        }).to_string(),
    )
    .unwrap();
    let provider = fixture.temp.path().join("fake-claude");
    fs::write(&provider, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&provider, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let _claude = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", provider.to_str().unwrap());

    drain_coordination_notifications(fixture.state.clone()).await;
    let mut sampled: Value = serde_json::from_slice(&fs::read(&shadow).unwrap()).unwrap();
    assert_eq!(sampled["observation"]["rule_id"], "claude_agents_unavailable");
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["attempted_generation"], 0, "{receipt}");
    fixture.assert_no_input("");
    assert_ne!(
        activity::state_for_view(context, &record).unwrap().phase,
        activity::TurnPhase::Waiting
    );

    // Age the refresh receipt to admit another probe without sleeping. A
    // distinct executable avoids reusing the failed provider lookup.
    sampled["observation"]["observed_at"] = json!(observed.to_string());
    fs::write(&shadow, sampled.to_string()).unwrap();
    let idle_provider = fixture.temp.path().join("idle-claude");
    fs::write(
        &idle_provider,
        "#!/bin/sh\nprintf '%s' '[{\"sessionId\":\"provider-beta\",\"status\":\"idle\"}]'\n",
    )
    .unwrap();
    fs::set_permissions(&idle_provider, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let _idle = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", idle_provider.to_str().unwrap());
    assert!(!activity::shadow::sample_claude_idle(context, &record));
    assert_eq!(
        activity::state_for_view(context, &record).unwrap().phase,
        activity::TurnPhase::Waiting
    );
}

#[tokio::test]
async fn quiet_stop_does_not_wake_after_an_unmatched_tool_was_evicted() {
    use crate::activity::state_view::claude_quiet::fixture::{TestClock, hook};

    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_transcript(&fixture);
    let context = &fixture.state.context;
    let record = load_session_record(context, "beta").unwrap();
    activity::activate_runtime(context, &record).unwrap();
    let before = jiff::Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_secs(305))
        .unwrap();
    {
        let clock = TestClock::freeze_at(&before.to_string());
        let ingest = |raw| hook(context, &record, raw);
        ingest(json!({"hook_event_name": "UserPromptSubmit"}));
        ingest(json!({"hook_event_name": "Stop", "stop_hook_active": false, "background_tasks": []}));
        clock.advance(Duration::from_secs(2));
        for id in 1..=65 {
            ingest(json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
                "tool_use_id": format!("fixture-call-{id}"), "tool_input": {"command": "true"}}));
        }
        for id in 2..=65 {
            ingest(json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
                "tool_use_id": format!("fixture-call-{id}")}));
        }
        clock.advance(Duration::from_secs(2));
        ingest(json!({"hook_event_name": "Stop", "stop_hook_active": true, "background_tasks": []}));
    }
    let snapshot: Value = serde_json::from_slice(
        &fs::read(session_dir(context, "beta").join("activity.json")).unwrap()
    ).unwrap();
    assert!(snapshot.get("open_tool_calls").is_none(), "the fixture must lose call 1");
    let provider = fixture.temp.path().join("fake-claude");
    fs::write(&provider, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&provider, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let _claude = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", provider.to_str().unwrap());

    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["attempted_generation"], 0, "{receipt}");
    fixture.assert_no_input("");
    assert_ne!(
        activity::state_for_view(context, &record).unwrap().phase,
        activity::TurnPhase::Waiting
    );
}

#[tokio::test]
async fn quiet_stop_does_not_wake_after_late_progress_drops_an_unmatched_tool() {
    use crate::activity::state_view::claude_quiet::fixture::{TestClock, hook, quiet_blocking_stop};

    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_transcript(&fixture);
    let context = &fixture.state.context;
    let record = load_session_record(context, "beta").unwrap();
    activity::activate_runtime(context, &record).unwrap();
    let before = jiff::Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_secs(305))
        .unwrap();
    {
        let clock = TestClock::freeze_at(&before.to_string());
        let ingest = |raw| hook(context, &record, raw);
        ingest(json!({"hook_event_name": "UserPromptSubmit", "prompt_id": "prompt-a"}));
        ingest(json!({"hook_event_name": "Stop", "prompt_id": "prompt-a",
            "stop_hook_active": false, "background_tasks": []}));
        clock.advance(Duration::from_secs(2));
        ingest(json!({"hook_event_name": "PreToolUse", "prompt_id": "prompt-a",
            "tool_name": "Bash", "tool_use_id": "call-a1", "tool_input": {"command": "true"}}));
        ingest(json!({"hook_event_name": "PreToolUse", "prompt_id": "prompt-b",
            "tool_name": "Bash", "tool_use_id": "call-b1", "tool_input": {"command": "true"}}));
        ingest(json!({"hook_event_name": "PostToolUse", "prompt_id": "prompt-b",
            "tool_name": "Bash", "tool_use_id": "call-b1"}));
        clock.advance(Duration::from_secs(2));
        ingest(json!({"hook_event_name": "Stop", "prompt_id": "prompt-a",
            "stop_hook_active": true, "background_tasks": []}));
    }
    let provider = fixture.temp.path().join("fake-claude");
    fs::write(&provider, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&provider, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let _claude = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", provider.to_str().unwrap());

    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["attempted_generation"], 0, "{receipt}");
    fixture.assert_no_input("");
    assert_ne!(
        activity::state_for_view(context, &record).unwrap().phase,
        activity::TurnPhase::Waiting
    );
    quiet_blocking_stop(context, &record, false);
    assert_eq!(
        activity::state_for_view(context, &record).unwrap().phase,
        activity::TurnPhase::Waiting
    );
}

#[tokio::test]
#[cfg_attr(target_os = "macos", ignore = "nils-cli#5059: macOS timing flake")]
async fn claude_configuration_fallback_preserves_drafts_and_delivers_once() {
    use crate::send::claude_notice::attach::{self, Reason};
    let lock = GlobalStateLock::new();
    for reason in [Reason::HostRuleDisabled, Reason::ProviderVersionUnsupported, Reason::ProviderVersionUnreadable] {
        let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
        let fixture = WakeFixture::new(AgentKind::Claude).await;
        bind_idle(&fixture);
        let record = load_session_record(&fixture.state.context, "beta").unwrap();
        // A launch without the host rule stays unattached when daemon writers are enabled.
        let detail = match reason {
            Reason::HostRuleDisabled | Reason::Unrecognized(_) => "notice-receiver-not-attached",
            Reason::ProviderVersionUnsupported | Reason::ProviderVersionUnreadable => "notice-provider-unsupported",
        };
        attach::record(&fixture.state.context.state_dir, &record, reason, None);
        let draft = "generic operator draft";
        fs::write(fixture.temp.path().join("composer"), draft).unwrap();
        assert_eq!(fixture.check_draft().unwrap_err().code(), "composer-not-empty");
        let observation_path = fixture.temp.path().join("sessions/beta/drafts/observation.json");
        let mut observation: Value = serde_json::from_slice(&fs::read(&observation_path).unwrap()).unwrap();
        observation["unchanged_since"] = json!(1);
        fs::write(observation_path, serde_json::to_vec(&observation).unwrap()).unwrap();
        drain_coordination_notifications(fixture.state.clone()).await;
        fixture.assert_no_input(draft);
        assert!(!fixture.temp.path().join("sessions/beta/drafts/saved").exists());
        let receipt = notification_fixture(fixture.temp.path());
        assert_eq!(receipt["state"], "queued");
        assert_eq!(receipt["last_reason_detail"], detail, "{receipt}");
        fs::write(fixture.temp.path().join("composer"), "").unwrap();
        // A draft deferral has a retry deadline; make it due without changing the generation.
        let registry_path = fixture.temp.path().join("coordination/registry.json");
        let mut registry: Value = serde_json::from_slice(&fs::read(&registry_path).unwrap()).unwrap();
        for receipt in registry["notifications"].as_object_mut().unwrap().values_mut() {
            receipt["next_attempt_at_epoch"] = json!(0);
        }
        fs::write(registry_path, serde_json::to_vec(&registry).unwrap()).unwrap();
        drain_coordination_notifications(fixture.state.clone()).await;
        let receipt = notification_fixture(fixture.temp.path());
        assert_eq!(receipt["state"], "prompt_submitted", "{receipt}");
        assert_eq!(receipt["last_reason_detail"], detail);
        assert_eq!(receipt["notified_generation"], 1);
        crate::serve::terminal_notification::dispatch_coordination_notification(fixture.state.clone(), fixture.candidate.clone()).await;
        assert_eq!(fs::read_to_string(fixture.temp.path().join("submissions")).unwrap().lines().count(), 1);
    }
}

/// An `attach.json` an older build wrote: a reason this build no longer names,
/// with the current record shape (#4277).
fn unrecognized_attach_status(reason: &str) -> Value {
    json!({
        "schema_version": "agent-session.claude-notice-attach.v1",
        "state": "not-attached",
        "reason": reason,
        "provider_version": null,
        "supported_min": "2.1.296",
        "supported_max": "2.1.337",
    })
}

/// The module directory an older launch left behind: private, holding only the
/// record it wrote at launch.
fn seed_attach_record(fixture: &WakeFixture, record: &SessionRecord, status: Value, file_mode: u32) {
    let dir = crate::send::claude_notice::runtime::module_dir(&fixture.state.context.state_dir, record).unwrap();
    fs::create_dir_all(&dir).unwrap();
    for path in [dir.parent().unwrap(), dir.as_path()] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = dir.join("attach.json");
    crate::write_private_file(&path, status.to_string().as_bytes()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(file_mode)).unwrap();
}

#[tokio::test]
async fn claude_unrecognized_attach_reason_still_permits_the_guarded_text_wake() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let record = load_session_record(&fixture.state.context, "beta").unwrap();
    // An older build recorded writers-disabled. The record still states
    // not-attached, so the guarded text wake stays permitted (#4277).
    seed_attach_record(&fixture, &record, unrecognized_attach_status("writers-disabled"), 0o600);
    assert_eq!(
        crate::send::claude_notice::attach::mailbox_text_reason(&fixture.state.context, &record),
        Some("notice-receiver-not-attached")
    );
}

#[tokio::test]
async fn claude_unrecognized_attach_reason_delivers_the_guarded_text_wake() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let record = load_session_record(&fixture.state.context, "beta").unwrap();
    seed_attach_record(&fixture, &record, unrecognized_attach_status("writers-disabled"), 0o600);
    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "prompt_submitted", "{receipt}");
    assert_eq!(receipt["last_reason_detail"], "notice-receiver-not-attached", "{receipt}");
    assert_eq!(receipt["notified_generation"], 1, "{receipt}");
    crate::serve::terminal_notification::dispatch_coordination_notification(fixture.state.clone(), fixture.candidate.clone()).await;
    assert_eq!(fs::read_to_string(fixture.temp.path().join("submissions")).unwrap().lines().count(), 1);
}

#[tokio::test]
async fn claude_attach_record_with_invalid_schema_state_or_unreadable_file_keeps_current_behaviour() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    // A wrong schema, a wrong state or an unreadable file is not a readable
    // record: the readiness fall-through stands and no guarded wake is granted
    // through the record path (#4277).
    let mut wrong_schema = unrecognized_attach_status("writers-disabled");
    wrong_schema["schema_version"] = json!("agent-session.claude-notice-attach.v2");
    let mut wrong_state = unrecognized_attach_status("writers-disabled");
    wrong_state["state"] = json!("attached");
    for (status, file_mode) in [
        (wrong_schema, 0o600),
        (wrong_state, 0o600),
        (unrecognized_attach_status("writers-disabled"), 0o644),
    ] {
        let fixture = WakeFixture::new(AgentKind::Claude).await;
        bind_idle(&fixture);
        let record = load_session_record(&fixture.state.context, "beta").unwrap();
        seed_attach_record(&fixture, &record, status, file_mode);
        assert_eq!(
            crate::send::claude_notice::attach::mailbox_text_reason(&fixture.state.context, &record),
            Some("notice-runtime-unavailable")
        );
    }
}

#[tokio::test]
async fn claude_configuration_fallback_with_daemon_writers_disabled() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "prompt_submitted", "{receipt}");
    assert_eq!(receipt["last_reason_detail"], "notice-writers-disabled");
    crate::serve::terminal_notification::dispatch_coordination_notification(fixture.state.clone(), fixture.candidate.clone()).await;
    assert_eq!(fs::read_to_string(fixture.temp.path().join("submissions")).unwrap().lines().count(), 1);
}

#[tokio::test]
async fn claude_configuration_fallback_unknown_submission_never_resends() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    fs::write(fixture.temp.path().join("capture-unavailable-after-enter"), "").unwrap();
    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "attempt_unknown", "{receipt}");
    assert_eq!(receipt["attempted_generation"], 1);
    assert_eq!(receipt["last_reason_detail"], "notice-writers-disabled");
    crate::serve::terminal_notification::dispatch_coordination_notification(fixture.state.clone(), fixture.candidate.clone()).await;
    assert_eq!(fs::read_to_string(fixture.temp.path().join("submissions")).unwrap().lines().count(), 1);
}

#[tokio::test]
async fn claude_configuration_fallback_preserves_a_draft_typed_during_load() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    fs::write(fixture.temp.path().join("draft-on-load"), "").unwrap();
    drain_coordination_notifications(fixture.state.clone()).await;
    fixture.assert_no_input("later operator draft");
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "queued", "{receipt}");
    assert_eq!(receipt["attempted_generation"], 0);
    assert_eq!(receipt["last_reason_detail"], "notice-writers-disabled");
}

#[tokio::test]
#[cfg_attr(target_os = "macos", ignore = "nils-cli#5059: macOS timing flake")]
async fn resumed_claude_wake_waits_for_a_late_paste() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let tmux = &fixture.state.tmux_bin;
    let script = fs::read_to_string(tmux).unwrap().replace(
        "    with (root / 'composer').open('a') as out: out.write((root / 'buffer').read_text())",
        "    subprocess.Popen([sys.executable, '-c', \"import pathlib,sys,time; time.sleep(0.5); r=pathlib.Path(sys.argv[1]); t=(r/'buffer').read_text(); (r/'composer').write_text(t); (r/'cursor-x').write_text(str(2+len(t)))\", str(root)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)",
    );
    assert!(script.contains("time.sleep(0.5)"));
    fs::write(tmux, script).unwrap();

    drain_coordination_notifications(fixture.state.clone()).await;

    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "prompt_submitted");
    assert!(fs::read_to_string(fixture.temp.path().join("composer")).unwrap().is_empty(), "owned wake was not cleared");
    let submitted = fs::read_to_string(fixture.temp.path().join("submissions")).unwrap();
    assert_eq!(submitted.lines().count(), 1);
    assert!(serde_json::from_str::<String>(submitted.trim()).unwrap() == fs::read_to_string(fixture.temp.path().join("buffer")).unwrap(), "submitted wake differs from the pasted input");
    let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().filter(|line| line.contains("paste-buffer")).count(), 1);
}

#[tokio::test]
#[cfg_attr(target_os = "macos", ignore = "nils-cli#5059: macOS timing flake")]
async fn resumed_claude_wake_capture_loss_is_recoverable_without_a_second_paste() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let tmux = &fixture.state.tmux_bin;
    let script = fs::read_to_string(tmux).unwrap().replace(
        "    text = (root / 'composer').read_text()\n    if (root / 'unknown-layout-after-enter').exists()",
        "    text = (root / 'composer').read_text()\n    if text and not (root / 'capture-lost-once').exists(): (root / 'capture-lost-once').touch(); sys.exit(1)\n    if (root / 'unknown-layout-after-enter').exists()",
    );
    assert!(script.contains("capture-lost-once"));
    fs::write(tmux, script).unwrap();

    drain_coordination_notifications(fixture.state.clone()).await;

    let receipt = notification_fixture(fixture.temp.path());
    let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
    assert!(fixture.temp.path().join("capture-lost-once").exists());
    assert_eq!(calls.lines().filter(|line| line.contains("paste-buffer")).count(), 1);
    if receipt["state"] != "prompt_submitted" {
        assert!(fs::read_to_string(fixture.temp.path().join("composer")).unwrap() == fs::read_to_string(fixture.temp.path().join("buffer")).unwrap(), "wake input was changed");
        assert!(!fixture.temp.path().join("submissions").exists());
    }
    assert_eq!(receipt["state"], "prompt_submitted");
    assert_eq!(fs::read_to_string(fixture.temp.path().join("composer")).unwrap(), "");
    assert_eq!(fs::read_to_string(fixture.temp.path().join("submissions")).unwrap().lines().count(), 1);
}

#[tokio::test]
async fn resumed_claude_wake_with_unobservable_composer_is_never_replayed() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let tmux = &fixture.state.tmux_bin;
    let script = fs::read_to_string(tmux).unwrap().replace(
        "    text = (root / 'composer').read_text()\n    if (root / 'unknown-layout-after-enter').exists()",
        "    text = (root / 'composer').read_text()\n    if text and not (root / 'submissions').exists(): sys.exit(1)\n    if (root / 'unknown-layout-after-enter').exists()",
    );
    assert!(script.contains("if text and not (root / 'submissions').exists(): sys.exit(1)"));
    fs::write(tmux, script).unwrap();

    let mut candidate = fixture.candidate.clone();
    candidate.prompt = candidate.text_wake_prompt();
    let mut args = crate::send::unguarded_args(
        "beta".into(), candidate.prompt.clone(), vec![SpecialKey::Enter], false,
        fixture.state.tmux_bin.clone(),
    );
    args.guards.require_idle = true;
    args.guards.require_empty_composer = true;
    args.guards.expect_runtime = Some(candidate.target_incarnation.clone());
    let error = crate::send::send_mailbox_notice(&fixture.state.context, args, &candidate).unwrap_err();
    let details = error.details().unwrap();
    assert_eq!(details["pasted"], true);
    assert_eq!(details["submitted"], false);
    assert_eq!(details["cleared"], false);
    assert_eq!(details["remaining_input"], "unobservable");
    crate::coordination::mark_notification_unknown(&fixture.state.context, &candidate, "submission-outcome-unknown").unwrap();
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "attempt_unknown");
    assert!(fs::read_to_string(fixture.temp.path().join("composer")).unwrap() == fs::read_to_string(fixture.temp.path().join("buffer")).unwrap(), "wake input was changed");
    assert!(!fixture.temp.path().join("submissions").exists());
    dispatch_wake(&fixture).await;
    let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().filter(|line| line.contains("paste-buffer")).count(), 1);
}

#[tokio::test]
async fn resumed_claude_wake_never_submits_after_runtime_identity_changes() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let tmux = &fixture.state.tmux_bin;
    let script = fs::read_to_string(tmux).unwrap().replace(
        "elif command == 'paste-buffer':",
        "elif command == 'paste-buffer':\n    subprocess.Popen([sys.executable, '-c', \"import json,pathlib,sys,time; time.sleep(0.15); p=pathlib.Path(sys.argv[1])/'identities.json'; d=json.loads(p.read_text()); d['AGENT_SESSION_RUNTIME_ID']='replacement'; p.write_text(json.dumps(d))\", str(root)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)",
    ).replace(
        "    text = (root / 'composer').read_text()\n    if (root / 'unknown-layout-after-enter').exists()",
        "    text = (root / 'composer').read_text()\n    if text and not (root / 'submissions').exists(): sys.exit(1)\n    if (root / 'unknown-layout-after-enter').exists()",
    );
    assert!(script.contains("AGENT_SESSION_RUNTIME_ID']='replacement'"));
    fs::write(tmux, script).unwrap();

    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "attempt_unknown");
    assert!(!fixture.temp.path().join("submissions").exists());
    assert!(fs::read_to_string(fixture.temp.path().join("composer")).unwrap() == fs::read_to_string(fixture.temp.path().join("buffer")).unwrap(), "wake input was changed");
    let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().filter(|line| line.contains("paste-buffer")).count(), 1);
}

#[tokio::test]
async fn resumed_claude_wake_never_submits_a_changed_composer() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let tmux = &fixture.state.tmux_bin;
    let script = fs::read_to_string(tmux).unwrap().replace("import subprocess", "import subprocess, time").replace(
        "elif command == 'paste-buffer':",
        "elif command == 'paste-buffer':\n    (root / 'paste-time').write_text(str(time.monotonic()))\n    subprocess.Popen([sys.executable, '-c', \"import pathlib,sys,time; time.sleep(0.15); (pathlib.Path(sys.argv[1])/'composer').write_text('owner draft')\", str(root)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)",
    ).replace(
        "    text = (root / 'composer').read_text()\n    if (root / 'unknown-layout-after-enter').exists()",
        "    text = (root / 'composer').read_text()\n    if text and (root / 'paste-time').exists() and time.monotonic() - float((root / 'paste-time').read_text()) < 1.0: sys.exit(1)\n    if (root / 'unknown-layout-after-enter').exists()",
    );
    assert!(script.contains("write_text('owner draft')"));
    fs::write(tmux, script).unwrap();

    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "attempt_unknown");
    assert!(!fixture.temp.path().join("submissions").exists());
    assert_eq!(fs::read_to_string(fixture.temp.path().join("composer")).unwrap(), "owner draft");
    let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().filter(|line| line.contains("paste-buffer")).count(), 1);
}

#[tokio::test]
async fn resumed_claude_wake_cleans_owned_input_after_swallowed_enters() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    fs::write(fixture.temp.path().join("swallow-every-enter"), "").unwrap();

    let mut candidate = fixture.candidate.clone();
    candidate.prompt = candidate.text_wake_prompt();
    let mut args = crate::send::unguarded_args(
        "beta".into(), candidate.prompt.clone(), vec![SpecialKey::Enter], false,
        fixture.state.tmux_bin.clone(),
    );
    args.guards.require_idle = true;
    args.guards.require_empty_composer = true;
    args.guards.expect_runtime = Some(candidate.target_incarnation.clone());
    let error = crate::send::send_mailbox_notice(&fixture.state.context, args, &candidate).unwrap_err();
    assert_eq!(error.code(), "send-submit-stuck");
    let details = error.details().unwrap();
    assert_eq!(details["cleared"], true);
    assert_eq!(details["remaining_input"], "empty");
    crate::coordination::mark_notification_unknown(&fixture.state.context, &candidate, "submission-outcome-unknown").unwrap();
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "attempt_unknown");
    assert!(fs::read_to_string(fixture.temp.path().join("composer")).unwrap().is_empty(), "owned wake was not cleared");
    assert_eq!(fs::read_to_string(fixture.temp.path().join("submissions")).unwrap().lines().count(), 2);
    let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
    assert_eq!(calls.lines().filter(|line| line.contains("paste-buffer")).count(), 1);

    fs::remove_file(fixture.temp.path().join("swallow-every-enter")).unwrap();
    let capability = fs::read_to_string(crate::coordination::capability_path(
        &fixture.state.context, "alpha", "launch-alpha",
    )).unwrap();
    send_notification_fixture(&fixture.state, &capability, "next-wake-after-cleanup").await;
    bind_idle(&fixture);
    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "prompt_submitted");
    assert_eq!(fs::read_to_string(fixture.temp.path().join("submissions")).unwrap().lines().count(), 3);
}

fn activate_restarted_claude(fixture: &WakeFixture) -> SessionRecord {
    bind_transcript(fixture);
    let dir = session_dir(&fixture.state.context, "beta");
    let path = dir.join("session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["runtime"]["generation"] = json!(2);
    fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    let record = load_session_record(&fixture.state.context, "beta").unwrap();
    let state = crate::activity::activate_runtime(&fixture.state.context, &record).unwrap();
    assert_eq!(state.phase, crate::activity::TurnPhase::Starting);
    assert!(state.current_turn.is_none());
    record
}

#[tokio::test]
#[cfg_attr(target_os = "macos", ignore = "nils-cli#5059: macOS timing flake")]
async fn restarted_claude_idle_with_no_turn_evidence_wakes_once() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    let record = activate_restarted_claude(&fixture);
    let module_dir =
        crate::send::claude_notice::runtime::module_dir(&fixture.state.context.state_dir, &record)
            .unwrap();
    fs::create_dir_all(module_dir).unwrap();
    let provider = fixture.temp.path().join("fake-claude");
    fs::write(
        &provider,
        "#!/bin/sh\n[ \"$*\" = 'agents --json' ] || exit 42\nexec cat \"$(dirname \"$0\")/native-state.json\"\n",
    )
    .unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
    let _provider = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", provider.to_str().unwrap());
    let set_status = |status| {
        fs::write(
            fixture.temp.path().join("native-state.json"),
            json!([{"sessionId": "provider-beta", "status": status}]).to_string(),
        )
        .unwrap();
    };

    set_status("busy");
    drain_coordination_notifications(fixture.state.clone()).await;
    fixture.assert_no_input("");
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["last_reason_detail"], "send-session-not-idle");
    assert_eq!(receipt["attempted_generation"], 0);

    set_status("idle");
    let composer = fixture.temp.path().join("composer");
    fs::write(&composer, "operator draft").unwrap();
    allow_notification_retry(&fixture);
    drain_coordination_notifications(fixture.state.clone()).await;
    fixture.assert_no_input("operator draft");
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["last_reason"], "recipient-composer-not-empty");
    assert_eq!(receipt["attempted_generation"], 0);

    fs::write(composer, "").unwrap();
    allow_notification_retry(&fixture);
    drain_coordination_notifications(fixture.state.clone()).await;

    assert_single_restart_wake(&fixture).await;
}

#[tokio::test]
async fn restarted_claude_uses_resume_hook_when_native_listing_is_unavailable() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::remove(&lock, crate::notice::WRITERS_ENV);
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    let record = activate_restarted_claude(&fixture);
    let runtime = record.runtime.as_ref().unwrap();
    let payload = serde_json::to_vec(&json!({
        "hook_event_name": "SessionStart", "source": "resume", "session_id": "provider-beta"
    }))
    .unwrap();
    crate::activity::ingest_provider_hook_input(
        &fixture.state.context,
        AgentKind::Claude,
        None,
        crate::activity::ProviderHookInput {
            id: &record.id,
            runtime_id: &runtime.launch_id,
            payload: &payload,
            attention_authority: None,
        },
    )
    .unwrap();
    let state = crate::activity::bound_claude_state(&fixture.state.context, &record).unwrap();
    assert_eq!(state.phase, crate::activity::TurnPhase::Waiting);

    let shadow = json!({
        "schema_version": "agent-session.activity-shadow.v1",
        "runtime_id": runtime.launch_id, "runtime_generation": runtime.generation,
        "activity_revision": state.revision,
        "observation": {"observer_version": "claude-agents.v1",
            "rule_id": "claude_agents_unavailable", "observed_at": jiff::Timestamp::now().to_string(),
            "projection": "unknown", "disagrees": true}
    });
    fs::write(
        session_dir(&fixture.state.context, &record.id).join("activity.shadow.json"),
        serde_json::to_vec(&shadow).unwrap(),
    )
    .unwrap();

    assert_eq!(
        crate::activity::activity_status_for_record(&fixture.state.context, &record)
            .unwrap()
            .turn_state
            .phase,
        crate::activity::TurnPhase::Waiting,
    );
    drain_coordination_notifications(fixture.state.clone()).await;

    assert_single_restart_wake(&fixture).await;
}

fn allow_notification_retry(fixture: &WakeFixture) {
    let path = fixture.temp.path().join("coordination/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for receipt in registry["notifications"].as_object_mut().unwrap().values_mut() {
        receipt["next_attempt_at_epoch"] = json!(0);
    }
    fs::write(path, serde_json::to_vec(&registry).unwrap()).unwrap();
}

async fn assert_single_restart_wake(fixture: &WakeFixture) {
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "prompt_submitted", "{receipt}");
    drain_coordination_notifications(fixture.state.clone()).await;
    let submissions = fs::read_to_string(fixture.temp.path().join("submissions")).unwrap();
    let lines: Vec<_> = submissions.lines().collect();
    assert_eq!(lines.len(), 1);
    let wake: String = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(wake.lines().count(), 1);
    assert!(wake.ends_with(" message inbox --session beta --format json"));
}

#[tokio::test]
async fn idle_claude_with_unavailable_native_module_gets_guarded_wake() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let record = load_session_record(&fixture.state.context, "beta").unwrap();
    let dir = crate::send::claude_notice::runtime::module_dir(&fixture.state.context.state_dir, &record).unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    crate::write_private_file(&dir.join("ready.json"), b"{}").unwrap();
    let boundary = session_dir(&fixture.state.context, "beta").join("idle-ready-boundary.json");
    crate::write_private_file(&boundary, json!({"incarnation":fixture.candidate.target_incarnation,"generation":1,"token":"old","observation":{"binding":"binding","conversation":"provider-beta","position":1,"turn":"turn"},"state":"invalidated"}).to_string().as_bytes()).unwrap();
    drain_coordination_notifications(fixture.state.clone()).await;
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "prompt_submitted", "{receipt}");
}

#[tokio::test]
async fn working_claude_with_unavailable_native_module_gets_no_wake() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let path = fixture.temp.path().join("sessions/beta/activity.json");
    let mut activity: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    activity["state"]["phase"] = json!("working");
    fs::write(path, serde_json::to_vec(&activity).unwrap()).unwrap();
    let record = load_session_record(&fixture.state.context, "beta").unwrap();
    let dir = crate::send::claude_notice::runtime::module_dir(&fixture.state.context.state_dir, &record).unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    crate::write_private_file(&dir.join("ready.json"), b"{}").unwrap();
    drain_coordination_notifications(fixture.state.clone()).await;
    fixture.assert_no_input("");
    assert_eq!(notification_fixture(fixture.temp.path())["attempted_generation"], 0);
}

#[tokio::test]
async fn delayed_unread_notice_is_visible_in_audit_and_session_summary() {
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    let path = fixture.temp.path().join("coordination/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let now = crate::coordination::now_epoch();
    for message in registry["messages"].as_array_mut().unwrap() {
        message["created_at_epoch"] = json!(now - 301);
    }
    for receipt in registry["notifications"].as_object_mut().unwrap().values_mut() {
        receipt["last_reason"] = json!("provider-not-ready");
    }
    fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
    let context = &fixture.state.context;
    let summary = serde_json::to_value(crate::coordination::public_summary(context, "beta")).unwrap();
    assert_eq!(summary["notice_delay"]["state"], "delivery-delayed");
    assert!(summary["notice_delay"]["age_seconds"].as_i64().unwrap() >= 301);
    let audit = crate::coordination::audit::snapshot(context, "test-machine", crate::coordination::audit::Query { include_healthy: true, ..Default::default() }).unwrap();
    let row = audit["records"].as_array().unwrap().iter().find(|row| row["recipient"]["session_id"] == "beta").unwrap();
    assert_eq!(row["notification"]["delay"]["state"], "delivery-delayed");
    assert_eq!(row["notification"]["delay"]["reason"], "provider-not-ready");
}

#[tokio::test]
async fn native_readiness_recovering_before_paste_blocks_text_wake() {
    let lock = GlobalStateLock::new();
    let _writers = EnvGuard::set(&lock, crate::notice::WRITERS_ENV, "1");
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    bind_idle(&fixture);
    let (_socket_root, dir, _socket, _binding, _nonce) = bind_native_receiver(&fixture);
    let ready = dir.join("ready.json");
    fs::write(fixture.temp.path().join("saved-ready"), fs::read(&ready).unwrap()).unwrap();
    fs::write(fixture.temp.path().join("ready-path"), ready.to_str().unwrap()).unwrap();
    crate::write_private_file(&ready, br#"{"schema_version":"agent-session.claude-notice-ready.v1","state":"unavailable"}"#).unwrap();
    let tmux = &fixture.state.tmux_bin;
    let script = fs::read_to_string(tmux).unwrap().replace(
        "    (root / 'buffer').write_bytes(pathlib.Path(args[-1]).read_bytes())",
        "    (root / 'buffer').write_bytes(pathlib.Path(args[-1]).read_bytes())\n    pathlib.Path((root / 'ready-path').read_text()).write_bytes((root / 'saved-ready').read_bytes())",
    );
    assert!(script.contains("saved-ready"));
    fs::write(tmux, script).unwrap();
    drain_coordination_notifications(fixture.state.clone()).await;
    fixture.assert_no_input("");
    let receipt = notification_fixture(fixture.temp.path());
    assert_eq!(receipt["state"], "queued", "{receipt}");
    assert_eq!(receipt["attempted_generation"], 0);
}

#[tokio::test]
async fn covered_unread_mail_does_not_age_new_notification_in_views() {
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    let path = fixture.temp.path().join("coordination/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let now = crate::coordination::now_epoch();
    let messages = registry["messages"].as_array_mut().unwrap();
    messages[0]["created_at_epoch"] = json!(now - 4000);
    let registry_old_message_id = messages[0]["message_id"].clone();
    let mut newer = messages[0].clone();
    newer["message_id"] = json!("new-unread-message");
    newer["created_at_epoch"] = json!(now);
    messages.push(newer);
    for receipt in registry["notifications"].as_object_mut().unwrap().values_mut() {
        receipt["notified_generation"] = json!(1);
        receipt["notified_message_ids"] = json!([registry_old_message_id]);
        receipt["generation"] = json!(2);
        receipt["attempted_queued_at_epoch"] = json!(now - 4000);
        receipt["attempted_at_epoch"] = json!(now - 4000);
        receipt["queued_at_epoch"] = json!(now);
        receipt["last_reason"] = json!("provider-not-ready");
    }
    fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
    let context = &fixture.state.context;
    let summary = serde_json::to_value(crate::coordination::public_summary(context, "beta")).unwrap();
    assert!(summary.get("notice_delay").is_none(), "{summary}");
    let audit = crate::coordination::audit::snapshot(context, "test-machine", crate::coordination::audit::Query { include_healthy: true, ..Default::default() }).unwrap();
    for row in audit["records"].as_array().unwrap().iter().filter(|row| row["recipient"]["session_id"] == "beta") {
        assert!(row["notification"]["delay"].is_null(), "{row}");
    }
    registry["messages"].as_array_mut().unwrap().last_mut().unwrap()["created_at_epoch"] = json!(now - 301);
    fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
    let summary = serde_json::to_value(crate::coordination::public_summary(context, "beta")).unwrap();
    assert!(summary["notice_delay"]["age_seconds"].as_i64().unwrap() >= 301, "{summary}");
    let audit = crate::coordination::audit::snapshot(context, "test-machine", crate::coordination::audit::Query { include_healthy: true, ..Default::default() }).unwrap();
    let rows = audit["records"].as_array().unwrap();
    let new_row = rows.iter().find(|row| row["message_id"] == "new-unread-message").unwrap();
    assert_eq!(new_row["notification"]["delay"]["state"], "delivery-delayed");
    let old_row = rows.iter().find(|row| row["recipient"]["session_id"] == "beta" && row["message_id"] != "new-unread-message").unwrap();
    assert!(old_row["notification"]["delay"].is_null(), "{old_row}");
}

#[tokio::test]
async fn unavailable_text_wake_preserves_quiescence_refusal_detail() {
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    let path = fixture.temp.path().join("coordination/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for receipt in registry["notifications"].as_object_mut().unwrap().values_mut() {
        receipt["last_reason"] = json!("recipient-coordination-not-quiescent");
        receipt["last_reason_detail"] = json!("active-operation");
    }
    fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
    fixture.candidate.record_text_wake_reason(&fixture.state.context, "notice-runtime-unavailable").unwrap();
    assert_eq!(notification_fixture(fixture.temp.path())["last_reason_detail"], "active-operation");
}
