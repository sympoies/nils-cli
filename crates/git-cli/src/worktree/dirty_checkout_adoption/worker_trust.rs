use super::{DirtyCheckoutError, DirtyCheckoutErrorKind};
use anyhow::{Context, Result};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Debug)]
pub(in crate::worktree) struct WorkerFailure {
    pub(in crate::worktree) cause: &'static str,
    pub(in crate::worktree) remedy: &'static str,
}

fn untrusted(message: &str, cause: &'static str, remedy: &'static str) -> anyhow::Error {
    let mut error = DirtyCheckoutError::new(DirtyCheckoutErrorKind::ResourceUnavailable, message);
    error.worker_failure = Some(WorkerFailure { cause, remedy });
    error.into()
}

pub(super) fn validate_worker_file_metadata(metadata: &Metadata) -> Result<()> {
    let owner = metadata.uid();
    let mode = metadata.mode();
    let (cause, remedy) = if !metadata.file_type().is_file() {
        (
            "worker-not-regular-file",
            "Install the worker as a regular file",
        )
    } else if mode & 0o111 == 0 {
        (
            "worker-not-executable",
            "Restore execute permission on the worker",
        )
    } else if owner != 0 && owner != unsafe { libc::geteuid() } {
        (
            "worker-untrusted-owner",
            "Use a worker owned by root or the current user",
        )
    } else if mode & 0o002 != 0 {
        (
            "worker-world-writable",
            "Remove write permission for others from the worker",
        )
    } else if mode & 0o020 != 0 {
        (
            "worker-group-writable",
            "Remove group write permission from the worker",
        )
    } else {
        return Ok(());
    };
    Err(untrusted(
        "dirty snapshot worker executable is not trusted",
        cause,
        remedy,
    ))
}

pub(super) fn validate_worker_path_permissions(candidate: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(candidate)
        .context("dirty snapshot worker executable metadata is unavailable")?;
    validate_worker_file_metadata(&metadata)?;
    let euid = unsafe { libc::geteuid() };
    for directory in candidate.ancestors().skip(1) {
        let metadata = fs::symlink_metadata(directory)
            .context("dirty snapshot worker parent metadata is unavailable")?;
        let owner = metadata.uid();
        let mode = metadata.mode();
        let (cause, remedy) = if !metadata.file_type().is_dir() {
            (
                "worker-path-not-directory",
                "Use a worker path with real directories and no symlinks",
            )
        } else if owner != 0 && owner != euid {
            (
                "worker-path-untrusted-owner",
                "Use worker parent directories owned by root or the current user",
            )
        } else if mode & 0o002 != 0 {
            (
                "worker-path-world-writable",
                "Remove write permission for others from the worker parent directory",
            )
        } else if mode & 0o020 != 0 {
            (
                "worker-path-group-writable",
                "Remove group write permission from the worker parent directory",
            )
        } else {
            continue;
        };
        return Err(untrusted(
            "dirty snapshot worker executable path is not trusted",
            cause,
            remedy,
        ));
    }
    Ok(())
}
