//! Immutable, durable pre-dispatch claim plus atomic terminal result.
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Receipt, ResultRecord};
use crate::{CliContext, CliError, session_dir};

const MAX_BINDING_SESSIONS: usize = 4096;
const MAX_BINDING_RESULTS: usize = 20_000;
const PROMPT_BINDING_SCAN_BUDGET: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Serialize, Deserialize)]
struct ClaimRecord {
    #[serde(flatten)]
    payload: Payload,
    receipt: Receipt,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Payload {
    pub(super) fingerprint: String,
    // Owner commands are typed without leading whitespace and always guard idle.
    // Keep the original request fingerprint for exact replay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) claude_command: Option<String>,
    // Claim equality includes admission policy. Provider evidence only proves input.
    #[serde(default)]
    pub(super) require_unblocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boundary: Option<String>,
}

impl Payload {
    pub(super) fn shell(text: &str) -> Self {
        Self {
            fingerprint: format!("shell:{}", digest(&text)),
            claude_command: None,
            require_unblocked: false,
            boundary: None,
        }
    }

    /// A shell claim is never confirmed from prompt evidence.
    pub(super) fn is_shell(&self) -> bool {
        self.fingerprint.starts_with("shell:")
    }

    pub(super) fn new(text: &str, require_idle: bool, boundary: Option<&str>) -> Self {
        let fingerprint = match boundary {
            Some(token) => digest(&("idle_boundary", text, require_idle, token)),
            None => digest(&(text, require_idle)),
        };
        Self {
            fingerprint,
            claude_command: None,
            require_unblocked: false,
            boundary: boundary.map(str::to_owned),
        }
    }

    pub(super) fn matches(&self, text: &str, require_idle: bool) -> bool {
        self.fingerprint == Self::new(text, require_idle, self.boundary.as_deref()).fingerprint
    }

    pub(super) fn matches_claude(&self, text: &str) -> bool {
        match &self.claude_command {
            Some(command) => *command == crate::send_guard::key::input_digest(text),
            None => self.matches(text, false) || self.matches(text, true),
        }
    }

    /// The client-chosen fields that identify a keyed request for replay.
    /// The destructuring lists every field without `..`: a new `Payload`
    /// field stops the build here until its author decides whether replay
    /// equality includes it. `claude_command` stays out because it is derived
    /// evidence, not request identity: a claim persisted before the field
    /// existed reads back as `None`, and the identical replay must still
    /// receive its stored receipt.
    fn replay_key(&self) -> (&str, bool, Option<&str>) {
        let Self {
            fingerprint,
            claude_command: _,
            require_unblocked,
            boundary,
        } = self;
        (fingerprint, *require_unblocked, boundary.as_deref())
    }

