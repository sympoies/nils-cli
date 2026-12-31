use super::*;
use crate::cli::SpecialKey;
use crate::coordination::broker::test_support;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::{fs, thread};

#[path = "auth_recovery_tests.rs"]
mod auth_recovery_tests;

#[path = "restart_claude_exit_tests.rs"]
mod claude_exit_tests;

#[path = "restart_codex_tmux_tests.rs"]
mod codex_tmux;

#[path = "restart_preflight_tests.rs"]
pub(super) mod preflight_tests;

#[path = "restart_fixture_tests.rs"]
mod fixture_tests;

#[path = "restart_local_claude_tests.rs"]
mod local_claude;

#[path = "restart_fixture.rs"]
mod fixture;
use fixture::fake_tmux;

#[path = "provider_continuity_tests.rs"]
mod provider_continuity_tests;

const ID: &str = "restart-fixture";
const OLD: &str = "exited-incarnation";
const CONVERSATION: &str = "provider-conversation";

fn context(root: &Path) -> CliContext {
    CliContext {
        state_dir: root.join("state"),
        host: None,
    }
}

fn executable(path: &Path, body: &str) -> PathBuf {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}

/// A Claude session whose runtime exited on its own: its pane process group is
/// gone and its launch wrapper's `broker stop` already revoked the broker, but
/// the last heartbeat is still inside the freshness window.
fn seed_exited_session(context: &CliContext, root: &Path) -> SessionRecord {
    seed_exited_session_for(context, root, ID)
}

fn seed_exited_session_for(context: &CliContext, root: &Path, id: &str) -> SessionRecord {
    let cwd = root.join("repo");
    fs::create_dir_all(&cwd).unwrap();
    let agent_bin = executable(
        &root.join("claude"),
        "#!/bin/sh\n[ \"$1\" = --version ] && printf '9.9.9 (Fixture)\\n'\n",
    );
    let group = test_support::exited_process_group();
    let mut identity = test_support::process_group_identity(group);
    identity["launch_id"] = json!(OLD);
    let record: SessionRecord = serde_json::from_value(json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": id,
        "agent": "claude",
        "agent_bin": agent_bin,
        "mode": "interactive",
        "title": null,
        "cwd": cwd,
        "tmux_session": format!("as-{id}"),
        "prompt_file": null,
        "log_file": null,
        "created_at": "2030-01-01T00:00:00Z",
        "updated_at": "2030-01-01T00:00:00Z",
        "provider_resume": {
            "provider": "claude",
            "session_id": CONVERSATION,
            "captured_at": "2030-01-01T00:00:00Z",
            "capture_method": "fixture",
            "resume_args": ["--resume", CONVERSATION]
        },
        "runtime": {
            "kind": "tmux",
            "tmux_session": format!("as-{id}"),
            "generation": 1,
            "started_at": "2030-01-01T00:00:00Z",
            "launch_id": OLD
        },
        "delete_tmux_identity": identity.clone(),
        "origin": {"parent":{"session_id":"origin-parent","machine":"worker-host"}},
        "workspace": "example-workspace",
        "agent_args": []
    }))
    .unwrap();
    crate::write_session_record(context, &record).unwrap();
    test_support::seed_live_broker(context, id, OLD, identity);
    crate::coordination::revoke(context, &record).unwrap();
    record
}

fn claude_hook(context: &CliContext, launch: &str, payload: Value) {
    claude_hook_for(context, ID, launch, payload);
}

fn claude_hook_for(context: &CliContext, id: &str, launch: &str, payload: Value) {
    crate::activity::ingest_provider_hook_input(
        context,
        AgentKind::Claude,
        None,
        crate::activity::ProviderHookInput {
            id,
            runtime_id: launch,
            payload: &serde_json::to_vec(&payload).unwrap(),
            attention_authority: None,
        },
    )
    .unwrap();
}

fn session_ready(context: &CliContext, launch: &str) {
    session_ready_for(context, ID, launch);
}

fn session_ready_for(context: &CliContext, id: &str, launch: &str) {
    claude_hook_for(
        context,
        id,
        launch,
        json!({"hook_event_name": "SessionStart", "source": "resume", "session_id": CONVERSATION}),
    );
}

/// Resume the exited fixture into a running runtime and return its launch id.
fn running_session(context: &CliContext, tmux: &Path) -> String {
    // These tests drive startup activity themselves, including busy and
    // pre-prompt states. Set up the runtime at the launch boundary.
    let record = load_session_record(context, ID).unwrap();
    let (lock, record) = crate::session_record::lock_for_relaunch(context, &record, None).unwrap();
    let outcome = crate::resume_session_locked(context, record, tmux).expect("resume fixture");
    release_bootstrap(outcome.bootstrap, lock);
    launch_id(&load_session_record(context, ID).unwrap()).unwrap()
}

fn restart_args(tmux: &Path, force: bool, ready_timeout: u64) -> RestartArgs {
    RestartArgs {
        id: ID.to_string(),
        expected_incarnation: None,
        force,
        stop_timeout: 5,
        ready_timeout,
        tmux_bin: Some(tmux.to_path_buf()),
        format: nils_common::cli_contract::OutputFormat::Json,
    }
}

