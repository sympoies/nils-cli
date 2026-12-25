//! A Codex prompt hook that names another thread than the bound one.
use super::*;
use pretty_assertions::assert_eq;

fn fixture(pane_pid: libc::pid_t) -> (tempfile::TempDir, CliContext, SessionRecord) {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session(&tmp);
    let mut record = created.record.clone();
    let launch_id = record.runtime.as_ref().unwrap().launch_id.clone();
    record.extra.insert(
        crate::DELETE_TMUX_IDENTITY_KEY.into(),
        json!({"launch_id": launch_id, "session_id": "$1", "pane_id": "%1", "pane_pid": pane_pid}),
    );
    crate::write_session_record(&context, &record).unwrap();
    activate_runtime(&context, &record).unwrap();
    (tmp, context, record)
}

/// Report a prompt of `thread`, and return the refusal code, if any.
fn prompt(
    context: &CliContext,
    record: &SessionRecord,
    thread: &str,
    turn: &str,
) -> Option<String> {
    let mut started = event(TurnEventKind::TurnStarted, turn);
    started.runtime_id = record.runtime.as_ref().unwrap().launch_id.clone();
    started.provider_session_id = Some(thread.into());
    started.provider_turn_id = Some(turn.into());
    ingest_event(context, &record.id, started)
        .err()
        .map(|error| error.code().to_string())
}

fn switch_view(context: &CliContext, record: &SessionRecord) -> Value {
    let view = crate::session_view(
        context,
        record,
        Some("running".into()),
        Some(Path::new("/nonexistent/tmux")),
    );
    serde_json::to_value(view).unwrap()["conversation_switch"].clone()
}

#[test]
fn a_prompt_in_another_thread_is_shown_until_the_bound_thread_is_used_again() {
    // SAFETY: getsid only reads this process's own session id.
    let (_tmp, context, record) = fixture(unsafe { libc::getsid(0) });
    let refused = prompt(&context, &record, "thread-2", "turn-1");
    assert_eq!(refused.as_deref(), Some("provider-session-id-mismatch"));
    assert_eq!(
        switch_view(&context, &record)["reason"],
        "conversation-identity-hidden"
    );

    assert_eq!(prompt(&context, &record, "session-1", "turn-2"), None);
    assert_eq!(switch_view(&context, &record), Value::Null);
}

#[test]
fn a_prompt_of_a_nested_codex_process_is_not_a_switch() {
    let (_tmp, context, record) = fixture(libc::pid_t::MAX);
    let refused = prompt(&context, &record, "thread-2", "turn-1");
    assert_eq!(refused.as_deref(), Some("provider-session-id-mismatch"));
    assert_eq!(switch_view(&context, &record), Value::Null);
}

#[test]
fn a_hook_in_its_own_terminal_session_belongs_to_the_session_that_started_it() {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new("sleep");
    command.arg("60");
    // SAFETY: setsid is async-signal-safe and the closure does nothing else.
    unsafe {
        command.pre_exec(|| {
            (libc::setsid() >= 0)
                .then_some(())
                .ok_or_else(std::io::Error::last_os_error)
        });
    }
    let mut hook = command.spawn().unwrap();
    let hook_session = libc::pid_t::try_from(hook.id()).unwrap();
    // SAFETY: getsid only reads this process's own session id.
    let pane = unsafe { libc::getsid(0) };
    let launched_from = crate::conversation::unfollowed::launched_from;
    let from_pane = launched_from(hook_session, pane);
    let from_elsewhere = launched_from(hook_session, libc::pid_t::MAX);
    hook.kill().unwrap();
    hook.wait().unwrap();
    assert!(from_pane);
    assert!(!from_elsewhere);
}