    pub(super) fn delivery_kind(&self) -> Option<super::DeliveryKind> {
        self.boundary
            .as_ref()
            .map(|_| super::DeliveryKind::IdleBoundary)
    }
}

pub(super) struct Claim {
    pub(super) receipt: Receipt,
    pub(super) claude_command: bool,
    path: PathBuf,
    _lease: File,
}

pub(super) enum ClaimResult {
    New(Claim),
    Existing(ResultRecord),
}

#[cfg(test)]
pub(super) fn fingerprint(text: &str, require_idle: bool) -> Payload {
    Payload::new(text, require_idle, None)
}

pub(super) fn history_bindings(
    state_dir: &Path,
) -> HashMap<String, HashMap<String, crate::provider_history::PromptRequestBinding>> {
    let mut bindings = HashMap::new();
    let mut ambiguous = HashSet::new();
    let Ok(sessions) = fs::read_dir(state_dir.join("sessions")) else {
        return bindings;
    };
    let mut scanned_sessions = 0usize;
    let mut scanned_results = 0usize;
    let deadline = std::time::Instant::now() + PROMPT_BINDING_SCAN_BUDGET;
    for session in sessions.flatten() {
        scanned_sessions += 1;
        if scanned_sessions > MAX_BINDING_SESSIONS || std::time::Instant::now() >= deadline {
            return HashMap::new();
        }
        let Ok(kind) = session.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let Ok(directory_session_id) = session.file_name().into_string() else {
            continue;
        };
        if !valid_binding_session_id(&directory_session_id) {
            continue;
        }
        let Ok(results) = fs::read_dir(session.path()) else {
            continue;
        };
        for result in results.flatten() {
            if scanned_results >= MAX_BINDING_RESULTS || std::time::Instant::now() >= deadline {
                return HashMap::new();
            }
            let name = result.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("prompt-receipt-") || !name.ends_with(".result") {
                continue;
            }
            scanned_results += 1;
            if !result.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let Ok(bytes) = read(&result.path()) else {
                continue;
            };
            let Ok(record) = serde_json::from_slice::<ResultRecord>(&bytes) else {
                continue;
            };
            let Some(turn_id) = record
                .history_turn_id
                .filter(|id| valid_history_turn_id(id))
            else {
                continue;
            };
            let Some(provider_session_id) = record
                .history_session_id
                .filter(|id| valid_provider_session_id(id))
            else {
                continue;
            };
            if record.receipt.outcome != super::Outcome::Submitted
                || !super::valid_request_id(&record.receipt.request_id)
                || !super::valid_incarnation(&record.receipt.session_incarnation)
                || !valid_binding_session_id(&record.receipt.session_id)
                || record.receipt.session_id != directory_session_id
            {
                continue;
            }
            let provider =
                if record.receipt.delivery_proof == Some(super::DeliveryProof::TranscriptMatch) {
                    "claude"
                } else {
                    "codex"
                };
            let conversation = format!("{provider}:{provider_session_id}");
            let ambiguity_key = (conversation.clone(), turn_id.clone());
            if ambiguous.contains(&ambiguity_key) {
                continue;
            }
            let binding = crate::provider_history::PromptRequestBinding {
                request_id: record.receipt.request_id,
                session_id: record.receipt.session_id,
                session_incarnation: record.receipt.session_incarnation,
            };
            let session_bindings = bindings.entry(conversation).or_default();
            if session_bindings.insert(turn_id.clone(), binding).is_some() {
                session_bindings.remove(&turn_id);
                ambiguous.insert(ambiguity_key);
            }
        }
    }
    bindings
}

fn valid_history_turn_id(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 256
        && !value.contains(['/', '\\'])
        && !value.contains("://")
}

fn valid_provider_session_id(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 256
        && !value.contains(['/', '\\'])
        && !value.contains("://")
}

fn valid_binding_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn digest(value: &impl Serialize) -> String {
    let bytes = Sha256::digest(serde_json::to_vec(value).expect("fixed serializable tuple"));
    let mut encoded = String::with_capacity(64);
    for byte in bytes {
        write!(&mut encoded, "{byte:02x}").expect("write to string");
    }
    encoded
}

pub(super) fn path(context: &CliContext, receipt: &Receipt) -> PathBuf {
    let key = digest(&(&receipt.session_incarnation, &receipt.request_id));
    session_dir(context, &receipt.session_id).join(format!("prompt-receipt-{key}.json"))
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut bytes = Vec::new();
    file.take(16 * 1024).read_to_end(&mut bytes)?;
    Ok(bytes)
}

// The claim inode is immutable. A live original attempt or a recovery owns
// the lease until it publishes, and a process exit releases the kernel lock.
pub(super) fn try_lease(context: &CliContext, receipt: &Receipt) -> Result<Option<File>, CliError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path(context, receipt))
        .map_err(persist_error)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(persist_error(error)),
    }
}

pub(super) fn consume_recovery(context: &CliContext, receipt: &Receipt) -> Result<bool, CliError> {
    persist_once(
        &path(context, receipt).with_extension("recovery-enter"),
        &true,
    )
}

pub(super) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&read(path).ok()?).ok()
}

pub(super) fn evidence_error() -> CliError {
    persist_error("invalid dispatch evidence")
}

fn persist_error(_: impl std::fmt::Display) -> CliError {
    CliError::runtime(
        "prompt-receipt-storage-unavailable",
        "prompt receipt storage is unavailable; do not replay an uncertain attempt",
        None,
    )
}

fn sync_parent(path: &Path) -> io::Result<()> {
    File::open(path.parent().expect("session directory"))?.sync_all()
}