/// Fail the next post-launch persistence of restarts in `context` only.
fn arm_post_launch_failure(context: &CliContext) {
    fs::create_dir_all(&context.state_dir).unwrap();
    fs::write(context.state_dir.join(FAIL_POST_LAUNCH), "").unwrap();
}

fn details(error: &CliError) -> Value {
    serde_json::to_value(&error.clone().into_inner().details).unwrap()
}

/// Right after a provider exits cleanly, `resume` was refused with "the prior
/// coordination incarnation is still live" until the exited incarnation's
/// last heartbeat aged out, although its runtime was verified stopped.
#[test]
fn resume_right_after_a_provider_exit_relaunches_the_stopped_incarnation() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    assert!(coordination::broker::heartbeat_fresh(&context, ID, OLD, 0));
    let tmux = fake_tmux(tmp.path());

    on_relaunch(&context, OLD, session_ready);
    let resumed = match crate::resume_session_by_id(&context, ID, &tmux) {
        Ok(view) => serde_json::to_value(view).unwrap(),
        Err(error) => panic!(
            "resume after exit failed: {error:?}\n{}",
            fs::read_to_string(tmp.path().join("tmux.log")).unwrap_or_default()
        ),
    };
    assert_eq!(resumed["status"], "running");
    let record = load_session_record(&context, ID).unwrap();
    let runtime = record.runtime.as_ref().unwrap();
    assert_ne!(runtime.launch_id, OLD);
    assert_eq!(runtime.generation, 2);
    assert_eq!(
        record.provider_resume.as_ref().unwrap().session_id,
        CONVERSATION
    );
}

// Keep both creates in flight so they occupy slots even while the
// relaunch fixture's tmux only models the unrelated running session.
fn hold_replacement(
    context: &CliContext,
    running: &SessionRecord,
) -> (crate::CreatedRecord, crate::CreatedRecord) {
    use crate::{RecordRequest, admission::create_record_with_lineage, cli};
    let listing = executable(
        &context.state_dir.join("list-sessions"),
        &format!("#!/bin/sh\necho '$1 {}'\n", running.tmux_session),
    );
    fs::write(
        context.state_dir.join("admission.json"),
        r#"{"max_active_sessions":2}"#,
    )
    .unwrap();
    let create = |id, replaces| {
        create_record_with_lineage(
            RecordRequest {
                context,
                agent: AgentKind::Codex,
                mode: "interactive",
                coordination_mode: cli::CoordinationMode::Advisory,
                title: None,
                title_state: None,
                explicit_id: Some(id),
                cwd: &context.state_dir,
                prompt: None,
                log_file_name: None,
                provider_resume: None,
                agent_args: Vec::new(),
                agent_bin: None,
            },
            None,
            None,
            replaces,
            Some(&listing),
            None,
        )
        .unwrap()
    };
    let pair = (create("old", None), create("new", Some("old")));
    let (occupancy, _) = crate::admission::snapshot(context, Some(&listing)).unwrap();
    assert_eq!(json!(occupancy)["active_sessions"], 3);
    pair
}

#[test]
fn restart_during_replacement_refuses_before_provider_exit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let running = load_session_record(&context, ID).unwrap();
    let (_old, candidate) = hold_replacement(&context, &running);

    let error = restart(&context, &restart_args(&tmux, false, 5)).unwrap_err();
    assert_eq!(error.code(), "session-capacity-exceeded", "{error:?}");
    assert_eq!(crate::session_status(&context, &tmux, &running), "running");
    assert!(
        !fs::read_to_string(tmp.path().join("tmux.log"))
            .unwrap()
            .contains("paste-buffer")
    );

    // Back at the normal limit, restart can reuse its own slot.
    candidate.session_storage.cleanup_if_current();
    drop(candidate);
    let watcher = on_relaunched_prompt(&context, tmp.path(), &launch);
    let receipt = restart(&context, &restart_args(&tmux, false, 30)).unwrap();
    watcher.join().unwrap();
    assert_eq!(receipt.outcome, "ready");
}

