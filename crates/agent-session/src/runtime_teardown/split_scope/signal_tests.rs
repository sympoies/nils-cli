use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use std::{
    cell::{Cell, RefCell},
    io::{Read, Write},
    os::fd::AsFd,
    process::{Child, Command, Stdio},
};

type JournalBarrier = Box<dyn FnOnce() -> Result<(), SessionTerminationFailure>>;

thread_local! {
    static BARRIER: Cell<Option<JournalBarrier>> = const { Cell::new(None) };
    static SIGNALS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn after_journal() -> Result<(), SessionTerminationFailure> {
    BARRIER.take().map_or(Ok(()), |action| action())
}

pub(crate) fn observe(signal: i32) {
    if signal != 0 {
        SIGNALS.with_borrow_mut(|sent| sent.push(signal));
    }
}

fn expect_byte(pipe: &mut std::process::ChildStdout, byte: u8) {
    let mut poll = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll references one initialized entry and the pipe stays open.
    assert_eq!(unsafe { libc::poll(&mut poll, 1, 3000) }, 1);
    let mut ack = [0];
    pipe.read_exact(&mut ack).unwrap();
    assert_eq!(ack, [byte]);
}

struct Pane(Child);

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    context: CliContext,
    record: SessionRecord,
    pane: Pane,
    identity: TmuxRuntimeIdentity,
    helper: TmuxProcessIdentity,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(
            &context,
            AgentKind::Codex,
            None,
            Some("split-signals"),
        );
        let record = load_session_record(&context, &id).unwrap();
        // The helper inherits the test pipes. EOF releases it even after setsid.
        let mut command = Command::new("python3");
        command
            .args([
                "-c",
                r#"
import os, sys
os.setsid()
if os.fork() == 0:
    if sys.stdin.buffer.read(1):
        os.setsid()
        print("L", end="", flush=True)
        sys.stdin.read()
else:
    os.execvp("systemd-run", ["systemd-run", "--user", "--scope", "--quiet", "--collect",
              "--unit=" + sys.argv[1], "python3", "-c",
              "import signal; print('R', end='', flush=True); signal.pause()"])
"#,
            ])
            .arg(format!("tmux-spawn-{}", uuid::Uuid::new_v4()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .current_dir(tmp.path())
            .env_remove("AGENT_SESSION_ID")
            .env_remove("AGENT_SESSION_RUNTIME_ID");
        let mut pane = Pane(command.spawn().unwrap());
        expect_byte(pane.0.stdout.as_mut().unwrap(), b'R');
        let pid = pane.0.id() as i32;
        let members = process_session_members(Some(pid), pid).unwrap();
        assert_eq!(members.len(), 2);
        let helper = members.iter().find(|m| m.pid != pid).unwrap().clone();
        let group = linux_process_control_group(pid).unwrap().unwrap();
        assert_ne!(
            linux_process_control_group_path(helper.pid)
                .unwrap()
                .unwrap(),
            Path::new(&group.path)
        );
        let identity = TmuxRuntimeIdentity {
            macos_boot_id: None,
            launch_id: record.runtime.as_ref().map(|r| r.launch_id.clone()),
            session_id: "$1".into(),
            pane_id: "%1".into(),
            pane_pid: pid,
            pane_start_time: Some(
                read_linux_process_identity(pid)
                    .unwrap()
                    .unwrap()
                    .start_time,
            ),
            process_group_id: Some(pid),
            process_session_id: Some(pid),
            process_session_members: members,
            control_group_members: vec![],
            control_group: Some(group),
            cgroup_mount: None,
            pid_namespace: None,
        };
        SIGNALS.take();
        Self {
            _tmp: tmp,
            context,
            record,
            pane,
            identity,
            helper,
        }
    }

    fn leave_session(&mut self) -> JournalBarrier {
        let mut output = self.pane.0.stdout.take().unwrap();
        let pid = self.helper.pid;
        // Keep the writer open in the fixture until the survival check.
        let mut writer = fs::File::from(
            self.pane
                .0
                .stdin
                .as_ref()
                .unwrap()
                .as_fd()
                .try_clone_to_owned()
                .unwrap(),
        );
        Box::new(move || {
            writer.write_all(b"L").unwrap();
            expect_byte(&mut output, b'L');
            assert_eq!(unsafe { libc::getsid(pid) }, pid);
            Ok(())
        })
    }

    fn terminate(&mut self) -> Result<(), SessionTerminationFailure> {
        let timeout = DELETE_TERMINATION_VERIFY_TIMEOUT;
        terminate_tmux_process_boundary(
            &self.context,
            &mut self.record,
            Path::new("/usr/bin/true"),
            Some(self.identity.clone()),
            TmuxTerminationOptions::split_scope((timeout, timeout), true),
        )
    }

    fn assert_untouched(&self) {
        assert_eq!(SIGNALS.take(), Vec::<i32>::new());
        for member in self
            .identity
            .process_session_members
            .iter()
            .chain([&self.helper])
        {
            let current = read_linux_process_identity(member.pid).unwrap().unwrap();
            assert_eq!(current.start_time, member.start_time);
            assert!(!current.zombie);
            assert!(!linux_process_is_stopped(member.pid).unwrap());
        }
        assert!(load_session_record(&self.context, &self.record.id).is_ok());
    }
}

#[test]
fn failed_stop_retry_spares_helper_that_left_session() {
    let mut f = Fixture::new();
    let context = crate::tests::test_context(&f.context.state_dir);
    let id = f.record.id.clone();
    let split = std::rc::Rc::new(Cell::new(false));
    let observed = split.clone();
    BARRIER.set(Some(Box::new(move || {
        let journal = load_session_record(&context, &id).unwrap();
        observed.set(persisted_recovery_mode(&journal).unwrap());
        Err(SessionTerminationFailure::VerificationFailed)
    })));
    assert_eq!(
        f.terminate(),
        Err(SessionTerminationFailure::VerificationFailed)
    );
    assert!(BARRIER.take().is_none());
    f.record = load_session_record(&f.context, &f.record.id).unwrap();
    assert!(persisted_termination_state(&f.record).unwrap().is_none());
    let retained = persisted_tmux_runtime_identity(&f.record).unwrap().unwrap();
    f.leave_session()().unwrap();
    f.identity
        .process_session_members
        .retain(|m| m != &f.helper);
    let failed_signals = SIGNALS.take();
    let retry = f.terminate();
    f.assert_untouched();
    assert!(retry.is_err());
    assert!(failed_signals.is_empty());
    assert!(split.get());
    assert!(!retained.control_group_members.contains(&f.helper));
}

#[test]
fn kill_confirmed_replay_spares_helper_in_both_lists_after_setsid() {
    check_replay(false);
}

#[test]
fn split_replay_checks_helper_before_killing_pane() {
    check_replay(true);
}

fn check_replay(split: bool) {
    let mut f = Fixture::new();
    f.identity.control_group_members = f.identity.process_session_members.clone();
    if split {
        f.identity.control_group_members.retain(|m| m != &f.helper);
    }
    persist_tmux_runtime_identity(&mut f.record, &f.identity).unwrap();
    set_termination_state(
        &mut f.record,
        TmuxTerminationState::KillConfirmed {
            thaw_on_recovery: false,
        },
        Some(split),
    )
    .unwrap();
    write_session_record(&f.context, &f.record).unwrap();
    f.leave_session()().unwrap();
    let replay = recover_interrupted_tmux_termination_locked(&f.context, &mut f.record);
    f.assert_untouched();
    assert!(replay.is_err());
    assert!(persisted_termination_state(&f.record).unwrap().is_some());
}

#[test]
fn leaving_session_at_pause_journal_sends_neither_stop_nor_cont() {
    let mut f = Fixture::new();
    BARRIER.set(Some(f.leave_session()));
    let result = f.terminate();
    assert!(BARRIER.take().is_none());
    f.assert_untouched();
    assert_eq!(result, Err(SessionTerminationFailure::VerificationFailed));
}

#[test]
fn resumed_helper_leaving_before_kill_gets_no_kill_or_guard_resume() {
    let mut f = Fixture::new();
    let mut pinned = prepare_process_runtime(&f.identity, true).unwrap();
    set_termination_state(
        &mut f.record,
        TmuxTerminationState::Pending {
            thaw_on_recovery: false,
        },
        Some(true),
    )
    .unwrap();
    let guard = stop_split_scope_members(&f.context, &mut f.record, &f.identity, &pinned).unwrap();
    assert_eq!(SIGNALS.take(), vec![libc::SIGSTOP]);
    // Model another actor resuming the helper after the stop was verified.
    let helper = pin_process_in_session(&f.helper, f.identity.pane_pid).unwrap();
    pidfd_send_signal(&helper.pidfd, libc::SIGCONT, false).unwrap();
    f.leave_session()().unwrap();
    SIGNALS.take();
    let result = runtime_teardown::terminate_captured_process_runtime(
        &f.identity,
        &mut pinned,
        DELETE_TERMINATION_VERIFY_TIMEOUT,
    );
    drop(guard);
    f.assert_untouched();
    assert!(result.is_err());
}
