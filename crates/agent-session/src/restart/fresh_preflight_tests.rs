use super::*;
use pretty_assertions::assert_eq;
use std::os::unix::process::CommandExt;

#[tokio::test]
async fn fresh_startup_refuses_detached_helper_before_authorizing_switch() {
    let lock = GlobalStateLock::new();
    let _broker = EnvGuard::set(
        &lock,
        "AGENT_SESSION_CODEX_ACCOUNT_BROKER",
        r#"["/configured/broker"]"#,
    );
    let tmp = tempfile::tempdir().unwrap();
    let (context, mut record, tmux, _socket_dir) = fixture(tmp.path());
    record.provider_resume = None;
    fs::remove_file(crate::codex_app_server::thread_attached_path(&record).unwrap()).unwrap();
    let pane = crate::read_linux_process_identity(std::process::id() as i32)
        .unwrap()
        .unwrap();
    let identity = serde_json::from_value(json!({
        "launch_id":record.runtime.as_ref().unwrap().launch_id,
        "session_id":"$1","pane_id":"%1","pane_pid":pane.pid,
        "pane_start_time":pane.start_time,"process_session_id":pane.session_id
    }))
    .unwrap();
    crate::persist_tmux_runtime_identity(&mut record, &identity).unwrap();
    let (dir, _) = crate::restart::tests::preflight_tests::scope(&context, &mut record);
    let script = fs::read_to_string(&tmux).unwrap().replace(
        "case \"$1\" in",
        &format!(
            "case \"$1\" in\ndisplay-message) echo '$1 %1 {}' ;;",
            pane.pid
        ),
    );
    fs::write(&tmux, script).unwrap();
    let mut cmd = ProcessCommand::new("/bin/sleep");
    cmd.arg("60");
    // SAFETY: setsid is async-signal-safe and runs only in this child.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut helper = cmd.spawn().unwrap();
    let pid = helper.id();
    fs::write(dir.join("cgroup.procs"), format!("{}\n{pid}\n", pane.pid)).unwrap();
    let result = request_exit(context.clone(), record.clone(), tmux, "idle").await;
    helper.kill().unwrap();
    helper.wait().unwrap();
    assert!(result.is_err_and(|error| error.code() == "restart-detached-processes"));
    assert!(!tmp.path().join("input").exists());
    let current = load_session_record(&context, &record.id).unwrap();
    assert_eq!(
        current.extra["codex_account_next"],
        record.extra["codex_account_next"]
    );
}