#[test]
fn idle_restart_relaunches_in_place_and_reports_a_ready_receipt() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    let origin = crate::origin::Fields::of(&seed_exited_session(&context, tmp.path()));
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);
    let watcher = on_relaunched_prompt(&context, tmp.path(), &old_launch);

    let mut args = restart_args(&tmux, false, 30);
    args.expected_incarnation = Some(old_launch.clone());
    let receipt = restart(&context, &args);
    watcher.join().unwrap();

    let receipt = match receipt {
        Ok(receipt) => serde_json::to_value(receipt).unwrap(),
        Err(error) => panic!(
            "restart failed: {error:?}\n{}",
            fs::read_to_string(tmp.path().join("tmux.log")).unwrap_or_default()
        ),
    };
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(crate::origin::Fields::of(&record), origin);
    let new_launch = launch_id(&record).unwrap();
    assert_ne!(new_launch, old_launch);
    assert_eq!(receipt["outcome"], "ready");
    assert_eq!(receipt["stop_method"], "provider-exit");
    assert_eq!(receipt["provider_session_id"], CONVERSATION);
    assert_eq!(receipt["tmux_session"], "as-restart-fixture");
    assert_eq!(receipt["old"]["session_incarnation"], old_launch.as_str());
    assert_eq!(receipt["old"]["generation"], 2);
    assert_eq!(receipt["new"]["session_incarnation"], new_launch.as_str());
    assert_eq!(receipt["new"]["generation"], 3);
    assert_eq!(receipt["new"]["provider_version"], "9.9.9 (Fixture)");
    assert_eq!(receipt["native_notice"]["reason"], "host-rule-disabled");
    assert!(receipt["new"]["pane_pid"].is_i64());
    assert!(receipt["ready_at"].is_string());
    assert_eq!(
        record.provider_resume.as_ref().unwrap().session_id,
        CONVERSATION
    );
    let log = fs::read_to_string(tmp.path().join("tmux.log")).unwrap();
    // The exit command was typed and the provider left on its own.
    assert!(
        log.contains("paste-buffer") && !log.contains("if-shell"),
        "{log}"
    );
    // The relaunched incarnation owns a ready coordination broker again, so
    // mailbox delivery reaches it.
    let broker = coordination::broker::status(
        &context,
        crate::cli::BrokerStatusArgs {
            session: ID.to_string(),
            capability_file: None,
            authenticated: false,
            format: nils_common::cli_contract::OutputFormat::Json,
        },
    )
    .unwrap();
    assert_eq!(broker["session_incarnation"], new_launch.as_str());
    assert_eq!(broker["state"], "ready");
}

#[test]
fn relaunch_rechecks_the_observed_incarnation_after_locking() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let observed = seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let current = running_session(&context, &tmux);
    let before = log(tmp.path());
    let Err(error) = crate::session_record::lock_for_relaunch(&context, &observed, Some(OLD))
    else {
        panic!("admitted the replacement against a stale observation");
    };
    assert_eq!(error.code(), "session-incarnation-conflict");
    assert_eq!(details(&error)["actual_session_incarnation"], current);
    assert_eq!(log(tmp.path()), before);
}

#[test]
fn matching_incarnation_does_not_admit_a_restart_over_a_draft() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let screen = tmp.path().join("screen");
    let draft = fs::read_to_string(&screen).unwrap().replace('❯', "❯ draft");
    fs::write(&screen, &draft).unwrap();
    let mut args = restart_args(&tmux, false, 1);
    args.expected_incarnation = Some(launch);
    let error = restart(&context, &args).unwrap_err();
    assert_eq!(error.code(), "restart-session-not-idle");
    assert_eq!(details(&error)["cause"], "send-composer-not-empty");
    assert_eq!(fs::read_to_string(screen).unwrap(), draft);
    assert!(!log(tmp.path()).contains("paste-buffer"));
}

#[test]
fn busy_session_is_refused_without_force_and_left_running() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    claude_hook(
        &context,
        &launch,
        json!({"hook_event_name": "UserPromptSubmit", "session_id": CONVERSATION, "prompt": "work"}),
    );

    let mut args = restart_args(&tmux, false, 1);
    args.expected_incarnation = Some(launch.clone());
    let error = restart(&context, &args).unwrap_err();

    assert_eq!(error.code(), "restart-session-not-idle");
    assert_eq!(details(&error)["cause"], "send-session-not-idle");
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(launch_id(&record).as_deref(), Some(launch.as_str()));
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
    let log = fs::read_to_string(tmp.path().join("tmux.log")).unwrap();
    assert!(
        !log.contains("send-keys") && !log.contains("if-shell"),
        "{log}"
    );
}

#[test]
fn failed_relaunch_leaves_a_receipt_and_a_resumable_session() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);
    fs::write(tmp.path().join("fail-launch"), "").unwrap();

    let error = restart(&context, &restart_args(&tmux, false, 1)).unwrap_err();

    assert_eq!(
        error.code(),
        "restart-relaunch-failed",
        "{error:?}\n{}",
        fs::read_to_string(tmp.path().join("tmux.log")).unwrap()
    );
    let details = details(&error);
    let recovery = format!("agent-session resume {ID}");
    assert_eq!(details["recovery"], recovery.as_str());
    let receipt = &details["receipt"];
    assert_eq!(receipt["outcome"], "relaunch-failed");
    assert_eq!(receipt["stop_method"], "provider-exit");
    assert_eq!(receipt["old"]["session_incarnation"], old_launch.as_str());
    assert!(receipt["stopped_at"].is_string());
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(crate::session_status(&context, &tmux, &record), "stopped");

    // The printed recovery command relaunches the same conversation.
    fs::remove_file(tmp.path().join("fail-launch")).unwrap();
    on_relaunch(&context, OLD, session_ready);
    crate::resume_session_by_id(&context, ID, &tmux).expect("recovery resume");
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
    assert_ne!(launch_id(&record).as_deref(), Some(old_launch.as_str()));
    assert_eq!(
        record.provider_resume.as_ref().unwrap().session_id,
        CONVERSATION
    );
}

