use super::*;
use crate::coordination::deleted_codex::verify;
use crate::start_resume::deleted_codex::Moment;
use crate::tests::{TestProcessGroup, create_test_record_id, test_context};
use pretty_assertions::{assert_eq, assert_ne};

const THREAD: &str = "00000000-0000-4000-8000-000000000007";
const DIRECTORY: &str = "deleted-codex-resume";

thread_local! {
    static AFTER_RENAME: std::cell::Cell<Option<fn(&CliContext)>> = const { std::cell::Cell::new(None) };
}

pub(in crate::delete_recovery) fn after_rename(context: &CliContext) {
    if let Some(hook) = AFTER_RENAME.take() {
        hook(context);
    }
}

fn source(context: &CliContext, id: &str) -> cli::DeleteArgs {
    let id = create_test_record_id(context, AgentKind::Codex, None, Some(id));
    let mut record = load_session_record(context, &id).unwrap();
    let runtime = record.runtime.as_mut().unwrap();
    let launch = runtime.launch_id.clone();
    let root = context.state_dir.join("provider");
    runtime.extra.insert(
        AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY.into(),
        json!(root),
    );
    record.cwd = context.state_dir.to_str().unwrap().into();
    record.provider_resume = Some(codex_provider_resume(&record, THREAD));
    codex_account::seed_bound_binding_for_test(&mut record, "original", &launch);
    let pid = TestProcessGroup::spawn().pid();
    let identity =
        serde_json::from_value(json!({"launch_id":launch,"session_id":"$7","pane_id":"%7",
        "pane_pid":pid,"process_group_id":pid}))
        .unwrap();
    persist_tmux_runtime_identity(&mut record, &identity).unwrap();
    write_session_record(context, &record).unwrap();
    coordination::provision(context, &record).unwrap();
    fs::create_dir_all(root.join("sessions")).unwrap();
    fs::write(
        root.join("sessions/history.jsonl"),
        json!({"type":"session_meta","payload":{
        "id":THREAD,"source":"cli","cwd":record.cwd,"timestamp":"2026-01-01T00:00:00Z"}})
        .to_string(),
    )
    .unwrap();
    let tmux = context.state_dir.join("tmux");
    fs::write(
        &tmux,
        "#!/bin/sh\necho \"can't find session: fixture\" >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
    cli::DeleteArgs {
        id,
        request: Default::default(),
        if_stopped: true,
        if_idle: false,
        expected_incarnation: Some(launch),
        if_unread_empty: false,
        leave_processes: false,
        recover_split_cgroup: false,
        orphan_children: false,
        tmux_bin: Some(tmux),
        format: OutputFormat::Json,
    }
}

#[test]
fn interruption_after_rename_does_not_activate_the_stage() {
    let temp = tempfile::tempdir().unwrap();
    let context = test_context(temp.path());
    let args = source(&context, "source");
    AFTER_RENAME.set(Some(|_| panic!("simulated interruption")));
    let interrupted = std::panic::catch_unwind(|| delete_if_stopped(&context, &args));
    assert!(interrupted.is_err());
    assert!(!session_dir(&context, &args.id).exists());
    assert_eq!(
        fs::read_dir(context.state_dir.join(DIRECTORY))
            .unwrap()
            .count(),
        1
    );
    assert!(delete_if_stopped(&context, &args).is_err());
    assert!(verify(&context, THREAD, &Moment::current()).is_err());
}

#[test]
fn publication_read_failure_reports_committed_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let context = test_context(temp.path());
    let args = source(&context, "source");
    AFTER_RENAME.set(Some(|context| {
        let entry = fs::read_dir(context.state_dir.join(DIRECTORY))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        fs::write(entry.path(), b"credential-canary-delete").unwrap();
    }));
    let result = delete_if_stopped(&context, &args).unwrap();
    assert!(result.deleted);
    assert!(!session_dir(&context, &args.id).exists());
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["recovery"]["reason"], "publication-failed");
    assert!(!json.to_string().contains("credential-canary-delete"));
    assert!(render_delete_text(&result).contains("recovery unavailable"));
    assert!(verify(&context, THREAD, &Moment::current()).is_err());
}

#[test]
fn same_conversation_deletions_hold_exclusion_through_commit() {
    let temp = tempfile::tempdir().unwrap();
    let context = test_context(temp.path());
    let first = source(&context, "first");
    let second = source(&context, "second");
    let delete = |args: &cli::DeleteArgs| {
        AFTER_RENAME.set(Some(|context| {
            let name = start_resume::conversation_lock_name(AgentKind::Codex, THREAD);
            let file = fs::File::open(context.state_dir.join("coordination").join(name)).unwrap();
            assert!(matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
        }));
        delete_if_stopped(&context, args).unwrap();
        assert!(AFTER_RENAME.take().is_none());
        let receipt = verify(&context, THREAD, &Moment::current()).unwrap();
        assert_eq!(receipt.source_id, args.id);
        receipt.receipt_id
    };
    let old = delete(&first);
    let current = delete(&second);
    assert_ne!(old, current);
    assert!(delete_if_stopped(&context, &first).is_err());
    assert_eq!(
        verify(&context, THREAD, &Moment::current())
            .unwrap()
            .receipt_id,
        current
    );
}

#[test]
fn changed_conversation_or_binding_cannot_use_the_original_lock() {
    let temp = tempfile::tempdir().unwrap();
    let context = test_context(temp.path());
    let args = source(&context, "source");
    let record = load_session_record(&context, &args.id).unwrap();
    let guard = crate::delete_recovery::issuance::lock(&context, &record).unwrap();
    let mut changed = record.clone();
    changed.provider_resume = Some(codex_provider_resume(
        &record,
        &uuid::Uuid::new_v4().to_string(),
    ));
    assert_eq!(
        guard.recheck(&changed).unwrap_err().code(),
        "session-runtime-changed"
    );
    changed = record.clone();
    changed.extra.get_mut("codex_account_binding").unwrap()["revision"] = json!(2);
    assert_eq!(
        guard.recheck(&changed).unwrap_err().code(),
        "session-runtime-changed"
    );
}

#[test]
fn claim_requires_the_exact_guarded_receipt_and_cannot_be_replayed() {
    use crate::coordination::deleted_codex::claim;
    let temp = tempfile::tempdir().unwrap();
    let context = test_context(temp.path());
    let first = source(&context, "first");
    let second = source(&context, "second");
    delete_if_stopped(&context, &first).unwrap();
    let stale = verify(&context, THREAD, &Moment::current()).unwrap();
    delete_if_stopped(&context, &second).unwrap();
    let _conversation =
        start_resume::conversation_lock(&context, AgentKind::Codex, THREAD).unwrap();
    assert_eq!(
        claim(&context, &stale).unwrap_err().code(),
        "resume-source-unknown"
    );
    let current = verify(&context, THREAD, &Moment::current()).unwrap();
    claim(&context, &current).unwrap();
    assert_eq!(
        claim(&context, &current).unwrap_err().code(),
        "resume-source-unknown"
    );
    assert!(verify(&context, THREAD, &Moment::current()).is_err());
}
