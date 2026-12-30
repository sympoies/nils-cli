use super::*;
use crate::runtime_environment::local_claude_fixture as fixture;
use nils_test_support::GlobalStateLock;
use pretty_assertions::assert_eq;

#[test]
fn local_claude_restart_preserves_the_private_save_and_conversation() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let before = load_session_record(&context, ID).unwrap();
    let launch = launch_id(&before).unwrap();
    let conversation = before.provider_resume.as_ref().unwrap().session_id.clone();
    let dir = fixture::check(root, &before);
    let project = dir.join("projects/project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join(format!("{conversation}.jsonl")),
        json!({"sessionId": conversation, "cwd": root, "type": "user"}).to_string(),
    )
    .unwrap();
    let saved = fs::read(dir.join("settings.json")).unwrap();
    let ready = |context: &CliContext, launch: &str| {
        let record = load_session_record(context, ID).unwrap();
        claude_hook(
            context,
            launch,
            json!({"hook_event_name":"SessionStart","source":"resume",
            "session_id":record.provider_resume.unwrap().session_id}),
        );
    };
    ready(&context, &launch);
    let watcher = on_relaunch(&context, &launch, ready);
    restart(&context, &restart_args(&tmux, false, 30)).unwrap();
    watcher.join().unwrap();
    let after = load_session_record(&context, ID).unwrap();
    assert_eq!(after.runtime.as_ref().unwrap().generation, 2);
    assert_eq!(fixture::check(root, &after), dir);
    assert_eq!(fs::read(root.join("previous")).unwrap(), saved);
    assert!(
        fs::read_to_string(root.join("argv"))
            .unwrap()
            .starts_with(&format!("--resume\n{conversation}\n"))
    );
}

#[test]
fn local_claude_refuses_relaunch_without_a_private_history_root() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let mut record = seed_exited_session(&context, root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    record.agent_args = fixture::args();
    record.extra.insert(
        "claude_account_binding".into(),
        json!({
            "schema_version":"agent-session.claude-account-binding.v1",
            "selected_account":"alpha", "selection_source":"default_at_launch",
            "revision":1, "state":"bound", "config_dir":root.join("alpha"),
            "applied_runtime_id":OLD, "updated_at":"2030-01-01T00:00:00Z"
        }),
    );
    crate::write_session_record(&context, &record).unwrap();
    let err = crate::resume_session_by_id(&context, ID, &tmux).unwrap_err();
    assert_eq!(err.code(), "local-claude-config-unavailable");
    assert!(!root.join("destination").exists());
    assert_eq!(
        load_session_record(&context, ID).unwrap().extra,
        record.extra
    );
}

#[test]
fn local_claude_restart_refuses_a_linked_settings_file_before_stopping() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let record = load_session_record(&context, ID).unwrap();
    let dir = fixture::check(root, &record);
    fs::rename(dir.join("settings.json"), dir.join("original")).unwrap();
    std::os::unix::fs::symlink(
        root.join(".claude/settings.json"),
        dir.join("settings.json"),
    )
    .unwrap();
    let error = restart(&context, &restart_args(&tmux, false, 30)).unwrap_err();
    assert_eq!(error.code(), "local-claude-config-unavailable");
    assert!(root.join("running").exists());
    assert_eq!(
        fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
        fixture::ORIGINAL
    );
}

#[test]
fn local_claude_restart_rejects_linked_provider_state() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let record = load_session_record(&context, ID).unwrap();
    let dir = fixture::check(root, &record);
    let path = dir.join(".claude.json");
    fs::write(root.join(".claude.json"), "{}").unwrap();
    let link = dir.join("link");
    std::os::unix::fs::symlink(root.join(".claude.json"), &link).unwrap();
    fs::rename(link, path).unwrap();
    let error = restart(&context, &restart_args(&tmux, false, 30)).unwrap_err();
    assert_eq!(error.code(), "local-claude-config-unavailable");
    assert!(root.join("running").exists());
}