fn log(root: &Path) -> String {
    fs::read_to_string(root.join("tmux.log")).unwrap_or_default()
}

/// Run `action` once the relaunch replaced `old_launch`.
fn on_relaunch(
    context: &CliContext,
    old_launch: &str,
    action: impl FnOnce(&CliContext, &str) + Send + 'static,
) -> test_control::Hook {
    test_control::on(context, test_control::Phase::Ready, old_launch, action)
}

/// Like the provider, report the resumed prompt only once the relaunched pane
/// runs, after resume activated the new runtime.
fn on_relaunched_prompt(
    context: &CliContext,
    _root: &Path,
    old_launch: &str,
) -> test_control::Hook {
    on_relaunch(context, old_launch, session_ready)
}

/// Queue one mailbox notification for the running fixture incarnation.
fn queued_notification(
    context: &CliContext,
    root: &Path,
) -> crate::coordination::NotificationCandidate {
    let env = fs::read_to_string(root.join("env")).unwrap();
    let capability = env
        .lines()
        .find_map(|line| line.strip_prefix("AGENT_SESSION_CAPABILITY_FILE="))
        .unwrap();
    let body = root.join("body.md");
    fs::write(&body, "status?").unwrap();
    crate::coordination::mailbox::send(
        context,
        crate::cli::MessageSendArgs {
            from_session: ID.to_string(),
            to_session: Some(ID.to_string()),
            to_machine: None,
            expect_label: None,
            body_file: body,
            capability_file: Some(PathBuf::from(capability)),
            idempotency_key: "restart-fixture-note".to_string(),
            reply_to: None,
            reply_by: None,
            expires_in: None,
            format: nils_common::cli_contract::OutputFormat::Json,
            category: None,
        },
    )
    .expect("queue a notification");
    coordination::pending_notifications(context)
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.target_session_id == ID)
        .expect("queued notification")
}

fn try_notification(
    context: &CliContext,
    candidate: &crate::coordination::NotificationCandidate,
) -> bool {
    let mut guard = coordination::lock_session_quiescence(
        context,
        &candidate.target_session_id,
        &candidate.target_incarnation,
    )
    .unwrap();
    guard.begin_notification_attempt(candidate).unwrap()
}

/// An exact notification submission already in progress must refuse the
/// restart before the exit command is typed, not only at the later stop.
#[test]
fn in_progress_notification_refuses_before_the_exit_command() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let candidate = queued_notification(&context, tmp.path());
    assert!(try_notification(&context, &candidate));

    let error = restart(&context, &restart_args(&tmux, false, 1)).unwrap_err();

    assert_eq!(
        error.code(),
        "coordination-notification-submission-in-progress"
    );
    assert_eq!(
        details(&error)["recovery"],
        json!({
            "kind": "notification-submission-wait",
            "owner": "agent-session-serve",
            "automatic": true
        })
    );
    assert!(
        !log(tmp.path()).contains("paste-buffer"),
        "{}",
        log(tmp.path())
    );
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
}

/// Between the exit command and the stop, new notification attempts and
/// terminal input are fenced; a provider that does not leave on its own is
/// left running without --force, and the fence is released afterwards.
#[test]
fn exit_wait_fences_input_and_never_kills_without_force() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let candidate = queued_notification(&context, tmp.path());
    fs::write(tmp.path().join("hold-exit"), "").unwrap();
    let raced_candidate = candidate.clone();
    let raced_tmux = tmux.to_path_buf();
    let racer = test_control::on(
        &context,
        test_control::Phase::ExitRequested,
        "",
        move |context, _| {
            assert!(!try_notification(context, &raced_candidate));
            let error = crate::send::send_to_session(
                context,
                crate::cli::SendArgs {
                    sender: None,
                    origin: None,
                    id: ID.into(),
                    text: Some("new work".into()),
                    text_stdin: false,
                    keys: vec![SpecialKey::Enter],
                    allow_blocked: false,
                    expect_label: None,
                    guards: GuardArgs::default(),
                    tmux_bin: Some(raced_tmux),
                    format: nils_common::cli_contract::OutputFormat::Json,
                },
            )
            .unwrap_err();
            assert_eq!(error.code(), "session-restarting");
        },
    );
    let mut args = restart_args(&tmux, false, 1);
    args.stop_timeout = 2;
    let error = restart(&context, &args).unwrap_err();
    racer.join().unwrap();

    assert_eq!(error.code(), "restart-exit-timeout");
    assert_eq!(details(&error)["receipt"]["outcome"], "exit-timeout");
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(launch_id(&record).as_deref(), Some(launch.as_str()));
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
    assert!(!log(tmp.path()).contains("if-shell"), "{}", log(tmp.path()));
    assert!(try_notification(&context, &candidate));
}

