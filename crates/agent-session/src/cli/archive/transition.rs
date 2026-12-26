//! A short `archive reconcile` before a session loses its conversation, its
//! account, its runtime or its record. It never changes the transition: a later
//! run adds what this one could not.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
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
    let child = command(context, tmux).and_then(|mut command| {
        command
            .args(["--session", id, "--wait", &limit])
            .stdout(Stdio::null())
            .spawn()
    });
    let Ok(mut child) = child else {
        return failed();
    };
    let (done, ended) = mpsc::channel();
    // The thread also collects a child that outlives the limit.
    std::thread::spawn(move || done.send(child.wait()));
    match ended.recv_timeout(LIMIT) {
        Ok(Ok(status)) if status.success() => Ok(()),
        // A run that only waited for another one ends at the limit too.
        Ok(_) if started.elapsed() < LIMIT => failed(),
        _ => error(
            "archive-reconcile-timed-out",
            "the archive run was still active after its time limit",
        ),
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
