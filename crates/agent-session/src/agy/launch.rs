//! Admission of the agy executable for the full-access launch, `agy acp --stdio`.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::CliError;

/// The provider argument after `acp`. agy 1.5.32 supports explicit stdio ACP.
pub(super) const LAUNCH_FLAG: &str = "--stdio";

pub(super) const EXECUTABLE_UNAVAILABLE_CODE: &str = "agy-autonomous-executable-unavailable";
pub(super) const EXECUTABLE_UNTRUSTED_CODE: &str = "agy-autonomous-executable-untrusted";
pub(super) const VERSION_UNSUPPORTED_CODE: &str = "agy-autonomous-version-unsupported";
pub(super) const FLAGS_UNVERIFIED_CODE: &str = "agy-autonomous-flags-unverified";

// agy 1.5.32 is the first version verified for the stdio invocation. Its
// edit request shape is also covered by write_approval.
pub(super) fn verify_version(version: &str) -> Result<(), CliError> {
    let mut parts = version.split('.');
    let mut number = || {
        let part = parts.next()?;
        let value = part.parse::<u16>().ok()?;
        (part == value.to_string()).then_some(value)
    };
    let parsed = (number(), number(), number());
    if let (Some(major), Some(minor), Some(patch)) = parsed
        && parts.next().is_none()
        && (major, minor, patch) >= (1, 5, 32)
    {
        Ok(())
    } else {
        Err(CliError::data(
            VERSION_UNSUPPORTED_CODE,
            "agy autonomous launch requires agy 1.5.32 or newer",
            None,
        ))
    }
}

/// A dispatcher can select an installed executable using its normal provider
/// lookup. Verify the resolved file and its ancestry before executing probes.
pub(super) fn verify_binary(path: &Path, workspace: &Path) -> Result<(), CliError> {
    verify_binary_trust(path)?;
    if path.starts_with(workspace) {
        return Err(executable_untrusted());
    }
    Ok(())
}

/// The workspace-independent part of [`verify_binary`]: an absolute,
/// owner-controlled file whose ancestry holds no Git checkout. The capability
/// probe applies it too, so it advertises only what create admits.
pub(super) fn verify_binary_trust(path: &Path) -> Result<(), CliError> {
    // SAFETY: geteuid has no preconditions.
    let user = unsafe { libc::geteuid() };
    let owner = |uid| uid == 0 || uid == user;
    let file_ok = fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_file()
            && owner(metadata.uid())
            && metadata.mode() & 0o022 == 0
            && metadata.mode() & 0o111 != 0
    });
    let directories_ok = path.ancestors().skip(1).all(|directory| {
        directory
            .join(".git")
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            && fs::symlink_metadata(directory).is_ok_and(|metadata| {
                metadata.is_dir()
                && owner(metadata.uid())
                // A root-owned sticky temp parent protects the owner of each child.
                && (metadata.mode() & 0o022 == 0
                    || (metadata.uid() == 0 && metadata.mode() & 0o1000 != 0))
            })
    });
    if path.is_absolute() && file_ok && directories_ok {
        Ok(())
    } else {
        Err(executable_untrusted())
    }
}

pub(super) fn executable_untrusted() -> CliError {
    CliError::data(
        EXECUTABLE_UNTRUSTED_CODE,
        "agy autonomous launch requires an owner-controlled installation outside Git checkouts",
        None,
    )
}

pub(super) fn executable_unavailable() -> CliError {
    CliError::data(
        EXECUTABLE_UNAVAILABLE_CODE,
        "agy autonomous launch requires an installed, runnable agy executable",
        None,
    )
}

pub(super) fn flags_unverified() -> CliError {
    CliError::data(
        FLAGS_UNVERIFIED_CODE,
        "agy acp does not advertise the --stdio flag required for autonomous launch",
        None,
    )
}