/// A resume that replaces the runtime while the restart waits for the exit is
/// kept, and the restart reports it with its receipt.
#[test]
fn runtime_replaced_during_the_exit_wait_is_reported_and_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    fs::write(tmp.path().join("hold-exit"), "").unwrap();
    let root = tmp.path().to_path_buf();
    let replacement_tmux = tmux.to_path_buf();
    let replacement = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let result = replacement.clone();
    let replacer = test_control::on(
        &context,
        test_control::Phase::ExitRequested,
        "",
        move |context, _| {
            let _lock = crate::acquire_session_record_lock(context, ID).unwrap();
            let pane = fs::read_to_string(root.join("pane")).unwrap();
            let _ = ProcessCommand::new("kill")
                .args(["--", &format!("-{}", pane.trim())])
                .status();
            fs::remove_file(root.join("running")).unwrap();
            fs::remove_file(root.join("hold-exit")).unwrap();
            let record = load_session_record(context, ID).unwrap();
            coordination::revoke(context, &record).unwrap();
            crate::resume_session_locked(context, record, &replacement_tmux).unwrap();
            *result.lock().unwrap() =
                launch_id(&load_session_record(context, ID).unwrap()).unwrap();
        },
    );
    let error = restart(&context, &restart_args(&tmux, false, 1)).unwrap_err();
    replacer.join().unwrap();

    assert_eq!(error.code(), "restart-superseded");
    let details = details(&error);
    assert_eq!(details["receipt"]["outcome"], "superseded");
    assert_eq!(
        details["recovery"],
        format!("agent-session glance {ID}").as_str()
    );
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(launch_id(&record).unwrap(), *replacement.lock().unwrap());
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
}

/// Every readiness observation is capped by --ready-timeout, even one that
/// stalls, and an unready relaunch reports how to inspect it.
#[test]
fn ready_timeout_bounds_a_stalled_readiness_observation() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);
    let root = tmp.path().to_path_buf();
    let staller = on_relaunch(&context, &old_launch, move |_, _| {
        fs::write(root.join("stall"), "").unwrap();
    });
    let mut args = restart_args(&tmux, false, 2);
    args.expected_incarnation = Some(old_launch.clone());
    let error = restart(&context, &args).unwrap_err();
    staller.join().unwrap();

    assert_eq!(error.code(), "restart-not-ready");
    let details = details(&error);
    assert_eq!(details["receipt"]["outcome"], "not-ready");
    assert_eq!(
        details["recovery"],
        format!("agent-session glance {ID}").as_str()
    );
    let observations = test_control::observations(&context);
    assert!(
        !observations.is_empty(),
        "the stalled observation was never attempted"
    );
    assert!(
        observations
            .iter()
            .all(|timeout| *timeout <= Duration::from_secs(2))
    );
    assert_eq!(test_control::elapsed(&context), Duration::from_secs(2));
}

#[test]
fn relaunched_provider_exit_reports_the_resume_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);
    let root = tmp.path().to_path_buf();
    let crasher = on_relaunch(&context, &old_launch, move |_, _| {
        fs::remove_file(root.join("running")).unwrap();
    });

    let error = restart(&context, &restart_args(&tmux, false, 5)).unwrap_err();
    crasher.join().unwrap();
    assert_eq!(error.code(), "restart-not-ready");
    let details = details(&error);
    assert_eq!(details["receipt"]["outcome"], "relaunch-exited");
    assert_eq!(
        details["recovery"],
        format!("agent-session resume {ID}").as_str()
    );
}

/// A persistence failure after the relaunch still returns the receipt with
/// the new incarnation and a command to inspect the running session.
#[test]
fn post_launch_persistence_failure_keeps_the_receipt() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);
    arm_post_launch_failure(&context);

    let error = restart(&context, &restart_args(&tmux, false, 1)).unwrap_err();

    assert_eq!(error.code(), "restart-post-launch-failed");
    let details = details(&error);
    let record = load_session_record(&context, ID).unwrap();
    let launch = launch_id(&record).unwrap();
    assert_ne!(launch, old_launch);
    assert_eq!(
        details["receipt"]["new"]["session_incarnation"],
        launch.as_str()
    );
    assert_eq!(
        details["recovery"],
        format!("agent-session glance {ID}").as_str()
    );
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
}

/// --force overrides only idle quiescence: a pane whose runtime identity does
/// not match the session is refused and left running, never terminated.
#[test]
fn force_never_overrides_a_runtime_identity_mismatch() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    let env = tmp.path().join("env");
    let foreign = fs::read_to_string(&env).unwrap().replace(
        &format!("AGENT_SESSION_RUNTIME_ID={launch}"),
        "AGENT_SESSION_RUNTIME_ID=foreign",
    );
    fs::write(&env, foreign).unwrap();

    let error = restart(&context, &restart_args(&tmux, true, 1)).unwrap_err();

    assert_eq!(error.code(), "restart-identity-unverified");
    assert_eq!(details(&error)["cause"], "send-identity-mismatch");
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(launch_id(&record).as_deref(), Some(launch.as_str()));
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
    assert!(!log(tmp.path()).contains("if-shell"), "{}", log(tmp.path()));
}

