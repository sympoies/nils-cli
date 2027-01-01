//! Domain handover v1 caller proof. No command or route admits handover yet.
//! A caller identity describes one observation. It grants no subsequent access.
use super::{
    delegation, lock_registry_observational, read_opened_private_file, verify_capability_token,
};
use crate::{CliContext, CliError, CoordinationRuntimeStatus, serve::strict_json::Unique};
use serde::Deserialize;
use std::{
    ffi::CStr,
    fs::{File, Metadata},
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
};

const LIMIT: u64 = 4096;
const SCHEMA: &str = "agent-session.current-coordinator.v1";

#[derive(Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    machine: String,
    session_id: String,
    session_created_at: String,
    session_incarnation: String,
}

impl Identity {
    fn valid(&self) -> bool {
        !self.machine.trim().is_empty()
            && crate::validate_id(&self.session_id).is_ok()
            && valid_creation_time(&self.session_created_at)
            && !self.session_incarnation.trim().is_empty()
    }
}

// Timestamp also accepts compact dates and zone annotations. Require the
// RFC 3339 wire shape and compare the original string, including precision.
fn valid_creation_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !matches!(bytes.get(10), Some(b'T' | b't'))
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
        || value.parse::<jiff::Timestamp>().is_err()
    {
        return false;
    }
    let Some(suffix) = bytes.get(19..) else {
        return false;
    };
    let offset = if let Some(fraction) = suffix.strip_prefix(b".") {
        &fraction[fraction.iter().take_while(|b| b.is_ascii_digit()).count()..]
    } else {
        suffix
    };
    matches!(offset, [b'Z' | b'z'] | [b'+' | b'-', _, _, b':', _, _])
}

fn unauthorized() -> CliError {
    CliError::data(
        "coordination-unauthorized",
        "Coordinator authentication failed",
        None,
    )
}

/// Authenticate at the origin. Only the daemon supplies its configured machine.
/// A federated origin leaves the designation check to the relay.
pub(crate) fn origin(
    context: &CliContext,
    machine: &str,
    authority: &crate::LockedSessionAuthority,
    locked: &super::LockedRegistry,
    token: &str,
) -> Result<Identity, CliError> {
    if delegation::is_delegation(token) || !(32..=256).contains(&token.len()) || !token.is_ascii() {
        return Err(unauthorized());
    }
    let record = &authority.record;
    let runtime = record.runtime.as_ref().ok_or_else(unauthorized)?;
    let incarnation = &runtime.launch_id;
    verify_capability_token(context, &locked.registry, record, incarnation, token)
        .map_err(|_| unauthorized())?;
    let broker = locked
        .registry
        .brokers
        .get(&record.id)
        .ok_or_else(unauthorized)?;
    let live = crate::coordination_runtime_evidence(context, record).map_err(|_| unauthorized())?;
    if runtime.generation == 0
        || broker.generation != runtime.generation
        || broker.session_id != record.id
        || live.status != CoordinationRuntimeStatus::Running
        || broker.runtime_identity_digest != live.identity_digest
        || broker.runtime_identity.as_ref() != Some(&live.identity)
    {
        return Err(unauthorized());
    }
    let caller = Identity {
        machine: machine.to_owned(),
        session_id: record.id.clone(),
        session_created_at: record.created_at.clone(),
        session_incarnation: incarnation.clone(),
    };
    caller.valid().then_some(caller).ok_or_else(unauthorized)
}

/// Standalone authority only. Repeat the entire check for each observation,
/// retry, disclosure and effect. Never use this as a relay outage fallback.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "managed handover is not activated")
)]
pub(crate) fn standalone(
    context: &CliContext,
    machine: &str,
    session_id: &str,
    token: &str,
) -> Result<Identity, CliError> {
    let authority = crate::lock_exact_session_authority(context, session_id)
        .map_err(|_| unauthorized())?
        .ok_or_else(unauthorized)?;
    let locked = lock_registry_observational(context).map_err(|_| unauthorized())?;
    let caller = origin(context, machine, &authority, &locked, token)?;
    if designation(context)? != caller {
        return Err(CliError::data(
            "coordinator-not-current",
            "The caller is not the current coordinator",
            None,
        ));
    }
    Ok(caller)
}

