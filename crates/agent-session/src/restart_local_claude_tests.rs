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
    restart(context, &restart_args(tmux, false, 30)).unwrap();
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