/// The readiness status probe is capped by --ready-timeout as well: a stalled
/// tmux has-session must not hold the restart for the fixed probe timeout.
#[test]
fn ready_timeout_bounds_a_stalled_status_probe() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);
    let root = tmp.path().to_path_buf();
    let staller = on_relaunch(&context, &old_launch, move |_, _| {
        fs::write(root.join("stall-status"), "").unwrap();
    });
    let error = restart(&context, &restart_args(&tmux, false, 2)).unwrap_err();
    staller.join().unwrap();

    assert_eq!(error.code(), "restart-not-ready");
    let details = details(&error);
    assert_eq!(details["receipt"]["outcome"], "not-ready");
    assert_eq!(
        details["recovery"],
        format!("agent-session glance {ID}").as_str()
    );
    let observations = test_control::observations(&context);
    assert!(
        !observations.is_empty(),
        "the stalled observation was never attempted"
    );
    assert!(
        observations
            .iter()
            .all(|timeout| *timeout <= Duration::from_secs(2))
    );
    assert_eq!(test_control::elapsed(&context), Duration::from_secs(2));
}

/// A lifecycle writer that holds the session record past the stop timeout
/// after the exit leaves the restart with its receipt and a recovery command.
#[test]
fn post_exit_record_lock_contention_returns_the_receipt() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    fs::write(tmp.path().join("hold-exit"), "").unwrap();
    let (release, released) = std::sync::mpsc::channel();
    let holder = std::sync::Arc::new(std::sync::Mutex::new(None));
    let thread_slot = holder.clone();
    let root = tmp.path().to_path_buf();
    let event = test_control::on(
        &context,
        test_control::Phase::ExitRequested,
        "",
        move |context, _| {
            let context = context.clone();
            let (acquired, ready) = std::sync::mpsc::channel();
            *thread_slot.lock().unwrap() = Some(thread::spawn(move || {
                let _lock = crate::acquire_session_record_lock(&context, ID).unwrap();
                let pane = fs::read_to_string(root.join("pane")).unwrap();
                let _ = ProcessCommand::new("kill")
                    .args(["--", &format!("-{}", pane.trim())])
                    .status();
                fs::remove_file(root.join("running")).unwrap();
                acquired.send(()).unwrap();
                released.recv().unwrap();
            }));
            ready.recv().unwrap();
        },
    );
    let mut args = restart_args(&tmux, false, 1);
    // The lock is already held and the provider has exited at this boundary.
    // A zero budget exercises the real nonblocking lock refusal without a poll.
    args.stop_timeout = 0;
    let result = restart(&context, &args);
    release.send(()).unwrap();
    holder.lock().unwrap().take().unwrap().join().unwrap();
    event.join().unwrap();
    let error = result.unwrap_err();

    assert_eq!(error.code(), "restart-stop-failed", "{error:?}");
    let details = details(&error);
    assert_eq!(details["cause"], "session-record-lock-timeout");
    assert_eq!(details["receipt"]["outcome"], "stop-failed");
    assert_eq!(
        details["receipt"]["old"]["session_incarnation"],
        launch.as_str()
    );
    assert_eq!(
        details["recovery"],
        format!("agent-session glance {ID}").as_str()
    );
}

/// A second restart that overlaps the first is refused and leaves the first
/// restart's fence in place, so input stays fenced until the first ends.
#[test]
fn overlapping_restart_is_refused_and_keeps_the_first_fence() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let candidate = queued_notification(&context, tmp.path());
    fs::write(tmp.path().join("hold-exit"), "").unwrap();
    let raced_tmux = tmux.to_path_buf();
    let raced_candidate = candidate.clone();
    let second = test_control::on(
        &context,
        test_control::Phase::ExitRequested,
        "",
        move |context, _| {
            let second = restart(context, &restart_args(&raced_tmux, false, 1)).unwrap_err();
            assert_eq!(second.code(), "restart-in-progress");
            assert!(!try_notification(context, &raced_candidate));
            let sent = crate::send::send_to_session(
                context,
                crate::cli::SendArgs {
                    sender: None,
                    origin: None,
                    id: ID.into(),
                    text: Some("new work".into()),
                    text_stdin: false,
                    keys: vec![SpecialKey::Enter],
                    allow_blocked: false,
                    expect_label: None,
                    guards: GuardArgs::default(),
                    tmux_bin: Some(raced_tmux),
                    format: nils_common::cli_contract::OutputFormat::Json,
                },
            );
            assert_eq!(sent.unwrap_err().code(), "session-restarting");
        },
    );
    let mut args = restart_args(&tmux, false, 1);
    args.stop_timeout = 3;
    let first = restart(&context, &args).unwrap_err();
    second.join().unwrap();

    assert_eq!(first.code(), "restart-exit-timeout");
    assert_eq!(log(tmp.path()).matches("paste-buffer").count(), 1);
    assert!(try_notification(&context, &candidate));
}

