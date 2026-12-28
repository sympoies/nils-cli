use super::*;
use crate::restart::test_control::{self, Phase};
use pretty_assertions::assert_eq;
use std::os::unix::fs::PermissionsExt;

const CARD: &str = "Synthetic resume card";

fn configure(record: &mut SessionRecord, root: &Path, status: &str) -> std::path::PathBuf {
    let runtime = record.runtime.as_mut().unwrap();
    let dir = root.join(format!("config-{}", runtime.generation));
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("agents.json"),
        json!([{"sessionId": "old-conversation", "status": status}]).to_string(),
    )
    .unwrap();
    runtime.extra.insert(
        crate::AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY.into(),
        json!(dir),
    );
    dir
}

fn relaunch_locked(context: &CliContext, record: &mut SessionRecord, root: &Path, status: &str) {
    let previous = record.clone();
    let runtime = record.runtime.as_mut().unwrap();
    runtime.generation += 1;
    runtime.launch_id = uuid::Uuid::new_v4().to_string();
    fs::write(
        root.join("AGENT_SESSION_RUNTIME_ID"),
        format!("AGENT_SESSION_RUNTIME_ID={}\n", runtime.launch_id),
    )
    .unwrap();
    configure(record, root, status);
    crate::provider_continuity::append(&previous, record, crate::provider_continuity::Kind::Resume);
    write_session_record(context, record).unwrap();
    activity::activate_runtime(context, record).unwrap();
    activity::with_conversation_rebind(context, record, true, || Ok(())).unwrap();
}

#[derive(Clone, Copy)]
enum Change {
    Relaunch,
    AfterSubmission,
    Repeated,
    Notification,
    Draft,
    Id,
    Agent,
    CreatedAt,
    Conversation,
}

fn replace_while_waiting(
    context: &CliContext,
    record: &mut SessionRecord,
    root: &Path,
    change: Change,
) {
    let _lock = acquire_session_record_lock(context, &record.id).unwrap();
    match change {
        Change::Draft => {
            fs::write(root.join("pane"), pane(AgentKind::Claude, Scenario::Draft)).unwrap()
        }
        Change::Agent => record.agent = "codex".into(),
        Change::CreatedAt => record.created_at = "2025-01-01T00:00:00Z".into(),
        Change::Conversation => {
            record.provider_resume.as_mut().unwrap().session_id = "different".into()
        }
        _ => {}
    }
    if matches!(change, Change::Id) {
        let path = session_dir(context, &record.id).join("session.json");
        let mut document: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        document["id"] = json!("different");
        write_private_file(&path, &serde_json::to_vec(&document).unwrap()).unwrap();
    } else {
        relaunch_locked(context, record, root, "idle");
        if matches!(change, Change::Notification) {
            let registry = unread_mail(context, record);
            let mut data: serde_json::Value =
                serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
            data["notifications"] = json!({"pending": {
                "schema_version": "agent-session.notification-generation.v1",
                "target_session_id": record.id,
                "target_incarnation": coordination::incarnation(record).unwrap(),
                "state": "attempting", "generation": 1, "attempted_generation": 1,
                "attempted_at_epoch": coordination::now_epoch()
            }});
            write_private_file(&registry, &serde_json::to_vec(&data).unwrap()).unwrap();
            // Normalize the synthetic receipt under its real recipient key.
            coordination::lock_registry(context)
                .unwrap()
                .save()
                .unwrap();
        }
    }
}

