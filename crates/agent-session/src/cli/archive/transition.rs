//! A short `archive reconcile` before a session loses its conversation, its
//! account, its runtime or its record. It never changes the transition: a later
//! run adds what this one could not.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use agent_memory::ArchiveConfig;

use super::Session;
use crate::{CliContext, CliError};

/// How long a transition waits, also for a run that is already active.
const LIMIT: Duration = Duration::from_secs(5);

/// Run before the transition takes a lock of session `id`. The journal of the
/// session gets the outcome.
pub(crate) fn before(context: &CliContext, id: &str, tmux: &Path, caller: &str) {
    // The executable of an in-process test is the test binary.
    if cfg!(test) {
        return;
    }
    // The run stores every old turn of the session, so it needs the same switch
    // as the periodic run.
    if ArchiveConfig::from_env().reconcile_minutes == 0 {
        return;
    }
    let Ok(record) = crate::load_session_record(context, id) else {
        return;
    };
    if !Session::of(context, &record).is_some_and(|session| session.is_archived()) {
        return;
    }
    let result = run(context, &record.id, tmux);
    if let Err(error) = &result {
        eprintln!("warning: {}", error.code());
    }
    let operation = "archive-reconcile";
    crate::lifecycle::record(
        context,
        Some(&record),
        &record.id,
        operation,
        caller,
        result.as_ref().copied(),
        None,
    );
}

fn run(context: &CliContext, id: &str, tmux: &Path) -> Result<(), CliError> {
    let error = |code, message: &str| Err(CliError::runtime(code, message, None));
    let failed = || {
        error(
            "archive-reconcile-failed",
            "the archive run did not complete",
        )
    };
    let limit = LIMIT.as_secs().to_string();
    let started = Instant::now();
    let mut child = match command(context, tmux).and_then(|mut command| {
        command
            .args(["--session", id, "--wait", &limit])
            .stdout(Stdio::null())
            .spawn()
    }) {
        Ok(child) => child,
        Err(_) => return failed(),
    };
    match wait(&mut child, started, LIMIT) {
        Wait::Finished(status) if status.success() => Ok(()),
        Wait::Finished(_) => failed(),
        Wait::TimedOut => error(
            "archive-reconcile-timed-out",
            "the archive run was still active after its time limit",
        ),
    }
}

/// What waiting for a child ended with.
enum Wait {
    Finished(std::process::ExitStatus),
    TimedOut,
}

/// Judge an exit that `try_wait` reported. A success always counts; a failure
/// counts only before the limit, and at or after it the run timed out.
fn judge(status: std::process::ExitStatus, started: Instant, limit: Duration) -> Wait {
    if status.success() || started.elapsed() < limit {
        Wait::Finished(status)
    } else {
        Wait::TimedOut
    }
}

/// Wait for `child` up to `limit`. A child that outlives the limit is stopped
/// and reaped, so no process writes into the state directory after the
/// transition returns. A stopped run leaves its batch file; the next run of
/// the same command continues it.
fn wait(child: &mut std::process::Child, started: Instant, limit: Duration) -> Wait {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return judge(status, started, limit),
            Ok(None) => {
                if started.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Wait::TimedOut;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Wait::TimedOut;
            }
        }
    }
}

/// `archive reconcile` of this release as a child process.
pub(crate) fn command(context: &CliContext, tmux: &Path) -> io::Result<Command> {
    // An upgrade can remove the file of a daemon that still runs, so keep the
    // path that was valid at first.
    static EXECUTABLE: OnceLock<PathBuf> = OnceLock::new();
    let executable = match EXECUTABLE.get() {
        Some(path) => path,
        None => {
            let path = crate::stable_executable::resolve_agent_session_executable()?;
            EXECUTABLE.get_or_init(|| path)
        }
    };
    let mut command = Command::new(executable);
    command
        .arg("--state-dir")
        .arg(&context.state_dir)
        .args(["archive", "reconcile"])
        .env("AGENT_SESSION_TMUX_BIN", tmux)
        // A delete looks for the processes of a session by these variables.
        .env_remove("AGENT_SESSION_ID")
        .env_remove("AGENT_SESSION_RUNTIME_ID")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn a_child_that_outlives_the_limit_is_stopped_and_reaped() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let started = Instant::now();
        assert!(matches!(
            wait(&mut child, started, Duration::from_millis(100)),
            Wait::TimedOut
        ));
        assert!(started.elapsed() < Duration::from_secs(2));
        // Reaped and signalled, so no process outlives the wait.
        let status = child.try_wait().unwrap().unwrap();
        assert_eq!(status.signal(), Some(9));
    }

    #[test]
    fn a_child_that_finishes_in_time_reports_its_status() {
        let mut child = Command::new("true").spawn().unwrap();
        let started = Instant::now();
        match wait(&mut child, started, Duration::from_secs(5)) {
            Wait::Finished(status) => assert!(status.success()),
            Wait::TimedOut => panic!("`true` outlived the limit"),
        }
    }

    /// Judge an exit against the limit, with the clock already past it.
    fn judge_at(status: std::process::ExitStatus, past: bool) -> Wait {
        let started = Instant::now()
            - if past {
                Duration::from_secs(1)
            } else {
                Duration::ZERO
            };
        judge(status, started, Duration::from_millis(100))
    }

    #[test]
    fn an_exit_before_the_limit_reports_its_status() {
        let ok = std::process::ExitStatus::from_raw(0);
        let failed = std::process::ExitStatus::from_raw(1 << 8);
        match judge_at(ok, false) {
            Wait::Finished(status) => assert!(status.success()),
            Wait::TimedOut => panic!("a success before the limit timed out"),
        }
        match judge_at(failed, false) {
            Wait::Finished(status) => assert!(!status.success()),
            Wait::TimedOut => panic!("a failure before the limit timed out"),
        }
    }

    #[test]
    fn an_exit_at_the_limit_reports_success_or_a_timeout() {
        let ok = std::process::ExitStatus::from_raw(0);
        let failed = std::process::ExitStatus::from_raw(1 << 8);
        match judge_at(ok, true) {
            Wait::Finished(status) => assert!(status.success()),
            Wait::TimedOut => panic!("a success at the limit timed out"),
        }
        assert!(matches!(judge_at(failed, true), Wait::TimedOut));
    }
}
