//! Per-account advisory writer lock for secret files.
//!
//! A writer that rewrites a secret file holds this lock across its whole
//! read-modify-write, so a concurrent writer (for example a token refresh)
//! cannot land between its read and its write. The lock is an exclusive
//! `flock` on the sibling `<secret file>.lock` (`alpha.json` locks
//! `alpha.json.lock`), so every process that follows this protocol excludes
//! every other. The lock file is never removed: removing it would let two
//! writers lock different inodes.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const RETRY_INTERVAL: Duration = Duration::from_millis(50);
/// About ten seconds: long enough for a token refresh to finish, short
/// enough that a stuck holder does not hang a caller.
const MAX_ATTEMPTS: u32 = 200;

/// Holds the writer lock until dropped; closing the descriptor releases it.
#[derive(Debug)]
pub struct SecretFileLock {
    _file: File,
}

/// Path of the lock file guarding `secret_file`.
fn lock_path(secret_file: &Path) -> PathBuf {
    let mut path = secret_file.as_os_str().to_owned();
    path.push(".lock");
    PathBuf::from(path)
}

/// Acquire the writer lock for `secret_file`, waiting about ten seconds for
/// another holder before failing with [`io::ErrorKind::TimedOut`].
pub fn lock(secret_file: &Path) -> io::Result<SecretFileLock> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(lock_path(secret_file))?;
    for _ in 0..MAX_ATTEMPTS {
        // SAFETY: the descriptor stays owned by `file` for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(SecretFileLock { _file: file });
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            return Err(error);
        }
        std::thread::sleep(RETRY_INTERVAL);
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "another writer holds the secret file lock",
    ))
}
