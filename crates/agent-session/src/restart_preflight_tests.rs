use super::*;
use crate::{TmuxRuntimeIdentity, tmux_probe_fixture};
use pretty_assertions::assert_eq;
use std::os::unix::{fs::MetadataExt, process::CommandExt};

struct Helper(std::process::Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn helper(root: &Path) -> Helper {
    let bin = root.join("sleep");
    if !bin.exists() {
        fs::copy("/bin/sh", &bin).unwrap();
    }
    Helper(
        ProcessCommand::new(bin)
            .arg0("argument-sentinel")
            .args(["-c", "read line"])
            .stdin(Stdio::piped())
            .env("MARKER", "environment-sentinel")
            .process_group(0)
            .spawn()
            .unwrap(),
    )
}

pub(in crate::restart) fn scope(
    context: &CliContext,
    record: &mut SessionRecord,
) -> (PathBuf, TmuxRuntimeIdentity) {
    let mut identity = crate::persisted_tmux_runtime_identity(record)
        .unwrap()
        .unwrap();
    let name = "tmux-spawn-00000000-0000-4000-8000-000000000001.scope";
    let dir = context.state_dir.join("cgroup").join(name);
    fs::create_dir_all(&dir).unwrap();
    let meta = fs::metadata(&dir).unwrap();
    identity.control_group = Some(crate::TmuxControlGroupIdentity {
        path: format!("/{name}"),
        device: meta.dev(),
        inode: meta.ino(),
        boot_id: Some(crate::linux_boot_id().unwrap()),
    });
    fs::write(dir.join("cgroup.events"), "populated 1\n").unwrap();
    fs::write(dir.join("cgroup.procs"), identity.pane_pid.to_string()).unwrap();
    crate::persist_tmux_runtime_identity(record, &identity).unwrap();
    crate::write_session_record(context, record).unwrap();
    (dir, identity)
}

fn running(root: &Path) -> (CliContext, fixture::FakeTmux, SessionRecord) {
    let context = context(root);
    seed_exited_session(&context, root);
    let tmux = fake_tmux(root);
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let record = load_session_record(&context, ID).unwrap();
    (context, tmux, record)
}

fn unchanged(context: &CliContext, tmux: &Path, original: &SessionRecord) {
    let current = load_session_record(context, ID).unwrap();
    assert_eq!(
        serde_json::to_value(&current).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    assert_eq!(crate::session_status(context, tmux, &current), "running");
    assert!(!fence_path(&context.state_dir, ID).exists());
    let calls = log(tmux.parent().unwrap());
    for forbidden in ["paste-buffer", "send-keys", "if-shell", "kill-session"] {
        assert!(!calls.contains(forbidden));
    }
}

#[test]
fn detached_refusal_precedes_exit_and_force_and_names_only_executables() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, tmux, mut record) = running(tmp.path());
    let (dir, identity) = scope(&context, &mut record);
    let first = helper(tmp.path());
    let second = helper(tmp.path());
    let a = first.0.id();
    let b = second.0.id();
    fs::create_dir(dir.join("nested")).unwrap();
    fs::write(dir.join("nested/cgroup.procs"), format!("{b}\n")).unwrap();
    fs::write(
        dir.join("cgroup.procs"),
        format!("{a}\n{}\n", identity.pane_pid),
    )
    .unwrap();
    for force in [false, true] {
        let error = restart(&context, &restart_args(&tmux, force, 1)).unwrap_err();
        assert!(error.code() == "restart-detached-processes");
        let data = details(&error);
        let mut pids = [a, b];
        pids.sort();
        assert_eq!(
            data["blockers"],
            json!(pids.map(|pid| json!({"pid":pid,"command":"sleep"})))
        );
        for pid in pids {
            assert!(
                error
                    .message()
                    .contains(&format!("pid {pid}, command sleep"))
            );
        }
        assert!(error.message().contains("ssh -O stop"));
        assert!(data.get("receipt").is_none());
        assert!(!format!("{error:?}").contains("sentinel"));
        unchanged(&context, &tmux, &record);
    }
}

#[test]
fn incomplete_or_stale_inventory_refuses_even_with_force() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, tmux, mut record) = running(tmp.path());
    let (dir, mut identity) = scope(&context, &mut record);
    for case in ["unreadable", "invisible", "stale"] {
        match case {
            "unreadable" => fs::remove_file(dir.join("cgroup.procs")).unwrap(),
            "invisible" => fs::write(dir.join("cgroup.procs"), "").unwrap(),
            _ => {
                fs::write(dir.join("cgroup.procs"), identity.pane_pid.to_string()).unwrap();
                identity.pane_start_time = Some(identity.pane_start_time.unwrap() + 1);
                crate::persist_tmux_runtime_identity(&mut record, &identity).unwrap();
                crate::write_session_record(&context, &record).unwrap();
            }
        }
        let error = restart(&context, &restart_args(&tmux, true, 1)).unwrap_err();
        assert!(error.code() == "restart-boundary-unverified");
        assert!(details(&error).get("blockers").is_none());
        unchanged(&context, &tmux, &record);
    }
}

