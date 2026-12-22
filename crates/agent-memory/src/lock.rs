//! The per-month exclusive lock shared by appends, repair, close and late
//! frames.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_millis(50);
const STEP: Duration = Duration::from_millis(2);

/// Held until dropped; closing the descriptor releases the `flock`.
pub(crate) struct Lock {
    _file: File,
}

impl Lock {
    /// Take `LOCK_EX` on `path`, waiting a bounded time.
    pub(crate) fn acquire(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            // Opening a FIFO for writing can block before flock ever runs.
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .mode(0o600)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular archive lock"));
        }
        Self::on(file)
    }

    pub(crate) fn on(file: File) -> io::Result<Self> {
        let started = Instant::now();
        loop {
            // SAFETY: the descriptor stays valid for the life of `file`.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                return Ok(Self { _file: file });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::WouldBlock || started.elapsed() >= WAIT {
                return Err(error);
            }
            sleep(STEP);
        }
    }
}
