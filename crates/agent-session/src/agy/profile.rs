//! Explicit launch policy, also bound to each managed ACP runtime generation.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::{CliError, SessionRecord, runtime_extra_string};

use super::{PROFILE_KEY, control};

/// Permission scope for a local agy launch.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
pub enum LaunchProfile {
    /// Run with the reviewed command and file approval policy.
    #[default]
    #[serde(rename = "agy-restricted")]
    Restricted,
    /// Run worktree commands and edits unattended.
    #[serde(rename = "agy-autonomous")]
    Autonomous,
}

impl LaunchProfile {
    pub(super) fn from_record(record: &SessionRecord) -> Result<Self, CliError> {
        match runtime_extra_string(record, PROFILE_KEY) {
            Some("agy-restricted") => Ok(Self::Restricted),
            Some("agy-autonomous") => Ok(Self::Autonomous),
            _ => Err(control::invalid_binding()),
        }
    }

    pub(super) fn launch_flag(self) -> &'static str {
        match self {
            Self::Restricted => "--sandbox",
            // agy 1.5.32 supports explicit stdio ACP. Its terminal sandbox
            // constrains network access and access to the host delivery tools.
            Self::Autonomous => "--stdio",
        }
    }

    pub(super) fn admits_tool_permission(self, permission: &str) -> bool {
        matches!(permission, "request-review" | "strict")
            || (self == Self::Autonomous && permission == "always-proceed")
    }
}

// agy 1.5.32 is the first version verified for this profile's stdio
// invocation. Its edit request shape is also covered by write_approval.
pub(super) fn verify_autonomous_version(version: &str) -> Result<(), CliError> {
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
            "agy-autonomous-version-unsupported",
            "agy autonomous launch requires agy 1.5.32 or newer",
            None,
        ))
    }
}

/// A dispatcher can select an installed executable using its normal provider
/// lookup. Verify the resolved file and its ancestry before executing probes.
pub(super) fn verify_autonomous_binary(path: &Path, workspace: &Path) -> Result<(), CliError> {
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
    if path.is_absolute() && !path.starts_with(workspace) && file_ok && directories_ok {
        Ok(())
    } else {
        Err(executable_untrusted())
    }
}

pub(super) fn executable_untrusted() -> CliError {
    CliError::data(
        "agy-autonomous-executable-untrusted",
        "agy autonomous launch requires an owner-controlled installation outside Git checkouts",
        None,
    )
}

pub(super) fn executable_unavailable() -> CliError {
    CliError::data(
        "agy-autonomous-executable-unavailable",
        "agy autonomous launch requires an installed, runnable agy executable",
        None,
    )
}

pub(super) fn flags_unverified() -> CliError {
    CliError::data(
        "agy-autonomous-flags-unverified",
        "agy acp does not advertise the --stdio flag required for autonomous launch",
        None,
    )
}