#[test]
fn interrupted_transaction_cannot_be_replayed_by_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, tmux, mut record) = running(tmp.path());
    scope(&context, &mut record);
    crate::set_tmux_termination_state(
        &mut record,
        crate::TmuxTerminationState::KillConfirmed {
            thaw_on_recovery: false,
        },
    )
    .unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let error = restart(&context, &restart_args(&tmux, true, 1)).unwrap_err();
    assert!(error.code() == "restart-boundary-unverified");
    unchanged(&context, &tmux, &record);
}

#[test]
fn force_stops_only_tmux_when_a_helper_appears_after_admission() {
    let tmp = tempfile::tempdir().unwrap();
    let (context, tmux, mut record) = running(tmp.path());
    let (dir, mut identity) = scope(&context, &mut record);
    fs::write(tmp.path().join("hold-exit"), "").unwrap();
    let mut late = helper(tmp.path());
    let pid = late.0.id() as i32;
    let target = tmux.to_path_buf();
    let probe = std::sync::Arc::new(std::sync::Mutex::new(None));
    let installed = probe.clone();
    let event = test_control::on(
        &context,
        test_control::Phase::ExitRequested,
        "",
        move |_, _| {
            fs::write(
                dir.join("cgroup.procs"),
                format!("{}\n{pid}\n", identity.pane_pid),
            )
            .unwrap();
            identity
                .control_group_members
                .push(crate::TmuxProcessIdentity {
                    pid,
                    start_time: crate::read_linux_process_identity(pid)
                        .unwrap()
                        .unwrap()
                        .start_time,
                });
            *installed.lock().unwrap() = Some(tmux_probe_fixture::install(
                &target,
                tmux_probe_fixture::Probe::Running(Box::new(identity)),
            ));
        },
    );
    let error = restart(&context, &restart_args(&tmux, true, 1)).unwrap_err();
    event.join().unwrap();
    assert!(log(tmp.path()).contains("if-shell"));
    assert!(late.0.try_wait().unwrap().is_none());
    assert_eq!(error.code(), "restart-stop-failed");
    let data = details(&error);
    assert_eq!(data["termination"]["reason"], "process-still-running");
    assert_eq!(data["recovery"], format!("agent-session resume {ID}"));
    assert!(error.message().contains("session is stopped"));
    assert!(!format!("{error:?}").contains("sentinel"));
    let journal = fs::read_to_string(
        context
            .state_dir
            .join("lifecycle")
            .join(ID)
            .join("current.jsonl"),
    )
    .unwrap();
    assert!(journal.contains("session-termination-failed"));
    assert!(!journal.contains("sentinel"));
    assert!(!tmp.path().join("running").exists());
    let current = load_session_record(&context, ID).unwrap();
    assert!(
        crate::persisted_tmux_termination_state(&current)
            .unwrap()
            .is_none()
    );
    assert_eq!(launch_id(&current), launch_id(&record));
}

#[test]
fn attached_provider_and_broker_process_groups_are_admitted() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let mut record = seed_exited_session(&context, tmp.path());
    record.provider_resume = None;
    let pane = crate::read_linux_process_identity(std::process::id() as i32)
        .unwrap()
        .unwrap();
    let mut identity = crate::persisted_tmux_runtime_identity(&record)
        .unwrap()
        .unwrap();
    identity.pane_pid = pane.pid;
    identity.pane_start_time = Some(pane.start_time);
    identity.process_session_id = Some(pane.session_id);
    identity.process_group_id = Some(pane.process_group_id);
    crate::persist_tmux_runtime_identity(&mut record, &identity).unwrap();
    let (dir, identity) = scope(&context, &mut record);
    let tmux = executable(
        &tmp.path().join("tmux"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = display-message ]; then echo '{} {} {}'; fi\n",
            identity.session_id, identity.pane_id, pane.pid
        ),
    );
    for (provider, processes) in [
        ("claude", &["agent-session", "claude", "tee", "tail"][..]),
        ("codex", &["agent-session", "codex"][..]),
        ("codex", &["agent-session", "codex", "app-server"][..]),
        ("agy", &["agent-session", "agy", "language-server"][..]),
    ] {
        record.agent = provider.into();
        let workers: Vec<_> = processes
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let bin = tmp.path().join(format!("worker-{i}"));
                fs::create_dir_all(&bin).unwrap();
                let path = bin.join(name);
                if !path.exists() {
                    fs::copy("/bin/sh", &path).unwrap();
                }
                Helper(
                    ProcessCommand::new(path)
                        .args(["-c", "read line"])
                        .stdin(Stdio::piped())
                        .process_group(0)
                        .spawn()
                        .unwrap(),
                )
            })
            .collect();
        let mut pids = format!("{}\n", pane.pid);
        for child in &workers {
            pids.push_str(&format!("{}\n", child.0.id()));
        }
        fs::write(dir.join("cgroup.procs"), &pids).unwrap();
        ensure_relaunchable(&context, &record, &tmux).unwrap();
        fs::write(dir.join("cgroup.procs"), "").unwrap();
        assert!(ensure_relaunchable(&context, &record, &tmux).is_err());
    }
}