fn invalid() -> CliError {
    CliError::unavailable(
        "coordinator-record-invalid",
        "The coordinator designation cannot be verified",
        None,
    )
}

fn opened(error: io::Error) -> CliError {
    if error.kind() == io::ErrorKind::NotFound {
        CliError::unavailable(
            "coordinator-record-missing",
            "No coordinator is designated",
            None,
        )
    } else {
        invalid()
    }
}

// Each component is a single fixed name, relative to the pinned parent.
// Directory descriptors need only search permission on the service account.
#[cfg(target_os = "linux")]
const DIRECTORY: i32 = libc::O_DIRECTORY | libc::O_PATH;
#[cfg(target_os = "macos")]
const DIRECTORY: i32 = libc::O_SEARCH;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const DIRECTORY: i32 = libc::O_DIRECTORY | libc::O_RDONLY;

fn open_at(parent: i32, name: &CStr, flags: i32) -> Result<File, CliError> {
    // SAFETY: name is NUL-terminated and no call creates a file.
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd == -1 {
        return Err(opened(io::Error::last_os_error()));
    }
    // SAFETY: a successful openat returned a new, exclusively owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn trusted(meta: &Metadata, owner: u32) -> bool {
    meta.uid() == owner
        && meta.mode() & 0o022 == 0
        && if meta.is_dir() {
            meta.mode() & 0o111 != 0
        } else {
            meta.mode() & 0o444 != 0
        }
}

fn designation(_context: &CliContext) -> Result<Identity, CliError> {
    #[cfg(not(test))]
    let (mut directory, owner) = (open_at(libc::AT_FDCWD, c"/", DIRECTORY)?, 0);
    #[cfg(all(not(test), target_os = "macos"))]
    let components = [c"private", c"etc", c"agent-session"];
    #[cfg(all(not(test), not(target_os = "macos")))]
    let components = [c"etc", c"agent-session"];
    #[cfg(test)]
    let (mut directory, owner, components) = (
        File::open(&_context.state_dir).map_err(opened)?,
        // SAFETY: geteuid takes no arguments and cannot fail.
        unsafe { libc::geteuid() },
        [c"system"],
    );
    for component in components {
        if !trusted(&directory.metadata().map_err(|_| invalid())?, owner) {
            return Err(invalid());
        }
        directory = open_at(directory.as_raw_fd(), component, DIRECTORY)?;
    }
    if !trusted(&directory.metadata().map_err(|_| invalid())?, owner) {
        return Err(invalid());
    }
    let mut file = open_at(
        directory.as_raw_fd(),
        c"current-coordinator.json",
        libc::O_RDONLY | libc::O_NONBLOCK,
    )?;
    let meta = file.metadata().map_err(|_| invalid())?;
    if !meta.is_file() || !trusted(&meta, owner) || meta.len() > LIMIT {
        return Err(invalid());
    }
    let bytes = read_opened_private_file(&mut file, meta.len(), LIMIT).map_err(|_| invalid())?;
    let Unique(mut doc) = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if doc.as_object().is_none_or(|object| object.len() != 2)
        || doc["schema_version"] != SCHEMA
        || !doc["coordinator"].is_object()
    {
        return Err(invalid());
    }
    let identity: Identity =
        serde_json::from_value(doc["coordinator"].take()).map_err(|_| invalid())?;
    identity.valid().then_some(identity).ok_or_else(invalid)
}

#[cfg(test)]
#[test]
fn handover_rejects_a_different_owner_on_both_file_and_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = tempfile::tempfile_in(dir.path()).unwrap();
    for meta in [file.metadata().unwrap(), dir.path().metadata().unwrap()] {
        assert!(trusted(&meta, meta.uid()));
        assert!(!trusted(&meta, meta.uid().wrapping_add(1)));
    }
}
