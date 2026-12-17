//! Explicit launch policy, also bound to each managed ACP runtime generation.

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
