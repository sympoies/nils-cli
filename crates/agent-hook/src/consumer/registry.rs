//! The private record of approved consumers and the content each approval binds.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use nils_common::coordination_projection::read_private;
use nils_common::session_binary::is_owner_controlled_executable;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::contract::{digest, digest_serializable};
use crate::error::HookError;
use crate::strict_json;

/// The only event a consumer can receive.
pub(super) const EVENT: &str = "UserPromptSubmit";
const VERSION: &str = "agent-hook.consumer-hooks.v1";
const MAX_REGISTRY_BYTES: u64 = 256 * 1024;
const MAX_EXECUTABLE_BYTES: u64 = 64 * 1024 * 1024;

/// The launch switch that a managed session must record to select a consumer.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub(super) key: String,
    pub(super) value: String,
}

/// Everything the operator reviews. Any difference needs a new registration.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Approval {
    pub(super) event: String,
    pub(super) command: String,
    pub(super) args: Vec<String>,
    pub(super) executable_digest: String,
    pub(super) select: Selection,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration {
    pub(super) approval: Approval,
    approval_digest: String,
}

impl Registration {
    pub(super) fn new(consumer: &str, approval: Approval) -> Result<Self, HookError> {
        Ok(Self {
            approval_digest: approval_digest(consumer, &approval)?,
            approval,
        })
    }

    /// Whether the record and the executable still match what was approved.
    pub(super) fn is_current(&self, consumer: &str) -> bool {
        self.approval.event == EVENT
            && approval_digest(consumer, &self.approval)
                .is_ok_and(|digest| digest == self.approval_digest)
            && executable_digest(Path::new(&self.approval.command))
                .is_ok_and(|digest| digest == self.approval.executable_digest)
    }
}

fn approval_digest(consumer: &str, approval: &Approval) -> Result<String, HookError> {
    digest_serializable(&json!({
        "schema_version": VERSION,
        "consumer": consumer,
        "approval": approval,
    }))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    schema_version: String,
    pub(super) consumers: BTreeMap<String, Registration>,
}

impl Registry {
    pub(super) fn load(state_root: &Path) -> Result<Self, HookError> {
        let invalid = || {
            HookError::data(
                "consumer-registry-invalid",
                "the consumer hook registry is unreadable, untrusted or malformed; remove the file and register each consumer again",
            )
        };
        let bytes = match read_private(&path(state_root), MAX_REGISTRY_BYTES) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    schema_version: VERSION.to_string(),
                    consumers: BTreeMap::new(),
                });
            }
            Err(_) => return Err(invalid()),
        };
        strict_json::from_slice(&bytes)
            .and_then(serde_json::from_value::<Self>)
            .ok()
            .filter(|registry| registry.schema_version == VERSION)
            .ok_or_else(invalid)
    }

    /// The exact file content, or `None` when no consumer is registered.
    pub(super) fn render(&self) -> Result<Option<Vec<u8>>, HookError> {
        if self.consumers.is_empty() {
            return Ok(None);
        }
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|_| {
            HookError::runtime(
                "consumer-registry-render-failed",
                "the consumer hook registry could not be rendered",
            )
        })?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_REGISTRY_BYTES {
            return Err(HookError::data(
                "consumer-registry-too-large",
                "the consumer hook registry exceeds 256 KiB",
            ));
        }
        Ok(Some(bytes))
    }
}

pub(super) fn path(state_root: &Path) -> PathBuf {
    state_root.join("consumer-hooks.json")
}

/// Digest the executable after the same ownership check used before each run.
/// A symlink in any path component is refused, because its target can change
/// while the approved path stays the same.
pub(super) fn executable_digest(command: &Path) -> Result<String, HookError> {
    let untrusted = || {
        HookError::data(
            "consumer-command-untrusted",
            "the consumer command must be an absolute path without symlinks to an executable of at most 64 MiB that you own, and neither it nor its directory may be writable by others",
        )
    };
    if !command.is_absolute()
        || !fs::canonicalize(command).is_ok_and(|resolved| resolved == command)
        || !is_owner_controlled_executable(command)
    {
        return Err(untrusted());
    }
    let mut bytes = Vec::new();
    File::open(command)
        .and_then(|file| file.take(MAX_EXECUTABLE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| untrusted())?;
    if bytes.len() as u64 > MAX_EXECUTABLE_BYTES {
        return Err(untrusted());
    }
    Ok(digest(&bytes))
}