#[test]
fn local_claude_start_links_the_global_instructions() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    let global = root.join(".claude");
    fs::write(global.join("CLAUDE.md"), "synthetic instructions\n").unwrap();
    fs::create_dir(global.join("rules")).unwrap();
    fs::write(global.join("rules/one.md"), "synthetic rule\n").unwrap();
    fixture::start(&context, root, &tmux, ID).unwrap();
    let dir = fixture::check(root, &load_session_record(&context, ID).unwrap());
    let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
    assert_eq!(
        read("CLAUDE.md").as_deref(),
        Some("synthetic instructions\n")
    );
    assert_eq!(read("rules/one.md").as_deref(), Some("synthetic rule\n"));
    fs::write(global.join("CLAUDE.md"), "later edit\n").unwrap();
    assert_eq!(read("CLAUDE.md").as_deref(), Some("later edit\n"));
}

fn restart_ready(context: &CliContext, tmux: &Path) {
    let ready = |context: &CliContext, launch: &str| {
        let record = load_session_record(context, ID).unwrap();
        claude_hook(
            context,
            launch,
            json!({"hook_event_name":"SessionStart","source":"resume",
            "session_id":record.provider_resume.unwrap().session_id}),
        );
    };
    let launch = launch_id(&load_session_record(context, ID).unwrap()).unwrap();
    ready(context, &launch);
    let watcher = on_relaunch(context, &launch, ready);
    let receipt = restart(context, &restart_args(tmux, false, 30)).unwrap();
    assert_eq!(receipt.outcome, "ready");
    watcher.join().unwrap();
}

#[test]
fn local_claude_restart_adds_instructions_an_older_session_lacks() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let dir = fixture::check(root, &load_session_record(&context, ID).unwrap());
    // Without a source there is nothing to link, not even a dangling link.
    for name in ["CLAUDE.md", "rules"] {
        assert!(fs::symlink_metadata(dir.join(name)).is_err(), "{name}");
    }
    let source = root.join(".claude/CLAUDE.md");
    fs::write(&source, "synthetic instructions\n").unwrap();
    restart_ready(&context, &tmux);
    assert_eq!(fs::read_link(dir.join("CLAUDE.md")).unwrap(), source);
    assert!(fs::symlink_metadata(dir.join("rules")).is_err());
}

#[test]
fn local_claude_restart_keeps_existing_private_instructions() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let dir = fixture::check(root, &load_session_record(&context, ID).unwrap());
    fs::write(dir.join("CLAUDE.md"), "private\n").unwrap();
    // A link already there stays, even one that points nowhere.
    let elsewhere = root.join("elsewhere");
    std::os::unix::fs::symlink(&elsewhere, dir.join("rules")).unwrap();
    fs::write(root.join(".claude/CLAUDE.md"), "synthetic instructions\n").unwrap();
    fs::create_dir(root.join(".claude/rules")).unwrap();
    restart_ready(&context, &tmux);
    assert_eq!(
        fs::read_to_string(dir.join("CLAUDE.md")).unwrap(),
        "private\n"
    );
    assert_eq!(fs::read_link(dir.join("rules")).unwrap(), elsewhere);
}

#[test]
fn restart_before_first_turn_preserves_the_creation_argv_and_identity() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let before = load_session_record(&context, ID).unwrap();
    let argv = fs::read_to_string(root.join("argv")).unwrap();
    assert!(argv.starts_with("--session-id\n"));
    restart_ready(&context, &tmux);
    let after = load_session_record(&context, ID).unwrap();
    assert_eq!(crate::session_status(&context, &tmux, &after), "running");
    assert_eq!(after.runtime.as_ref().unwrap().generation, 2);
    assert_eq!(json!(after.provider_resume), json!(before.provider_resume));
    fixture::check(root, &after);
    assert_eq!(fs::read_to_string(root.join("argv")).unwrap(), argv);
    let metrics = json!(crate::startup::resume_metrics::projection(&context, &after));
    assert_eq!(metrics["kind"], "initial");
    assert_eq!(metrics["outcome"], "not_applicable");
}