/// The post-launch failpoint is scoped to its state directory, so a restart
/// elsewhere in the same test process is unaffected.
#[test]
fn post_launch_failpoint_is_scoped_to_its_state_dir() {
    let armed = tempfile::TempDir::new().unwrap();
    arm_post_launch_failure(&context(armed.path()));
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);
    let watcher = on_relaunched_prompt(&context, tmp.path(), &old_launch);

    let receipt = restart(&context, &restart_args(&tmux, false, 30));
    watcher.join().unwrap();

    assert_eq!(receipt.map(|receipt| receipt.outcome).ok(), Some("ready"));
}

/// The structured idle listing the restarted provider earns after its wake
/// Stop, fenced to the new incarnation at the accepted revision, exactly as
/// the native sampler stores it.
fn observe_restarted_idle(context: &CliContext, launch: &str, generation: u64) {
    let dir = crate::session_dir(context, ID);
    let activity: Value =
        serde_json::from_slice(&fs::read(dir.join("activity.json")).unwrap()).unwrap();
    fs::write(
        dir.join("activity.shadow.json"),
        json!({
            "schema_version": "agent-session.activity-shadow.v1",
            "runtime_id": launch,
            "runtime_generation": generation,
            "activity_revision": activity["state"]["revision"],
            "observation": {
                "observer_version": "claude-agents.v1",
                "rule_id": "claude_agents_idle",
                "observed_at": Timestamp::now().to_string(),
                "projection": "waiting",
                "disagrees": true,
            },
        })
        .to_string(),
    )
    .unwrap();
}