fn queued_clear(change: Change) {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    let (context, mut record, tmux) = tests::fixture(&tmp, AgentKind::Claude);
    let initial = if matches!(change, Change::AfterSubmission) {
        "idle"
    } else {
        "busy"
    };
    let busy = configure(&mut record, root, initial);
    write_session_record(&context, &record).unwrap();
    install_fixture_tmux(&tmp, &context, &record, &tmux);
    fs::write(root.join("pane"), pane(AgentKind::Claude, Scenario::Clean)).unwrap();
    let bin = root.join("fake-claude");
    fs::write(
        &bin,
        r#"#!/bin/sh
[ "$*" = 'agents --json' ] || exit 42
[ -n "$CLAUDE_CONFIG_DIR" ] || exit 43
: > "$CLAUDE_CONFIG_DIR/probed"
cat "$CLAUDE_CONFIG_DIR/agents.json"
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let _claude = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", bin.to_str().unwrap());
    let prompt = root.join("card");
    fs::write(&prompt, CARD).unwrap();
    let _fixture = test_control::install_events(root);
    let id = record.id.clone();
    let observer_root = root.to_owned();
    let _observer = test_control::on(
        &context,
        Phase::ClearSubmitted,
        "",
        move |context, launch| {
            assert!(coordination::wake_deferral::active(context, &id, launch));
            if matches!(change, Change::AfterSubmission) {
                let mut next = load_session_record(context, &id).unwrap();
                {
                    let _lock = acquire_session_record_lock(context, &id).unwrap();
                    relaunch_locked(context, &mut next, &observer_root, "idle");
                }
                let replacement = coordination::incarnation(&next).unwrap();
                observe_clear_hook(context, &id, &replacement, "unrelated-conversation").unwrap();
                return;
            }
            fs::write(
                observer_root.join("pane"),
                pane(AgentKind::Claude, Scenario::Clean),
            )
            .unwrap();
            observe_clear_hook(context, &id, launch, "fresh-conversation").unwrap();
        },
    );
    let result = thread::scope(|scope| {
        let args = ConversationArgs {
            id: record.id.clone(),
            expect_idle: true,
            timeout: 1,
            tmux_bin: Some(tmux),
            format: crate::OutputFormat::Json,
        };
        let options = ClearOptions {
            // One window covers the whole wait, across a relaunch. The longest
            // cases wait for two probes of up to 4 s each (8 s), which leaves
            // 7 s for the relaunch and the final admission.
            wait_idle: Some(15),
            initial_prompt_file: Some(prompt),
            ..Default::default()
        };
        let clear = scope.spawn(|| operation(&context, args, Operation::Clear(options)));
        if matches!(change, Change::AfterSubmission) {
            return clear.join().unwrap();
        }
        // Each probe has 4 s from the start of its own wait. The clear must
        // still be running, so `wait_idle` above also bounds all probes together.
        let wait_for_probe = |dir: &Path| {
            let deadline = Instant::now() + Duration::from_secs(4);
            while !dir.join("probed").exists() {
                assert!(
                    !clear.is_finished() && Instant::now() < deadline,
                    "missing busy probe"
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for_probe(&busy);
        if matches!(change, Change::Repeated) {
            {
                let _lock = acquire_session_record_lock(&context, &record.id).unwrap();
                relaunch_locked(&context, &mut record, root, "busy");
            }
            wait_for_probe(&crate::session_effective_provider_config_dir(&record).unwrap());
        }
        replace_while_waiting(&context, &mut record, root, change);
        if matches!(change, Change::Notification) {
            wait_for_probe(&crate::session_effective_provider_config_dir(&record).unwrap());
            // Acquiring the lock after the probe waits for that admission to finish.
            let _lock = acquire_session_record_lock(&context, &record.id).unwrap();
            assert!(!root.join("submissions").exists());
            let registry = coordination::lock_registry_observational(&context).unwrap();
            let err = coordination::ensure_notification_submission_not_in_progress(
                &registry.registry,
                &record.id,
                &coordination::incarnation(&record).unwrap(),
            )
            .unwrap_err();
            assert_eq!(
                err.code(),
                "coordination-notification-submission-in-progress"
            );
            drop(registry);
            // Finish the notification, retaining the unread mail for the next probe.
            unread_mail(&context, &record);
        }
        clear.join().unwrap()
    });
    let submitted = fs::read_to_string(root.join("submissions")).unwrap_or_default();
    if !matches!(change, Change::Relaunch | Change::Notification) {
        let err = result.unwrap_err();
        let receipt = &err.details().unwrap()["receipt"];
        let code = match change {
            Change::Id => "session-record-mismatch",
            Change::Conversation => "conversation-state-changed",
            Change::Draft => "send-composer-not-empty",
            _ => "session-runtime-changed",
        };
        assert_eq!(err.code(), code);
        if matches!(change, Change::AfterSubmission) {
            assert_eq!(submitted, "/clear\n");
            assert_eq!(receipt["outcome"], "clear-submission-unknown");
            assert_eq!(
                receipt["session_incarnation"],
                coordination::incarnation(&record).unwrap()
            );
            assert_eq!(receipt["prompt_sent"], false);
        } else {
            assert!(submitted.is_empty());
            assert_eq!(receipt["outcome"], "refused");
            assert!(receipt["clear_submitted_at"].is_null());
        }
        return;
    }
    assert_eq!(
        result.as_ref().map_err(|e| e.code()).map(|v| v.changed),
        Ok(true)
    );
    let result = result.unwrap();
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(result.receipt_path.unwrap()).unwrap()).unwrap();
    assert_eq!(receipt["outcome"], "completed");
    assert_eq!(
        receipt["session_incarnation"],
        coordination::incarnation(&record).unwrap()
    );
    assert_eq!(receipt["new_provider_session_id"], "fresh-conversation");
    assert_eq!(receipt["prompt_sent"], true);
    assert_eq!(
        receipt["prompt_sha256"],
        coordination::digest_bytes(CARD.as_bytes())
    );
    assert_eq!(submitted, format!("/clear\n{CARD}\n"));
    let current = load_session_record(&context, &record.id).unwrap();
    assert_eq!(
        current.provider_resume.as_ref().unwrap().session_id,
        "fresh-conversation"
    );
    let links = &current.extra["provider_continuity"]["links"];
    assert_eq!(links[0]["kind"], "resume");
    assert_eq!(links[1]["kind"], "clear");
    assert_eq!(links[1]["from_incarnation"], receipt["session_incarnation"]);
    let state = activity::state_for_view(&context, &current).unwrap();
    assert!(state.current_turn.is_none() && state.last_turn.is_none());
    assert!(
        session_dir(&context, &record.id)
            .join("clear-cards/fresh-conversation.json")
            .exists()
    );
}

#[test]
fn queued_clear_follows_claude_config_relaunch() {
    queued_clear(Change::Relaunch);
}

#[test]
fn relaunch_after_submission_never_replays_or_sends_the_card() {
    queued_clear(Change::AfterSubmission);
}

#[test]
fn queued_clear_refuses_replaced_session_or_conversation() {
    for change in [
        Change::Id,
        Change::Agent,
        Change::CreatedAt,
        Change::Conversation,
    ] {
        queued_clear(change);
    }
}

#[test]
fn queued_clear_refuses_a_second_relaunch_before_input() {
    queued_clear(Change::Repeated);
}

#[test]
fn queued_clear_preserves_a_draft_on_the_replacement() {
    queued_clear(Change::Draft);
}

#[test]
fn queued_clear_waits_for_replacement_notification_submission() {
    queued_clear(Change::Notification);
}
