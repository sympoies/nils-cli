//! Own the fake tmux writers that can escape the serve daemon's process group.
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

const DRAIN_GRACE: Duration =
    agent_session::PANE_INPUT_COMMAND_TIMEOUT.saturating_add(Duration::from_secs(2));
const KILL_GRACE: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(super) struct TmuxGroups {
    dir: tempfile::TempDir,
    pub(super) bin: PathBuf,
}

impl TmuxGroups {
    pub(super) fn new(root: &Path, tmux: &Path) -> Self {
        let dir = tempfile::tempdir_in(root).unwrap();
        let bin = dir.path().join("tmux");
        File::create(dir.path().join("open")).unwrap();
        // Register before checking the gate. A helper missed by the shutdown
        // scan sees the closed gate and exits without running fake tmux.
        super::cli::write_executable(
            &bin,
            &format!(
                r#"#!/usr/bin/env python3
import fcntl
import os
import sys

directory = os.path.dirname(__file__)
lease = open(os.path.join(directory, str(os.getpgrp()) + "." + str(os.getpid())), "a")
fcntl.flock(lease, fcntl.LOCK_EX)
if not os.path.isfile(os.path.join(directory, "open")):
    sys.exit(1)
# Keep the lease across exec and through the call-log writer. The synthetic
# pane watcher can outlive the invocation and no longer writes to the fixture.
os.set_inheritable(lease.fileno(), True)
os.environ["NILS_TEST_FAKE_TMUX_CALLS_FD"] = str(lease.fileno())
os.execv({tmux}, [{tmux}, *sys.argv[1:]])
"#,
                tmux = serde_json::to_string(tmux).unwrap(),
            ),
        );
        Self { dir, bin }
    }

    fn close(&self) -> io::Result<()> {
        fs::remove_file(self.dir.path().join("open"))
    }

    fn active_groups(&self) -> io::Result<Vec<libc::pid_t>> {
        let mut groups = Vec::new();
        for entry in fs::read_dir(self.dir.path())? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(group) = name
                .to_str()
                .and_then(|name| name.split_once('.'))
                .and_then(|(group, _)| group.parse::<libc::pid_t>().ok())
                .filter(|group| *group > 0)
            else {
                continue;
            };
            // An unlocked lease belongs to an exited invocation. Its numeric
            // group ID may already have been reused.
            match File::open(entry.path())?.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => groups.push(group),
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
        Ok(groups)
    }
}

pub(super) struct Daemon {
    child: Child,
    tmux: TmuxGroups,
    pub(super) stop_sent: Option<Sender<()>>,
}

impl Daemon {
    pub(super) fn spawn(command: &mut Command, tmux: TmuxGroups) -> Self {
        Self {
            child: command.process_group(0).spawn().unwrap(),
            tmux,
            stop_sent: None,
        }
    }

    pub(super) fn id(&self) -> libc::pid_t {
        self.child.id().try_into().unwrap()
    }

    pub(super) fn helper_lease(&self, group: libc::pid_t, pid: libc::pid_t) -> File {
        File::open(self.tmux.dir.path().join(format!("{group}.{pid}"))).unwrap()
    }

    pub(super) fn exited(&self) -> io::Result<bool> {
        // Wait without reaping so the daemon retains its PID until we have
        // signaled its entire process group.
        let pid = self.id();
        // SAFETY: waitid writes into a valid buffer for this fixture-owned child.
        unsafe {
            let mut status: libc::siginfo_t = std::mem::zeroed();
            let result = libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut status,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            );
            if result == 0 {
                Ok(status.si_pid() == pid)
            } else {
                Err(io::Error::last_os_error())
            }
        }
    }

    fn stop(&mut self) -> io::Result<()> {
        let pid = self.id();
        // SAFETY: the guard owns the daemon and has not reaped it.
        unsafe { libc::kill(pid, libc::SIGINT) };
        if let Some(sender) = self.stop_sent.take() {
            let _ = sender.send(());
        }

        let deadline = Instant::now() + DRAIN_GRACE;
        while Instant::now() < deadline {
            match self.exited() {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
            thread::sleep(POLL_INTERVAL);
        }

        // SAFETY: the unreaped daemon was spawned as its own group leader.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        self.tmux.close()?;
        for group in self.tmux.active_groups()? {
            if group != pid {
                // SAFETY: a live fake tmux lease identified this group.
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
        }

        let deadline = Instant::now() + KILL_GRACE;
        loop {
            if self.child.try_wait()?.is_some() && self.tmux.active_groups()?.is_empty() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "fixture daemon or tmux writers survived SIGKILL",
                ));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            if thread::panicking() {
                eprintln!("fixture daemon cleanup failed: {error}");
            } else {
                panic!("fixture daemon cleanup failed: {error}");
            }
        }
    }
}

#[test]
fn daemon_teardown_kills_groups_when_sigint_is_ignored() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;

    let root = tempfile::tempdir().unwrap();
    let helper = root.path().join("helper");
    super::cli::write_executable(&helper, "#!/bin/sh\nexec sleep 60\n");
    let tmux = TmuxGroups::new(root.path(), &helper);
    let mut command = Command::new("python3");
    command
        .args([
            "-c",
            "import signal, subprocess, sys, time\n\
         signal.signal(signal.SIGINT, signal.SIG_IGN)\n\
         helper = subprocess.Popen([sys.argv[1]], start_new_session=True)\n\
         print(helper.pid, flush=True)\n\
         time.sleep(60)",
        ])
        .arg(&tmux.bin)
        .stdout(Stdio::piped());
    let mut daemon = Daemon::spawn(&mut command, tmux);
    let mut ready = String::new();
    BufReader::new(daemon.child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let helper_pid: libc::pid_t = ready.trim().parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !daemon.tmux.active_groups().unwrap().contains(&helper_pid) {
        assert!(Instant::now() < deadline, "fixture helper did not register");
        thread::sleep(POLL_INTERVAL);
    }
    let lease = daemon.helper_lease(helper_pid, helper_pid);
    let pid = daemon.id();
    let (done_tx, done_rx) = mpsc::channel();
    let teardown = thread::spawn(move || {
        drop(daemon);
        done_tx.send(()).unwrap();
    });
    let bounded = done_rx
        .recv_timeout(DRAIN_GRACE + KILL_GRACE + Duration::from_secs(3))
        .is_ok();
    let helper_exited = lease.try_lock().is_ok();
    // SAFETY: ensure the fixture-owned processes are cleaned up on regression.
    unsafe {
        if !bounded {
            libc::kill(-pid, libc::SIGKILL);
        }
        if !helper_exited {
            libc::kill(-helper_pid, libc::SIGKILL);
        }
    }
    assert!(
        bounded,
        "guard remained blocked on a daemon that ignores SIGINT"
    );
    teardown.join().unwrap();
    assert!(helper_exited, "separate helper survived the fallback");
}