/// After an in-place restart, the turn-end evidence of the NEW incarnation
/// settles the activity phase; the session must not stay working while its
/// pane is idle (sympoies/nils-cli#4238).
#[test]
fn a_restart_wake_turn_settles_from_the_new_incarnations_turn_end() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);

    // The relaunched provider reports readiness through its own SessionStart,
    // so the restart returns a ready receipt for the new generation.
    let watcher = on_relaunched_prompt(&context, tmp.path(), &old_launch);
    let _receipt = restart(&context, &restart_args(&tmux, false, 30)).expect("idle restart");
    watcher.join().unwrap();

    let record = load_session_record(&context, ID).unwrap();
    let runtime = record.runtime.as_ref().unwrap();
    let new_launch = runtime.launch_id.clone();
    assert_ne!(new_launch, old_launch);
    let generation = runtime.generation;

    // The retired incarnation's events must not settle the new one.
    let stale = crate::activity::ingest_provider_hook_input(
        &context,
        AgentKind::Claude,
        None,
        crate::activity::ProviderHookInput {
            id: ID,
            runtime_id: &old_launch,
            payload: &serde_json::to_vec(
                &json!({"hook_event_name": "Stop", "session_id": CONVERSATION,
                        "prompt_id": "stale", "stop_hook_active": false,
                        "background_tasks": []}),
            )
            .unwrap(),
            attention_authority: None,
        },
    )
    .unwrap_err();
    assert_eq!(stale.code(), "runtime-id-mismatch");
    let state = crate::activity::state_for_view(&context, &record).unwrap();
    assert_eq!(state.phase, crate::activity::TurnPhase::Waiting);

    // One mailbox wake: a tool turn without UserPromptSubmit, then its Stop.
    let mut pre = json!({"hook_event_name": "PreToolUse", "session_id": CONVERSATION,
                         "prompt_id": "wake"});
    pre.as_object_mut().unwrap().extend(
        json!({
            "tool_name": "Bash", "tool_use_id": "wake-call",
            "tool_input": {"command": "agent-session message read"},
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    claude_hook(&context, &new_launch, pre.clone());
    let mut post = pre;
    post["hook_event_name"] = json!("PostToolUse");
    post["tool_response"] = json!({"stdout": "", "stderr": "", "interrupted": false});
    claude_hook(&context, &new_launch, post);
    claude_hook(
        &context,
        &new_launch,
        json!({
            "hook_event_name": "Stop", "session_id": CONVERSATION, "prompt_id": "wake",
            "stop_hook_active": false, "background_tasks": [],
        }),
    );

    let state = crate::activity::state_for_view(&context, &record).unwrap();
    assert_eq!(
        state.phase,
        crate::activity::TurnPhase::Working,
        "the wake turn stays open until its idle evidence arrives"
    );

    // The pane is idle now: the native sampler's evidence for the new
    // incarnation lands, and the phase must settle from it.
    observe_restarted_idle(&context, &new_launch, generation);
    let state = crate::activity::state_for_view(&context, &record).unwrap();
    assert_eq!(
        state.phase,
        crate::activity::TurnPhase::Waiting,
        "phase stayed {:?} after the restart and a processed wake",
        state.phase
    );
}

/// Pin the provider CLI the shadow sampler queries: a `claude` stub that still
/// answers the restart's version probe and serves the agents listing with the
/// fixture conversation idle, exactly as a finished turn is listed.
fn pin_idle_provider_listing(root: &Path) {
    let listing = root.join("claude-agents.json");
    fs::write(
        &listing,
        json!([{"sessionId": CONVERSATION, "status": "idle"}]).to_string(),
    )
    .unwrap();
    let agent_bin = root.join("claude");
    let script = format!(
        "#!/bin/sh\n[ -n \"$STUB_PROBE\" ] && exit 0\ncase \"$*\" in\n  \"--version\") printf '9.9.9 (Fixture)\\n' ;;\n  \"agents --json\") exec cat {} ;;\n  *) exit 42 ;;\nesac\n",
        listing.display()
    );
    fs::write(&agent_bin, script).unwrap();
    fs::set_permissions(&agent_bin, fs::Permissions::from_mode(0o755)).unwrap();
    // Same warm-up as the shadow sampler's own test stubs: a just-written
    // script can refuse its first exec, and the sampler must not race that.
    nils_test_support::cmd::retry_executable_file_busy(|| {
        std::process::Command::new(&agent_bin)
            .env("STUB_PROBE", "1")
            .status()
    })
    .unwrap();
    // SAFETY: nextest runs each test in its own process, and no thread reads
    // the provider binary pin before the sampler this test schedules starts.
    unsafe { std::env::set_var("AGENT_SESSION_CLAUDE_BIN", &agent_bin) };
}

/// The same restart, wake and completed turn, but the idle proof arrives
/// through the real shadow-sampling path the serve daemon drives —
/// `annotate_for_view` scheduling one bounded sample against the provider
/// listing — instead of a hand-written evidence file.
/// (sympoies/nils-cli#4238)
#[test]
fn a_restart_wake_turn_settles_from_sampled_provider_idle() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    pin_idle_provider_listing(tmp.path());
    let tmux = fake_tmux(tmp.path());
    let old_launch = running_session(&context, &tmux);
    session_ready(&context, &old_launch);

    // The relaunched provider reports readiness through its own SessionStart,
    // so the restart returns a ready receipt for the new generation.
    let watcher = on_relaunched_prompt(&context, tmp.path(), &old_launch);
    let _receipt = restart(&context, &restart_args(&tmux, false, 30)).expect("idle restart");
    watcher.join().unwrap();

    let record = load_session_record(&context, ID).unwrap();
    let new_launch = record.runtime.as_ref().unwrap().launch_id.clone();
    assert_ne!(new_launch, old_launch);

    // One mailbox wake on the new incarnation: a tool turn without
    // UserPromptSubmit, completed by its Stop.
    let mut pre = json!({"hook_event_name": "PreToolUse", "session_id": CONVERSATION,
                         "prompt_id": "wake"});
    pre.as_object_mut().unwrap().extend(
        json!({
            "tool_name": "Bash", "tool_use_id": "wake-call",
            "tool_input": {"command": "agent-session message read"},
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    claude_hook(&context, &new_launch, pre.clone());
    let mut post = pre;
    post["hook_event_name"] = json!("PostToolUse");
    post["tool_response"] = json!({"stdout": "", "stderr": "", "interrupted": false});
    claude_hook(&context, &new_launch, post);
    claude_hook(
        &context,
        &new_launch,
        json!({
            "hook_event_name": "Stop", "session_id": CONVERSATION, "prompt_id": "wake",
            "stop_hook_active": false, "background_tasks": [],
        }),
    );

    let record = load_session_record(&context, ID).unwrap();
    let state = crate::activity::state_for_view(&context, &record).unwrap();
    assert_eq!(
        state.phase,
        crate::activity::TurnPhase::Working,
        "the wake turn stays open until its idle evidence arrives"
    );

    // The serve daemon's next view poll finds the stored sample older than one
    // sampler interval and schedules a fresh one; drive exactly that poll.
    let dir = crate::session_dir(&context, ID);
    let shadow = dir.join("activity.shadow.json");
    let _ = fs::remove_file(&shadow);
    crate::activity::shadow::annotate_for_view(
        &context, &record, "running", &tmux, state, true, None,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !shadow.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the sampler never stored an idle sample"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let shadow_raw =
        fs::read_to_string(&shadow).unwrap_or_else(|error| format!("<unreadable: {error}>"));
    let state = crate::activity::state_for_view(&context, &record).unwrap();
    assert_eq!(
        state.phase,
        crate::activity::TurnPhase::Waiting,
        "phase stayed {:?} after the restart, the wake and a sampled idle listing; \
         stored shadow: {shadow_raw}",
        state.phase
    );

    // The delete guard's gates all read the settled state now: the evidence
    // gate, the conversation-bound projection and the live listing.
    assert_eq!(
        crate::activity::pending::claude_unsettled(&context, &record),
        Some(None),
        "the delete guard's evidence gate must see the wake turn settled"
    );
    let bound = crate::activity::state_view::bound_claude_state(&context, &record)
        .expect("a provider-session bound read");
    assert_eq!(bound.phase, crate::activity::TurnPhase::Waiting);
    assert!(bound.current_turn.is_none());
    assert_eq!(
        crate::activity::shadow::claude_agents::fresh_state_for(&record, None),
        Ok(crate::activity::shadow::claude_agents::AgentState::Idle),
        "the live listing must still report the conversation idle"
    );
}