pub(super) fn claim(
    context: &CliContext,
    receipt: Receipt,
    payload: &Payload,
) -> Result<ClaimResult, CliError> {
    let path = path(context, &receipt);
    let existing = || {
        // A partial claim from an interrupted writer remains unknown.
        if claim_payload(context, &receipt)
            .is_some_and(|claimed| claimed.replay_key() != payload.replay_key())
        {
            return Err(CliError::data(
                "request-id-conflict",
                "request_id was already used with another payload",
                None,
            ));
        }
        Ok(ClaimResult::Existing(
            lookup(context, &receipt)?.unwrap_or_else(|| ResultRecord::unknown(receipt.clone())),
        ))
    };
    match fs::symlink_metadata(&path) {
        Ok(_) => return existing(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(persist_error(error)),
    }

    let record = ClaimRecord {
        payload: payload.clone(),
        receipt: receipt.clone(),
    };
    let staged = stage_record(&path, &record)?;
    // The claim becomes visible at install. Lock the staged inode first so
    // settlement cannot take the lease before the original dispatch starts.
    staged.as_file().lock().map_err(persist_error)?;
    if let Some(lease) = install_record(&path, staged)? {
        Ok(ClaimResult::New(Claim {
            receipt,
            claude_command: payload.claude_command.is_some(),
            path,
            _lease: lease,
        }))
    } else {
        existing()
    }
}

pub(super) fn persist_once(path: &Path, record: &impl Serialize) -> Result<bool, CliError> {
    Ok(install_record(path, stage_record(path, record)?)?.is_some())
}

fn stage_record(path: &Path, record: &impl Serialize) -> Result<tempfile::NamedTempFile, CliError> {
    let bytes = serde_json::to_vec(record).map_err(persist_error)?;
    let mut staged = tempfile::NamedTempFile::new_in(path.parent().expect("private directory"))
        .map_err(persist_error)?;
    staged
        .write_all(&bytes)
        .and_then(|()| staged.as_file().sync_all())
        .map_err(persist_error)?;
    Ok(staged)
}

fn install_record(path: &Path, staged: tempfile::NamedTempFile) -> Result<Option<File>, CliError> {
    match staged.persist_noclobber(path) {
        Ok(file) => sync_parent(path)
            .map(|()| Some(file))
            .map_err(persist_error),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(persist_error(error)),
    }
}

pub(super) fn lookup(
    context: &CliContext,
    receipt: &Receipt,
) -> Result<Option<ResultRecord>, CliError> {
    let claim_path = path(context, receipt);
    // Check the claim even if it is partial. Only absence proves not-found.
    match fs::symlink_metadata(&claim_path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(persist_error(error)),
    }
    // A published result wins; a live waiting marker means nothing was pasted yet.
    let result = lookup_finished(context, receipt).unwrap_or_else(|| {
        if super::waiting::active(context, receipt) {
            ResultRecord::pending(receipt.clone())
        } else {
            ResultRecord::unknown(receipt.clone())
        }
    });
    Ok(Some(result))
}

/// The published terminal result for this receipt, if any.
pub(super) fn lookup_finished(context: &CliContext, receipt: &Receipt) -> Option<ResultRecord> {
    read_result(&path(context, receipt).with_extension("result"), receipt)
}

fn read_result(path: &Path, receipt: &Receipt) -> Option<ResultRecord> {
    read_json::<ResultRecord>(path).filter(|result| {
        result.receipt.request_id == receipt.request_id
            && result.receipt.session_id == receipt.session_id
            && result.receipt.session_incarnation == receipt.session_incarnation
    })
}

/// The receipt recorded by a durable claim file.
pub(super) fn claimed_receipt(claim_path: &Path) -> Option<Receipt> {
    read(claim_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ClaimRecord>(&bytes).ok())
        .map(|claim| claim.receipt)
}

pub(super) fn finish(claim: Claim, result: &ResultRecord) -> Result<ResultRecord, CliError> {
    finish_at(&claim.path, result)
}

pub(super) fn finish_at(
    claim_path: &Path,
    result: &ResultRecord,
) -> Result<ResultRecord, CliError> {
    let destination = claim_path.with_extension("result");
    let writer = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(claim_path.with_extension("result-lock"))
        .map_err(persist_error)?;
    writer.lock().map_err(persist_error)?;
    if let Some(current) = read_result(&destination, &result.receipt)
        && matches!(
            current.receipt.outcome,
            super::Outcome::Submitted | super::Outcome::CommandDispatched | super::Outcome::Refused
        )
    {
        return Ok(current);
    }
    let temporary = claim_path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let write = || -> io::Result<()> {
        if result.receipt.outcome == super::Outcome::Refused
            && result
                .receipt
                .composer_cleanup
                .as_ref()
                .is_some_and(|cleanup| !cleanup.restored())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "refused prompt has unresolved composer cleanup",
            ));
        }
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(result)?)?;
        file.sync_all()?;
        fs::rename(&temporary, &destination)?;
        sync_parent(&destination)
    };
    let published = write().map_err(persist_error);
    let _ = fs::remove_file(&temporary);
    published.map(|()| result.clone())
}

