//! Per-account advisory writer lock for secret files.
//!
//! Hold the exclusive `flock` across the whole read-modify-write. Never unlink
//! lock files: doing so would let two writers lock different inodes.

use sha2::{Digest, Sha256};
use std::env;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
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
    pub(crate) path: PathBuf,
}

/// Resolve the credential's directory entry, even before its first write.
/// Only the parent is canonicalized: atomic replacement changes the inode.
/// With `CODEX_AUTH_LOCK_DIR`, hash the absolute path's raw bytes with SHA-256.
pub fn lock_path(secret_file: &Path) -> io::Result<PathBuf> {
    let name = secret_file.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a credential filename",
        )
    })?;
    let parent = secret_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent.canonicalize()?;
    let credential = parent.join(name);
    let Some(dir) = env::var_os("CODEX_AUTH_LOCK_DIR") else {
        let mut path = credential.into_os_string();
        path.push(".lock");
        return Ok(path.into());
    };
    // A case-insensitive lookup can succeed with a different spelling. Hashing
    // that spelling would bypass the lock held for the enumerated backup.
    if credential.try_exists()?
        && !parent
            .read_dir()?
            .any(|entry| entry.is_ok_and(|e| e.file_name() == name))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected the exact credential filename",
        ));
    }
    let digest: String = Sha256::digest(credential.as_os_str().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(PathBuf::from(dir)
        .canonicalize()?
        .join(format!("{digest}.lock")))
}

/// Acquire the writer lock for `secret_file`, waiting about ten seconds for
/// another holder before failing with [`io::ErrorKind::TimedOut`].
pub fn lock(secret_file: &Path) -> io::Result<SecretFileLock> {
    acquire(&lock_path(secret_file)?, MAX_ATTEMPTS)
}

/// Acquire distinct locks in byte order of their resolved paths. Keep the
/// returned guards through the write. On failure all partial locks are dropped.
pub fn lock_many(secret_files: &[&Path]) -> io::Result<Vec<SecretFileLock>> {
    lock_many_with_attempts(secret_files, MAX_ATTEMPTS)
}

fn lock_many_with_attempts(
    secret_files: &[&Path],
    attempts: u32,
) -> io::Result<Vec<SecretFileLock>> {
    let mut paths = secret_files
        .iter()
        .map(|path| lock_path(path))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    paths.dedup();
    paths.iter().map(|path| acquire(path, attempts)).collect()
}

fn acquire(path: &Path, attempts: u32) -> io::Result<SecretFileLock> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    for _ in 0..attempts {
        // SAFETY: the descriptor stays owned by `file` for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(SecretFileLock {
                _file: file,
                path: path.to_owned(),
            });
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

#[cfg(test)]
mod tests;