#[test]
fn restart_after_a_turn_surfaces_missing_or_unreadable_history() {
    let lock = GlobalStateLock::new();
    for broken_link in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let context = context(root);
        let tmux = fake_tmux(root);
        let _env = fixture::install(&lock, root, &tmux);
        fixture::start(&context, root, &tmux, ID).unwrap();
        let before = load_session_record(&context, ID).unwrap();
        let dir = fixture::check(root, &before);
        let conversation = &before.provider_resume.as_ref().unwrap().session_id;
        let project = dir.join("projects/project");
        fs::create_dir_all(&project).unwrap();
        if broken_link {
            std::os::unix::fs::symlink(
                root.join("missing"),
                project.join(format!("{conversation}.jsonl")),
            )
            .unwrap();
        }
        for kind in ["turn_started", "turn_completed"] {
            crate::activity::ingest_event(&context, ID, serde_json::from_value(json!({
                "schema_version": crate::activity::TURN_EVENT_VERSION, "event_id": kind,
                "runtime_id": before.launch_id(), "provider": "claude", "provider_session_id": conversation,
                "provider_turn_id": "prior-turn", "kind": kind,
                "confidence": "authoritative", "source_kind": "provider_hook"
            })).unwrap()).unwrap();
        }
        // A provider that cannot read its history refuses the resume.
        executable(
            &root.join("claude"),
            r#"#!/bin/sh
if [ "$1" = --version ]; then echo '9.9.9 (Fixture)'; exit 0; fi
printf '%s\n' "$@" > "$HOME/argv"
[ "$1" != --resume ]
"#,
        );
        let error = restart(&context, &restart_args(&tmux, false, 1)).unwrap_err();
        assert_eq!(error.code(), "restart-relaunch-failed");
        assert!(
            fs::read_to_string(root.join("argv"))
                .unwrap()
                .starts_with(&format!("--resume\n{conversation}\n"))
        );
    }
}

#[test]
fn explicit_resume_after_exit_keeps_the_unused_creation_id() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let mut record = seed_exited_session(&context, root);
    let initial = crate::session_record::initial_provider_resume_plan(AgentKind::Claude).unwrap();
    record.provider_resume = initial.provider_resume;
    record.runtime.as_mut().unwrap().extra.insert(
        crate::AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY.into(),
        json!(root),
    );
    crate::write_session_record(&context, &record).unwrap();
    crate::activity::activate_runtime(&context, &record).unwrap();
    let tmux = fake_tmux(root);
    on_relaunch(&context, OLD, |context, launch| {
        let record = load_session_record(context, ID).unwrap();
        claude_hook(
            context,
            launch,
            json!({"hook_event_name":"SessionStart","source":"startup",
                "session_id":record.provider_resume.unwrap().session_id}),
        );
    });
    let resumed = crate::resume_session_by_id(&context, ID, &tmux).unwrap();
    assert_eq!(resumed.status, "running");
    let log = fs::read_to_string(root.join("tmux.log")).unwrap();
    assert!(log.contains(&initial.launch_args.join(" ")));
}

#[test]
fn uncertain_history_and_native_identities_keep_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let mut record = seed_exited_session(&context, root);
    record.provider_resume = crate::session_record::initial_provider_resume_plan(AgentKind::Claude)
        .unwrap()
        .provider_resume;
    crate::activity::activate_runtime(&context, &record).unwrap();
    let resume = |record: &SessionRecord| {
        let plan = launch_plan(&context, record).unwrap();
        let identity = record.provider_resume.as_ref().unwrap();
        assert_eq!(plan.args, identity.resume_args);
        assert_eq!(plan.conversation.as_ref(), Some(&identity.session_id));
    };
    resume(&record);
    let config = root.join("config");
    record.runtime.as_mut().unwrap().extra.insert(
        crate::AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY.into(),
        json!(config),
    );
    resume(&record);
    fs::create_dir(&config).unwrap();
    let projects = config.join("projects");
    let shared = root.join("shared");
    std::os::unix::fs::symlink(&shared, &projects).unwrap();
    resume(&record);
    fs::create_dir(&shared).unwrap();
    let mut native = record.clone();
    native.provider_resume.as_mut().unwrap().capture_method = "provider-native-conversation".into();
    resume(&native);
    // A resolved shared root is usable, but a partial scan cannot prove absence.
    assert_eq!(
        launch_plan(&context, &record).unwrap().args[0],
        "--session-id"
    );
    for index in 0..=10_000 {
        fs::File::create(shared.join(index.to_string())).unwrap();
    }
    resume(&record);
}