pub(super) fn confirmation_is_current(context: &CliContext, result: &ResultRecord) -> bool {
    let Some(proof) = result.native_confirmation.as_ref() else {
        return false;
    };
    claim_payload(context, &result.receipt)
        .is_some_and(|claim| claim.fingerprint == proof.fingerprint)
        && lookup(context, &result.receipt)
            .ok()
            .flatten()
            .is_some_and(|current| {
                current.receipt.outcome == super::Outcome::Unknown
                    && current.native_confirmation.as_ref() == Some(proof)
            })
}

pub(super) fn publish_confirmed(
    context: &CliContext,
    result: &ResultRecord,
) -> Result<Option<ResultRecord>, CliError> {
    if !confirmation_is_current(context, result) {
        return Ok(None);
    }
    let proof = result.native_confirmation.as_ref();
    publish(
        context,
        result,
        proof.map(|proof| proof.turn_id.clone()),
        proof.and_then(|proof| proof.history_session_id.clone()),
        super::DeliveryProof::NativeAck,
    )
    .map(Some)
}

/// Resolve an unknown agy result whose whole user turn reached its transcript.
/// Only a result that is still unknown and holds the same baseline resolves.
pub(super) fn publish_confirmed_by_history(
    context: &CliContext,
    result: &ResultRecord,
) -> Result<Option<ResultRecord>, CliError> {
    let unresolved = lookup(context, &result.receipt)?.is_some_and(|current| {
        current.receipt.outcome == super::Outcome::Unknown
            && current.agy_baseline.is_some()
            && current.agy_baseline == result.agy_baseline
    });
    if !unresolved {
        return Ok(None);
    }
    publish(
        context,
        result,
        None,
        None,
        super::DeliveryProof::TranscriptMatch,
    )
    .map(Some)
}

/// The exact payload identity recorded by the durable claim for this receipt.
pub(super) fn claim_payload(context: &CliContext, receipt: &Receipt) -> Option<Payload> {
    let claim = read(&path(context, receipt))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ClaimRecord>(&bytes).ok())?;
    (claim.receipt.request_id == receipt.request_id
        && claim.receipt.session_id == receipt.session_id
        && claim.receipt.session_incarnation == receipt.session_incarnation)
        .then_some(claim.payload)
}

/// Resolve an unknown result whose acknowledgement was lost, after its own
/// client message id was found in provider history. Only a result that is
/// still unknown and holds no private proof can be resolved this way.
pub(super) fn publish_confirmed_by_client_id(
    context: &CliContext,
    result: &ResultRecord,
    history_turn_id: String,
    history_session_id: Option<String>,
) -> Result<Option<ResultRecord>, CliError> {
    let unresolved = lookup(context, &result.receipt)?.is_some_and(|current| {
        current.receipt.outcome == super::Outcome::Unknown && current.native_confirmation.is_none()
    });
    if !unresolved {
        return Ok(None);
    }
    publish(
        context,
        result,
        Some(history_turn_id),
        history_session_id,
        super::DeliveryProof::NativeAck,
    )
    .map(Some)
}

pub(super) fn publish(
    context: &CliContext,
    result: &ResultRecord,
    history_turn_id: Option<String>,
    history_session_id: Option<String>,
    proof: super::DeliveryProof,
) -> Result<ResultRecord, CliError> {
    let mut confirmed = result.clone();
    confirmed.receipt.delivery_proof = Some(proof);
    confirmed.agy_baseline = None;
    confirmed.receipt.outcome = super::Outcome::Submitted;
    confirmed.receipt.code = None;
    confirmed.receipt.delivery_kind =
        claim_payload(context, &result.receipt).and_then(|claim| claim.delivery_kind());
    confirmed.receipt.confirmation_diagnostic = None;
    confirmed.receipt.composer_cleanup = None;
    confirmed.receipt.observation = None;
    confirmed.receipt.native_idle_reason = None;
    confirmed.status = 200;
    confirmed.queued = proof == super::DeliveryProof::QueueSighting;
    confirmed.history_turn_id = history_turn_id;
    confirmed.history_session_id = history_session_id;
    confirmed.native_confirmation = None;
    finish_at(&path(context, &confirmed.receipt), &confirmed)
}

#[cfg(test)]
mod tests;
