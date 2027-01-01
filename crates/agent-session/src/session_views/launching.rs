//! A launch between writing its session record and recording its tmux pane.
//! A missing tmux session is expected in that interval and is not a stop.
use super::*;
use std::os::fd::AsRawFd;

/// The session record lock as another process sees it. The probe never
/// creates or chmods the file and never waits. A free lock stays shared until
/// it is dropped.
pub(crate) enum RecordLock {
    Busy,
    Free(#[allow(dead_code)] Option<fs::File>),
}

impl RecordLock {
    pub(crate) fn probe(context: &CliContext, id: &str) -> io::Result<Self> {
        let path = context
            .state_dir
            .join(SESSION_LOCKS_DIR)
            .join(format!("{id}.lock"));
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::Free(None)),
            Err(error) => return Err(error),
        };
        // SAFETY: `flock` only observes the valid descriptor owned by `file`.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
            return Ok(Self::Free(Some(file)));
        }
        match io::Error::last_os_error() {
            error if error.kind() == io::ErrorKind::WouldBlock => Ok(Self::Busy),
            error => Err(error),
        }
    }
}

/// The record names a launch that has not settled. One-shot records have no
/// startup projection.
pub(crate) fn admitted(record: &SessionRecord) -> bool {
    record.mode == "run"
        || startup_projection(record).is_some_and(|startup| startup.state == "starting")
}

/// Whether a live process is still launching this runtime.
///
/// Create, resume and restart hold the record lock from before they write the
/// launch until its pane is recorded. The kernel releases the lock when that
/// process dies, so an abandoned launch needs no timeout. Do not call this
/// while holding the record lock.
fn in_progress(context: &CliContext, record: &SessionRecord) -> bool {
    if record.runtime.is_none()
        || !admitted(record)
        || runtime_is_proven_never_launched(record)
        || !matches!(persisted_tmux_runtime_identity(record), Ok(None))
    {
        return false;
    }
    match RecordLock::probe(context, &record.id) {
        Ok(RecordLock::Busy) => true,
        // The launch ended after `record` was read. If it recorded its pane,
        // the tmux observation is older than that pane.
        Ok(RecordLock::Free(_)) => load_session_record(context, &record.id).is_ok_and(|current| {
            same_runtime_identity(record.runtime.as_ref(), current.runtime.as_ref())
                && matches!(persisted_tmux_runtime_identity(&current), Ok(Some(_)))
        }),
        Err(_) => false,
    }
}

/// Settle an observed status for a reader that does not hold the record lock.
/// Returns whether the runtime is still being launched.
pub(crate) fn settle(context: &CliContext, record: &SessionRecord, status: &mut String) -> bool {
    let launching = status != "running" && in_progress(context, record);
    if launching {
        *status = "unknown".to_string();
    }
    launching
}

/// `session_status` for a reader that does not hold the record lock.
pub(crate) fn status(context: &CliContext, tmux: &Path, record: &SessionRecord) -> String {
    let mut status = session_status(context, tmux, record);
    settle(context, record, &mut status);
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_launch_that_ends_during_the_read_is_not_called_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: dir.path().join("state"),
            host: None,
        };
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, Some("a"));
        let observed = load_session_record(&context, &id).unwrap();
        let settled = || {
            let mut status = "stopped".to_string();
            let launching = settle(&context, &observed, &mut status);
            (status, launching)
        };
        // Nobody holds the lock and no pane was recorded: the owner died.
        assert_eq!(settled(), ("stopped".to_string(), false));

        // The owner recorded its pane after `observed` was read.
        let mut finished = observed.clone();
        finished.extra.insert(
            DELETE_TMUX_IDENTITY_KEY.to_string(),
            json!({
                "launch_id": observed.launch_id(), "session_id": "$7",
                "pane_id": "%7", "pane_pid": 7, "process_group_id": 7,
            }),
        );
        write_session_record(&context, &finished).unwrap();
        assert_eq!(settled(), ("unknown".to_string(), true));

        // A failed resume restored another launch, whose pane is not this one.
        let mut restored = finished;
        restored.runtime.as_mut().unwrap().launch_id = "previous".to_string();
        restored.extra.get_mut(DELETE_TMUX_IDENTITY_KEY).unwrap()["launch_id"] = json!("previous");
        write_session_record(&context, &restored).unwrap();
        assert_eq!(settled(), ("stopped".to_string(), false));
    }
}