#[test]
fn relaunch_settings_restart_passes_the_observed_effort_to_the_provider() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let tmux = fake_tmux(root);
    let _env = fixture::install(&lock, root, &tmux);
    fixture::start(&context, root, &tmux, ID).unwrap();
    let record = load_session_record(&context, ID).unwrap();
    let launch = launch_id(&record).unwrap();
    let conversation = record.provider_resume.unwrap().session_id;
    claude_hook(
        &context,
        &launch,
        json!({"hook_event_name":"ModelSettings","session_id":conversation,"reasoning_effort":"medium"}),
    );
    restart_ready(&context, &tmux);
    let argv = fs::read_to_string(root.join("argv")).unwrap();
    let mut expected = fixture::args();
    expected[3] = "medium".into();
    // A managed launch defaults its final --settings source to refusing peer
    // messages, so the replayed source carries that key as well.
    let raw = expected.last_mut().unwrap();
    let mut settings: serde_json::Value = serde_json::from_str(raw).unwrap();
    settings["crossSessionInbound"] = json!("refuse");
    *raw = settings.to_string();
    assert_eq!(argv.lines().skip(2).collect::<Vec<_>>(), expected);
}

#[test]
fn relaunch_settings_resume_preserves_an_alias_until_a_model_switch() {
    for (mut hook, expected) in [
        (
            json!({"hook_event_name":"SessionStart","model":"claude-opus-4-6"}),
            "opus",
        ),
        (
            json!({"hook_event_name":"ModelSettings","model":"claude-sonnet-4-6"}),
            "claude-sonnet-4-6",
        ),
        (
            json!({"hook_event_name":"PostModelSwitch","to_model":"sonnet"}),
            "sonnet",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let mut record = seed_exited_session(&context, tmp.path());
        record.agent_args = ["--model", "opus", "--effort", "high"]
            .map(String::from)
            .to_vec();
        crate::write_session_record(&context, &record).unwrap();
        claude_hook(
            &context,
            OLD,
            json!({
                "hook_event_name":"ModelSettings", "session_id":CONVERSATION, "effort":"low"
            }),
        );
        if hook["hook_event_name"] == "ModelSettings" {
            claude_hook(
                &context,
                OLD,
                json!({
                    "hook_event_name":"SessionStart", "session_id":CONVERSATION, "model":"claude-opus-4-6"
                }),
            );
        }
        hook["session_id"] = json!(CONVERSATION);
        hook["effort"] = json!({"level":"medium"});
        claude_hook(&context, OLD, hook);
        // An explicit resume waits for provider readiness, so the fixture
        // reports a SessionStart for the new launch. It carries no model or
        // effort: those are the values under test.
        on_relaunch(&context, OLD, |context, launch| {
            let record = load_session_record(context, ID).unwrap();
            claude_hook(
                context,
                launch,
                json!({"hook_event_name":"SessionStart","source":"startup",
                    "session_id":record.provider_resume.unwrap().session_id}),
            );
        });
        crate::resume_session_by_id(&context, ID, &tmux).unwrap();
        let after = load_session_record(&context, ID).unwrap();
        assert!(log(tmp.path()).contains(&format!("--model {expected} --effort medium")));
        assert_eq!(
            crate::session_model::ModelSettings::for_record(&after)
                .reasoning_effort
                .as_deref(),
            Some("medium")
        );
    }
}
