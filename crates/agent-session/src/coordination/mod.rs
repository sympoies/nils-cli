pub(crate) mod advisory;
pub(crate) mod audit;
pub(crate) mod auth_effects;
pub(crate) mod broker;
mod broker_proof;
mod capability;
pub(crate) mod companion;
pub(crate) use capability::authenticate_token;
pub mod claims;
pub(crate) mod console_resume_move;
pub(crate) mod console_start;
pub mod context;
pub(crate) mod delegation;
pub(crate) mod deleted_codex;
mod forwarding;
pub(crate) mod handover;
mod heartbeat_state;
mod lock_holder;
#[cfg(any(test, not(target_os = "linux")))]
pub(crate) use lock_holder::process_start;
pub mod mailbox;
mod mailbox_admission;
mod mailbox_quota;
mod mailbox_sender_relation;
mod mailbox_transfer;
mod mailbox_wait;
mod notice_delay;
mod notification;
mod publication;
mod quiescence_attempt;
mod retired_shape;
pub(crate) mod wake_deferral;
pub(crate) use quiescence_attempt::NOTIFICATION_NOT_QUIESCENT_CODE;
mod notification_policy;
mod private_file;
pub(crate) mod read_events;
pub(crate) mod resume_preflight;
pub use notification::NotificationProjection;
pub mod readiness;
mod receipt_compaction;
mod receipt_retention;
mod registry_read;
mod registry_tmp_cleanup;
pub(crate) mod remote_exclusion;
pub(crate) mod resume_link;
pub use readiness::checkpoint_path_for_state;
pub(crate) mod remote;
mod remote_peer_exclusions;
pub(crate) mod retirement;
pub(crate) mod server;
pub(crate) mod service;
pub(crate) mod service_mailbox;
mod service_mailbox_commands;
pub(crate) mod service_reply;
#[cfg(test)]
mod test_clock;
pub(crate) mod unread;

pub(crate) use broker::run_broker;
pub(crate) use notification::NotificationCandidate;
pub(crate) use notification::expire_attempt as expire_notification_attempt;
pub(crate) use notification::reconcile_submitted as reconcile_notification_submitted;
pub(crate) use notification::unresolved_attempts as unresolved_notification_attempts;
pub(crate) use notification::{NotificationOutcome, notification_outcome};
use private_file::{open_private_file, read_opened_private_file};
pub(crate) use private_file::{read_private_file, read_private_text};

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(test)]
use std::{thread, time::Instant};

use jiff::Timestamp;
use nils_common::fs::SECRET_FILE_MODE;
#[cfg(test)]
use nils_common::fs::write_atomic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::cli::{self, MessageCommand, WorkContextCommand};
use crate::{
    CliContext, CliError, SessionRecord, load_session_record, render_error, render_single_success,
    session_dir,
};

const REGISTRY_VERSION: &str = "agent-session.coordination-registry.v1";
const SUPPRESSION_REGISTRY_VERSION: &str = "agent-session.coordination-registry.v3";
const REGISTRY_FILE: &str = "registry.json";
const REGISTRY_LOCK: &str = "registry.lock";
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);
/// `message reminder` runs inside a hook child deadline (5 s). It takes the
/// registry once with this shorter wait, so authentication, the claim, and
/// the save finish well inside that deadline or give up unclaimed.
const REMINDER_LOCK_TIMEOUT: Duration = Duration::from_secs(1);
// Single source of truth lives in nils-common; keep the projection reader and
// this read/write path on the same whole-registry cap.
const MAX_REGISTRY_BYTES: u64 = nils_common::coordination_projection::MAX_REGISTRY_BYTES;
const RECEIPT_TTL_SECS: i64 = 24 * 60 * 60;
// Idempotency receipts are bounded on two axes, and both are load-bearing.
//
// The count quotas cap how many receipts a principal and the registry may
// retain. They say nothing about size: an outcome is an arbitrary JSON value,
// so a principal holding far fewer than `MAX_RECEIPTS_PER_PRINCIPAL` receipts
// can still retain orders of magnitude more memory and disk than the count
// suggests. `MAX_RECEIPT_BYTES_PER_PRINCIPAL` is the missing axis: the sum of
// each principal's serialized receipts, recomputed from the registry rather
// than cached, so a reloaded registry enforces the same bound.
//
// At the limit `store_receipt` first evicts the principal's oldest finished
// receipts (see `receipt_retention`), then rejects. Receipts of unread, read,
// or non-message work are never evicted: dropping one would let a later replay
// of that key read as a fresh request, which is exactly the idempotency
// guarantee these receipts exist to provide.
//
// All three values are normative and restated in `Idempotency` in
// docs/specs/session-coordination-v1.md; change them together.
pub(crate) const MAX_RECEIPTS_PER_PRINCIPAL: usize = 4_096;
const MAX_RECEIPTS_GLOBAL: usize = 32_768;
const MAX_RECEIPT_BYTES_PER_PRINCIPAL: u64 = 4 * 1024 * 1024;
const TERMINAL_RETENTION_SECS: i64 = 5 * 60;
const ACKNOWLEDGED_MESSAGE_RETENTION_SECS: i64 = 24 * 60 * 60;
pub(crate) const CAPABILITY_ENV: &str = "AGENT_SESSION_CAPABILITY_FILE";
pub const CHECKPOINT_ENV: &str = "AGENT_SESSION_CHECKPOINT_FILE";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Registry {
    schema_version: String,
    fingerprint_epoch: u64,
    fingerprint_key: String,
    brokers: BTreeMap<String, BrokerRecord>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    deleted_codex: BTreeMap<String, deleted_codex::Entry>,
    delegations: BTreeMap<String, delegation::Record>,
    delegation_audit: Vec<delegation::Audit>,
    claims: Vec<context::WorkContextRecord>,
    operations: Vec<claims::OperationLease>,
    completion_events: Vec<claims::CompletionEvent>,
    messages: Vec<mailbox::StoredMessage>,
    quota_rejections: Vec<mailbox_quota::Rejection>,
    cursors: BTreeMap<String, mailbox::InboxCursor>,
    receipts: BTreeMap<String, IdempotencyReceipt>,
    receipt_evictions: BTreeMap<String, receipt_retention::ReceiptEviction>,
    receipt_fences: BTreeMap<String, receipt_compaction::ReceiptFence>,
    exclusion_coverage: Option<remote_exclusion::Coverage>,
    notifications: BTreeMap<String, notification::NotificationReceipt>,
    wake_deferrals: Vec<wake_deferral::WakeDeferral>,
    advisory_acknowledgements: BTreeMap<String, advisory::AdvisoryAcknowledgement>,
    advisory_observations: BTreeMap<String, advisory::AdvisoryObservation>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct BrokerRecord {
    pub session_id: String,
    pub incarnation: String,
    #[serde(default)]
    pub coordination_mode: crate::cli::CoordinationMode,
    pub capability_digest: String,
    pub generation: u64,
    pub state: String,
    pub heartbeat_at: String,
    pub heartbeat_epoch: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_identity: Option<Value>,
    #[serde(default)]
    pub runtime_identity_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_since_epoch: Option<i64>,
    /// Release that created this broker record.
    ///
    /// A live upgrade can leave a consumer reading state an older producer wrote
    /// (`sympoies/nils-cli#1409`). Publishing the producing release is what lets
    /// the consumer classify that as recoverable version drift instead of
    /// reporting corruption. Absent on a record written before this field
    /// existed, which is compatibility state rather than drift.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_version: Option<String>,
    /// How this broker replaced the one before it. A release that does not
    /// know the field drops it, which later reads as a gap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_evidence: Option<resume_link::BrokerLink>,
}

/// Release published into broker records created by this binary.
pub(crate) fn broker_binary_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct IdempotencyReceipt {
    principal: String,
    incarnation: String,
    operation: String,
    digest: String,
    outcome: Value,
    expires_at_epoch: i64,
}

pub(crate) struct LockedRegistry {
    _lock: File,
    holder: Option<lock_holder::PublishedHolder>,
    stamp_refresh: Option<heartbeat_state::StampRefresh>,
    path: PathBuf,
    pub registry: Registry,
    admitted: usize,
}

impl Drop for LockedRegistry {
    fn drop(&mut self) {
        // Retire the descriptor while still holding the lock, so a successor's
        // descriptor is never removed.
        drop(self.holder.take());
        // SAFETY: the descriptor remains owned by `_lock` for this call.
        unsafe {
            #[cfg(test)]
            lock_holder_tests::observe_before_unlock();
            libc::flock(self._lock.as_raw_fd(), libc::LOCK_UN);
        }
        if let Some(refresh) = self.stamp_refresh.take() {
            let _ = refresh.publish(&self.path, &self._lock);
        }
    }
}

impl LockedRegistry {
    pub fn save(&mut self) -> Result<(), CliError> {
        if self.registry.schema_version.is_empty() {
            self.registry.schema_version = REGISTRY_VERSION.to_string();
        }
        retired_shape::require_supported(&self.registry.schema_version)?;
        // Preserve every admitted compatibility fence, including worker state.
        delegation::fence_registry(&mut self.registry);
        // Stamp publication as the commit begins, under the lock and after
        // every admission step (sympoies/nils-cli#4863).
        self.stamp_admitted();
        let mut bytes = serde_json::to_vec(&self.registry).map_err(|_| store_corrupt())?;
        if bytes.len() as u64 > MAX_REGISTRY_BYTES && resume_link::drop_links(&mut self.registry) {
            bytes = serde_json::to_vec(&self.registry).map_err(|_| store_corrupt())?;
        }
        if bytes.len() as u64 > MAX_REGISTRY_BYTES {
            return Err(quota_exceeded(
                "coordination registry byte limit exceeded",
                "registry-bytes",
                bytes.len(),
                MAX_REGISTRY_BYTES as usize,
            ));
        }
        self.stamp_refresh = heartbeat_state::persist(&self.path, &self.registry, &bytes)?;
        // The exclusive lock is held, so no live writer owns an old temp file.
        registry_tmp_cleanup::remove_stale(&self.path);
        Ok(())
    }
}

pub(crate) fn run_work_context(context: &CliContext, args: cli::WorkContextArgs) -> i32 {
    let (command, format, result) = match args.command {
        WorkContextCommand::Status(args) => (
            "work-context-status",
            args.format,
            advisory::status(context, args),
        ),
        WorkContextCommand::Set(args) => (
            "work-context-set",
            args.format,
            advisory::set(context, args),
        ),
        WorkContextCommand::Clear(args) => (
            "work-context-clear",
            args.format,
            advisory::clear(context, args),
        ),
        WorkContextCommand::Advise(args) => (
            "work-context-advise",
            args.format,
            advisory::advise(context, args),
        ),
        WorkContextCommand::Acknowledge(args) => (
            "work-context-acknowledge",
            args.format,
            advisory::acknowledge(context, args),
        ),
        WorkContextCommand::Claim(args) => (
            "work-context-claim",
            args.format,
            claims::claim(context, args),
        ),
        WorkContextCommand::Show(args) => (
            "work-context-show",
            args.format,
            claims::show(context, args),
        ),
        WorkContextCommand::Check(args) => (
            "work-context-check",
            args.format,
            claims::check(context, args),
        ),
        WorkContextCommand::Renew(args) => (
            "work-context-renew",
            args.format,
            claims::renew(context, args),
        ),
        WorkContextCommand::Release(args) => (
            "work-context-release",
            args.format,
            claims::release(context, args),
        ),
        WorkContextCommand::Admit(args) => (
            "work-context-admit",
            args.format,
            claims::admit(context, args),
        ),
        WorkContextCommand::Complete(args) => (
            "work-context-complete",
            args.format,
            claims::complete(context, args),
        ),
        WorkContextCommand::Reconcile(args) => (
            "work-context-reconcile",
            args.format,
            claims::reconcile(context, args),
        ),
    };
    render_coordination(command, format, result)
}

pub(crate) fn run_message(context: &CliContext, args: cli::MessageArgs) -> i32 {
    let (command, format, result) = match args.command {
        MessageCommand::Audit(args) => ("message-audit", args.format, audit::cli(context, args)),
        MessageCommand::Peers(args) => (
            "message-peers",
            args.format,
            remote::cli_peers(context, args),
        ),
        MessageCommand::DeferWake(args) => (
            "message-defer-wake",
            args.format,
            wake_deferral::command(context, args),
        ),
        MessageCommand::Delivery(args) => (
            "message-delivery",
            args.format,
            remote::cli_delivery(context, args),
        ),
        MessageCommand::ServiceSend(args) => (
            "message-service-send",
            args.format,
            service::cli_send(context, args).map_err(service::recovery),
        ),
        MessageCommand::ServiceInbox(args) => {
            return service_mailbox_commands::inbox(context, args);
        }
        MessageCommand::ServiceShow(args) => return service_mailbox_commands::show(context, args),
        MessageCommand::ServiceAck(args) => return service_mailbox_commands::ack(context, args),
        MessageCommand::SendCompanion(args) => return companion::run(context, args),
        MessageCommand::Send(args) => ("message-send", args.format, mailbox::send(context, args)),
        MessageCommand::Forward(args) => (
            "message-forward",
            args.format,
            mailbox::forward(context, args),
        ),
        MessageCommand::Transfer(args) => return mailbox_transfer::run(context, args),
        MessageCommand::Inbox(args) => {
            ("message-inbox", args.format, mailbox::inbox(context, args))
        }
        MessageCommand::Show(args) => (
            "message-show",
            args.format,
            read_events::show(context, args),
        ),
        MessageCommand::Ack(args) => ("message-ack", args.format, read_events::ack(context, args)),
        MessageCommand::Reply(args) => {
            ("message-reply", args.format, mailbox::reply(context, args))
        }
        MessageCommand::Wait(args) => ("message-wait", args.format, mailbox::wait(context, args)),
        MessageCommand::Reminder(args) => (
            "message-reminder",
            args.format,
            mailbox::reminder(context, args),
        ),
    };
    render_coordination(command, format, result)
}

pub fn session_has_active_claim_or_operation(
    context: &CliContext,
    session_id: &str,
    incarnation: &str,
) -> Result<(bool, bool), CliError> {
    let locked = lock_registry(context)?;
    let active_claim_ids = locked
        .registry
        .claims
        .iter()
        .filter(|claim| {
            claim.session_id == session_id
                && claim.session_incarnation == incarnation
                && claim.state == "active"
        })
        .map(|claim| claim.claim_id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let has_operation = locked.registry.operations.iter().any(|operation| {
        active_claim_ids.contains(operation.claim_id.as_str())
            && matches!(
                operation.state.as_str(),
                "active" | "completing" | "reconcile_pending"
            )
    });
    Ok((!active_claim_ids.is_empty(), has_operation))
}

pub struct SessionQuiescenceGuard {
    _locked: LockedRegistry,
    session_id: String,
    incarnation: String,
    pub broker_present: bool,
    pub broker_identity_matched: bool,
    pub broker_authoritative: bool,
    pub broker_generation: Option<u64>,
    pub broker_runtime_identity_digest: Option<String>,
    pub broker_lost_since_epoch: Option<i64>,
    pub active_claim: bool,
    pub claim_id: Option<String>,
    pub claim_revision: Option<u64>,
    pub claim_expires_at: Option<String>,
    pub claim_expires_at_epoch: Option<i64>,
    pub active_operation: bool,
    pub uncertain_operation: bool,
    /// The exact session incarnation's oldest nonterminal operation lease, if
    /// any. It carries selectors only, never the execution token digest.
    pub operation: Option<OperationLeaseSummary>,
}

/// Public selectors of one nonterminal operation lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OperationLeaseSummary {
    pub lease_id: String,
    pub revision: u64,
    pub state: String,
    pub expires_at_epoch: i64,
}

impl SessionQuiescenceGuard {
    /// The exact recipient incarnation's notification receipt, projected from
    /// the same locked registry snapshot as the quiescence facts.
    pub fn notification_projection(&mut self) -> Option<NotificationProjection> {
        notification::projection_for(
            &mut self._locked.registry,
            &self.session_id,
            &self.incarnation,
            false,
        )
    }
}

pub fn lock_session_quiescence(
    context: &CliContext,
    session_id: &str,
    incarnation: &str,
) -> Result<SessionQuiescenceGuard, CliError> {
    lock_session_quiescence_with_maintenance(
        context,
        session_id,
        incarnation,
        RegistryMaintenance::Full,
    )
}

pub(crate) fn lock_session_quiescence_observational(
    context: &CliContext,
    session_id: &str,
    incarnation: &str,
) -> Result<SessionQuiescenceGuard, CliError> {
    lock_session_quiescence_with_maintenance(
        context,
        session_id,
        incarnation,
        RegistryMaintenance::Observational,
    )
}

fn lock_session_quiescence_with_maintenance(
    context: &CliContext,
    session_id: &str,
    incarnation: &str,
    maintenance: RegistryMaintenance,
) -> Result<SessionQuiescenceGuard, CliError> {
    let locked = lock_registry_with_maintenance(context, maintenance)?;
    let now = now_epoch();
    let broker = locked.registry.brokers.get(session_id);
    let broker_present = broker.is_some();
    let broker_identity_matched = broker.is_some_and(|broker| broker.incarnation == incarnation);
    let broker_authoritative = broker.is_some_and(|broker| {
        broker.incarnation == incarnation
            && broker.state == "ready"
            && broker::capability_available(
                context,
                session_id,
                incarnation,
                &broker.capability_digest,
            )
            && broker::heartbeat_fresh(context, session_id, incarnation, broker.heartbeat_epoch)
    });
    let broker_generation = broker.map(|broker| broker.generation);
    let broker_runtime_identity_digest =
        broker.map(|broker| broker.runtime_identity_digest.clone());
    let broker_lost_since_epoch = broker.and_then(|broker| broker.lost_since_epoch);
    let active_claim_record = locked.registry.claims.iter().find(|claim| {
        claim.session_id == session_id
            && claim.session_incarnation == incarnation
            && claim.state == "active"
    });
    let active_claim = active_claim_record.is_some_and(|claim| claim.expires_at_epoch > now);
    let claim_id = active_claim_record.map(|claim| claim.claim_id.clone());
    let claim_revision = active_claim_record.map(|claim| claim.revision);
    let claim_expires_at = active_claim_record.map(|claim| claim.expires_at.clone());
    let claim_expires_at_epoch = active_claim_record.map(|claim| claim.expires_at_epoch);
    let active_operation = locked.registry.operations.iter().any(|operation| {
        operation.session_id == session_id
            && operation.session_incarnation == incarnation
            && operation.state == "active"
    });
    let uncertain_operation = locked.registry.operations.iter().any(|operation| {
        operation.session_id == session_id
            && operation.session_incarnation == incarnation
            && !matches!(
                operation.state.as_str(),
                "active" | "completed" | "failed" | "abandoned"
            )
    });
    let operation = locked
        .registry
        .operations
        .iter()
        .find(|operation| {
            operation.session_id == session_id
                && operation.session_incarnation == incarnation
                && !matches!(
                    operation.state.as_str(),
                    "completed" | "failed" | "abandoned" | "expired"
                )
        })
        .map(|operation| OperationLeaseSummary {
            lease_id: operation.lease_id.clone(),
            revision: operation.revision,
            state: operation.state.clone(),
            expires_at_epoch: operation.expires_at_epoch,
        });
    Ok(SessionQuiescenceGuard {
        _locked: locked,
        session_id: session_id.to_string(),
        incarnation: incarnation.to_string(),
        operation,
        broker_present,
        broker_identity_matched,
        broker_authoritative,
        broker_generation,
        broker_runtime_identity_digest,
        broker_lost_since_epoch,
        active_claim,
        claim_id,
        claim_revision,
        claim_expires_at,
        claim_expires_at_epoch,
        active_operation,
        uncertain_operation,
    })
}

fn render_coordination(
    command: &'static str,
    format: nils_common::cli_contract::OutputFormat,
    result: Result<Value, CliError>,
) -> i32 {
    match result {
        Ok(value) => render_single_success(command, format, &value, render_value_text),
        Err(error) => render_error(command, format, error),
    }
}

fn render_value_text(value: &Value) -> String {
    if value["schema_version"] == "agent-session.remote-peers.v1"
        && let Some(excluded) = value["excluded"].as_array().filter(|rows| !rows.is_empty())
    {
        return remote_peer_exclusions::render_text(value, excluded);
    }
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string()) + "\n"
}

pub fn provision(context: &CliContext, record: &SessionRecord) -> Result<PathBuf, CliError> {
    let capability = broker::provision(context, record)?;
    crate::resume_session::evidence::created(context, record);
    Ok(capability)
}

pub(crate) use broker::{PreviousRuntimeEvidence, capture_stopped_runtime};

pub(crate) fn provision_with_previous(
    context: &CliContext,
    record: &SessionRecord,
    previous: &PreviousRuntimeEvidence,
) -> Result<PathBuf, CliError> {
    let capability = broker::provision_with_previous(context, record, Some(previous))?;
    crate::resume_session::evidence::reached(
        crate::resume_session::evidence::Boundary::BrokerCommitted,
    );
    Ok(capability)
}

pub(crate) fn prepare(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    broker::prepare(context, record)
}

#[cfg(target_os = "linux")]
pub(crate) fn prepare_in_dir(session_dir: &Path, _record: &SessionRecord) -> Result<(), CliError> {
    broker::prepare_in_dir(session_dir)
}

pub(crate) fn activate_ready(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    broker::activate_ready(context, record)
}

pub(crate) fn ensure_ready(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    broker::ensure_ready(context, record)
}

pub(crate) fn revoke(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    broker::revoke(context, record)
}

pub(crate) fn retire_after_verified_stop(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
) -> Result<(), CliError> {
    broker::retire_after_verified_stop(context, record, tmux_bin)
}

pub(crate) fn forget_revoked_failed_launch(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), CliError> {
    broker::forget_revoked_failed_launch(context, record)
}

pub(crate) fn pending_notifications(
    context: &CliContext,
) -> Result<Vec<NotificationCandidate>, CliError> {
    notification::pending(context)
}

#[cfg(test)]
pub(crate) fn unresolved_notifications(
    context: &CliContext,
) -> Result<Vec<NotificationCandidate>, CliError> {
    notification::unresolved(context)
}

// Shared private-file and bounded flock rules without loading any registry.
pub(crate) fn lock_private_store(context: &CliContext, name: &str) -> Result<File, CliError> {
    lock_private_store_within(context, name, LOCK_TIMEOUT)
}

fn lock_private_store_within(
    context: &CliContext,
    name: &str,
    timeout: Duration,
) -> Result<File, CliError> {
    let lock_path = coordination_root(context)?.join(name);
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(SECRET_FILE_MODE)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&lock_path)
        .map_err(|error| {
            if error.raw_os_error() == Some(libc::ELOOP) {
                store_untrusted()
            } else {
                store_unavailable()
            }
        })?;
    lock.set_permissions(fs::Permissions::from_mode(SECRET_FILE_MODE))
        .map_err(|_| store_unavailable())?;
    let lock_metadata = lock.metadata().map_err(|_| store_unavailable())?;
    if !lock_metadata.is_file()
        || lock_metadata.uid() != unsafe { libc::geteuid() }
        || lock_metadata.mode() & 0o077 != 0
        || lock_metadata.nlink() != 1
    {
        return Err(store_untrusted());
    }
    let started = crate::contention::Instant::now();
    let _wait = console_start::diagnostics::LockWait::new();
    loop {
        // SAFETY: flock is called with a valid, owned file descriptor.
        let result = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result == 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock && error.kind() != io::ErrorKind::Interrupted {
            return Err(store_unavailable());
        }
        if started.elapsed() >= timeout {
            return Err(CliError::runtime(
                "coordination-lock-timeout",
                "coordination registry lock could not be acquired",
                None,
            ));
        }
        crate::contention::sleep(
            Duration::from_millis(10).min(timeout.saturating_sub(started.elapsed())),
        );
    }
    Ok(lock)
}

#[cfg(test)]
pub(crate) fn begin_notification_attempt(
    context: &CliContext,
    candidate: &NotificationCandidate,
) -> Result<bool, CliError> {
    notification::begin_attempt(context, candidate)
}

pub(crate) fn ensure_notification_submission_not_in_progress(
    registry: &Registry,
    session_id: &str,
    incarnation: &str,
) -> Result<(), CliError> {
    if notification::submission_fences_session(registry, session_id, incarnation) {
        return Err(CliError::unavailable(
            "coordination-notification-submission-in-progress",
            "claim, operation, or session lifecycle admission is fenced during exact notification submission",
            Some(serde_json::json!({
                "retryable": true,
                "next_action": "wait-for-notification-outcome",
                "recovery": {
                    "kind": "notification-submission-wait",
                    "owner": "agent-session-serve",
                    "automatic": true
                }
            })),
        ));
    }
    Ok(())
}

pub(crate) fn ensure_no_clear_or_notification_submission_in_progress_for_session(
    context: &CliContext,
    session_id: &str,
    incarnation: &str,
) -> Result<(), CliError> {
    let locked = lock_registry_for_lifecycle(context)?;
    if crate::conversation::input_fenced(&crate::session_dir(context, session_id)) {
        return Err(CliError::runtime(
            "conversation-clear-in-progress",
            "the conversation clear owns session input",
            None,
        ));
    }
    ensure_notification_submission_not_in_progress(&locked.registry, session_id, incarnation)
}

pub(crate) fn mark_notification_submitted(
    context: &CliContext,
    candidate: &NotificationCandidate,
) -> Result<bool, CliError> {
    notification::mark_submitted(context, candidate)
}

pub(crate) fn mark_notification_known_failure(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    notification::mark_known_failure(context, candidate, reason, detail, retry_after_seconds)
}

pub(crate) fn mark_notification_unknown(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
) -> Result<bool, CliError> {
    notification::mark_unknown(context, candidate, reason)
}

pub(crate) use notification::mark_unknown_with_detail as mark_notification_unknown_with_detail;

pub(crate) fn mark_notification_undeliverable(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
) -> Result<bool, CliError> {
    notification::mark_undeliverable(context, candidate, reason)
}

pub(crate) fn defer_notification(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    notification::defer(context, candidate, reason, retry_after_seconds)
}

pub(crate) fn defer_notification_with_detail(
    context: &CliContext,
    candidate: &NotificationCandidate,
    reason: &str,
    detail: Option<&str>,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    notification::defer_with_detail(context, candidate, reason, detail, retry_after_seconds)
}

pub(crate) fn defer_notification_unbound_unobservable_composer(
    context: &CliContext,
    candidate: &NotificationCandidate,
    retry_after_seconds: i64,
) -> Result<bool, CliError> {
    notification::defer_unbound_unobservable_composer(context, candidate, retry_after_seconds)
}

pub(crate) const NOTIFICATION_REASON_HOOK_DELIVERED: &str = notification::REASON_HOOK_DELIVERED;

pub(crate) fn notification_prompt(candidate: &NotificationCandidate) -> String {
    candidate
        .prompt
        .clone()
        .unwrap_or_else(|| notification::fixed_prompt(&candidate.target_session_id))
}

pub(crate) fn coordination_dir(context: &CliContext, session_id: &str) -> PathBuf {
    session_dir(context, session_id).join("coordination")
}

pub fn capability_path(context: &CliContext, session_id: &str, incarnation: &str) -> PathBuf {
    capability_path_for_state(&context.state_dir, session_id, incarnation)
}

pub(crate) fn capability_path_for_state(
    state_dir: &Path,
    session_id: &str,
    incarnation: &str,
) -> PathBuf {
    state_dir
        .join("sessions")
        .join(session_id)
        .join("coordination")
        .join(format!(
            "capability-{}",
            digest_bytes(incarnation.as_bytes())
        ))
}

pub(crate) fn heartbeat_path(state_dir: &Path, session_id: &str) -> PathBuf {
    state_dir
        .join("sessions")
        .join(session_id)
        .join("coordination")
        .join("heartbeat")
}

fn authenticate_from_file(
    context: &CliContext,
    session_id: &str,
    capability_file: Option<&Path>,
) -> Result<(SessionRecord, String), CliError> {
    let token = capability_token_from_file(capability_file)?;
    authenticate_token(context, session_id, &token)
}

pub(crate) fn authenticate_recovery_from_file(
    context: &CliContext,
    session_id: &str,
    capability_file: Option<&Path>,
) -> Result<(SessionRecord, String), CliError> {
    let token = capability_token_from_file(capability_file)?;
    authenticate_recovery_token(context, session_id, &token)
}

pub(crate) fn capability_token_from_file(
    capability_file: Option<&Path>,
) -> Result<String, CliError> {
    let path = capability_file
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(CAPABILITY_ENV).map(PathBuf::from))
        .ok_or_else(|| capability::refusal("capability-file-missing"))?;
    let token = read_private_file(&path, 512)
        .map_err(|_| capability::refusal("capability-file-invalid"))?;
    let token =
        String::from_utf8(token).map_err(|_| capability::refusal("capability-file-invalid"))?;
    Ok(token.trim().to_string())
}

pub fn authenticate_any_from_file(
    context: &CliContext,
    capability_file: Option<&Path>,
) -> Result<(SessionRecord, String), CliError> {
    let (record, incarnation) = authenticate_any_from_file_with_maintenance(
        context,
        capability_file,
        RegistryMaintenance::Full,
    )?;
    Ok((record, incarnation))
}

fn authenticate_any_from_file_with_maintenance(
    context: &CliContext,
    capability_file: Option<&Path>,
    maintenance: RegistryMaintenance,
) -> Result<(SessionRecord, String), CliError> {
    let path = capability_file
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(CAPABILITY_ENV).map(PathBuf::from))
        .ok_or_else(unauthorized)?;
    let token = read_private_file(&path, 512).map_err(|_| unauthorized())?;
    let token = String::from_utf8(token).map_err(|_| unauthorized())?;
    let token = token.trim();
    if token.len() < 32 || token.len() > 256 || !token.is_ascii() {
        return Err(unauthorized());
    }
    let digest = digest_bytes(token.as_bytes());
    let locked = lock_registry_with_maintenance(context, maintenance)?;
    let mut matches = locked.registry.brokers.values().filter(|broker| {
        broker.state == "ready"
            && digest_eq(&broker.capability_digest, &digest)
            && broker::capability_available(
                context,
                &broker.session_id,
                &broker.incarnation,
                &broker.capability_digest,
            )
            && broker::heartbeat_fresh(
                context,
                &broker.session_id,
                &broker.incarnation,
                broker.heartbeat_epoch,
            )
    });
    let broker = matches.next().cloned().ok_or_else(unauthorized)?;
    if matches.next().is_some() {
        return Err(unauthorized());
    }
    drop(locked);
    let record = load_session_record(context, &broker.session_id).map_err(|_| unauthorized())?;
    if incarnation(&record)? != broker.incarnation {
        return Err(unauthorized());
    }
    Ok((record, broker.incarnation))
}

pub(crate) fn authenticate_token_observational(
    context: &CliContext,
    session_id: &str,
    token: &str,
) -> Result<(SessionRecord, String), CliError> {
    if token.len() < 32 || token.len() > 256 || !token.is_ascii() {
        return Err(capability::refusal("capability-file-invalid"));
    }
    let record = load_session_record(context, session_id).map_err(|_| unauthorized())?;
    let incarnation = incarnation(&record)?;
    let locked = lock_registry_observational(context)?;
    verify_capability_token(context, &locked.registry, &record, &incarnation, token)?;
    Ok((record, incarnation))
}

/// Authenticate the recipient of `message reminder` under one registry
/// acquisition bounded by [`REMINDER_LOCK_TIMEOUT`], returning that lock.
pub(crate) fn authenticate_reminder_from_file(
    context: &CliContext,
    session_id: &str,
    capability_file: Option<&Path>,
) -> Result<(SessionRecord, String, LockedRegistry), CliError> {
    let token = capability_token_from_file(capability_file)?;
    if token.len() < 32 || token.len() > 256 || !token.is_ascii() {
        return Err(unauthorized());
    }
    let record = load_session_record(context, session_id).map_err(|_| unauthorized())?;
    let incarnation = incarnation(&record)?;
    let locked = lock_registry_within(
        context,
        RegistryMaintenance::Full,
        lock_holder::HolderClass::Reminder,
        REMINDER_LOCK_TIMEOUT,
    )?;
    verify_capability_token(context, &locked.registry, &record, &incarnation, &token)?;
    Ok((record, incarnation, locked))
}

fn verify_capability_token(
    context: &CliContext,
    registry: &Registry,
    record: &SessionRecord,
    incarnation: &str,
    token: &str,
) -> Result<(), CliError> {
    let broker = registry
        .brokers
        .get(&record.id)
        .ok_or_else(|| capability::refusal("broker-identity-unavailable"))?;
    // Verify the supplied secret before distinguishing broker/runtime fences.
    if !digest_eq(&broker.capability_digest, &digest_bytes(token.as_bytes())) {
        return Err(capability::refusal("capability-mismatch"));
    }
    if broker.incarnation != incarnation {
        return Err(capability::refusal("runtime-incarnation-mismatch"));
    }
    if broker.state != "ready" {
        return Err(capability::refusal("broker-not-ready"));
    }
    if !broker::capability_available(context, &record.id, incarnation, &broker.capability_digest) {
        return Err(capability::refusal("broker-capability-unavailable"));
    }
    if !broker::heartbeat_fresh(context, &record.id, incarnation, broker.heartbeat_epoch) {
        return Err(CliError::runtime(
            "coordination-broker-lost",
            "coordination broker heartbeat is stale",
            None,
        ));
    }
    Ok(())
}

pub(crate) fn authenticate_recovery_token(
    context: &CliContext,
    session_id: &str,
    token: &str,
) -> Result<(SessionRecord, String), CliError> {
    if token.len() < 32 || token.len() > 256 || !token.is_ascii() {
        return Err(unauthorized());
    }
    let record = load_session_record(context, session_id).map_err(|_| unauthorized())?;
    let incarnation = incarnation(&record)?;
    let generation = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.generation)
        .unwrap_or_default();
    let locked = lock_registry(context)?;
    let broker = locked
        .registry
        .brokers
        .get(&record.id)
        .ok_or_else(unauthorized)?;
    if !matches!(broker.state.as_str(), "ready" | "recovering")
        || broker.session_id != record.id
        || broker.incarnation != incarnation
        || broker.generation != generation
        || !digest_eq(&broker.capability_digest, &digest_bytes(token.as_bytes()))
        || !broker::capability_available(
            context,
            &record.id,
            &incarnation,
            &broker.capability_digest,
        )
    {
        return Err(unauthorized());
    }
    Ok((record, incarnation))
}

pub(crate) fn authenticate_any_token(
    context: &CliContext,
    token: &str,
) -> Result<(SessionRecord, String), CliError> {
    if token.len() < 32 || token.len() > 256 || !token.is_ascii() {
        return Err(unauthorized());
    }
    let digest = digest_bytes(token.as_bytes());
    let locked = lock_registry(context)?;
    let mut matches = locked.registry.brokers.values().filter(|broker| {
        broker.state == "ready"
            && digest_eq(&broker.capability_digest, &digest)
            && broker::capability_available(
                context,
                &broker.session_id,
                &broker.incarnation,
                &broker.capability_digest,
            )
            && broker::heartbeat_fresh(
                context,
                &broker.session_id,
                &broker.incarnation,
                broker.heartbeat_epoch,
            )
    });
    let broker = matches.next().cloned().ok_or_else(unauthorized)?;
    if matches.next().is_some() {
        return Err(unauthorized());
    }
    drop(locked);
    let record = load_session_record(context, &broker.session_id).map_err(|_| unauthorized())?;
    if incarnation(&record)? != broker.incarnation {
        return Err(unauthorized());
    }
    Ok((record, broker.incarnation))
}

pub(crate) fn revalidate_capability_file(
    context: &CliContext,
    registry: &Registry,
    record: &SessionRecord,
    expected_incarnation: &str,
    capability_file: &Path,
) -> Result<(), CliError> {
    let token = capability_token_from_file(Some(capability_file))?;
    verify_capability_token(context, registry, record, expected_incarnation, &token).map_err(
        |error| {
            if error.code() == "coordination-broker-lost" {
                // Preserve the existing revalidation error code and exit status.
                capability::refusal("broker-heartbeat-stale")
            } else {
                error
            }
        },
    )?;
    // A reply can reload a changed record; verify the current token first.
    if incarnation(record)? != expected_incarnation {
        return Err(capability::refusal("runtime-incarnation-mismatch"));
    }
    Ok(())
}

pub fn incarnation(record: &SessionRecord) -> Result<String, CliError> {
    record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            CliError::data(
                "session-incarnation-conflict",
                "session incarnation is unavailable",
                None,
            )
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegistryMaintenance {
    Full,
    Observational,
}

pub(crate) fn lock_registry(context: &CliContext) -> Result<LockedRegistry, CliError> {
    lock_registry_with_maintenance(context, RegistryMaintenance::Full)
}

pub(crate) fn lock_registry_for_lifecycle(
    context: &CliContext,
) -> Result<LockedRegistry, CliError> {
    crate::contention::retry(crate::contention::LIFECYCLE_WAIT, |remaining| {
        lock_registry_within(
            context,
            RegistryMaintenance::Full,
            lock_holder::HolderClass::Lifecycle,
            remaining.min(LOCK_TIMEOUT),
        )
    })
}

pub(crate) fn lock_registry_observational(
    context: &CliContext,
) -> Result<LockedRegistry, CliError> {
    lock_registry_with_maintenance(context, RegistryMaintenance::Observational)
}

// A stopped broker outlives its session only to answer late callers for the
// same incarnation. Once the session record is gone and the stop is this old,
// nothing can present that incarnation again, and the entry only adds to the
// registry every acquisition must parse (sympoies/nils-cli#1860).
const STOPPED_BROKER_RETENTION_SECS: i64 = 24 * 60 * 60;

fn prune_stale_stopped_brokers(context: &CliContext, registry: &mut Registry, now: i64) -> bool {
    let cutoff = now.saturating_sub(STOPPED_BROKER_RETENTION_SECS);
    let Registry {
        brokers,
        claims,
        operations,
        ..
    } = registry;
    let before = brokers.len();
    brokers.retain(|session_id, broker| {
        let prunable = broker.state == "stopped"
            && broker.capability_digest.is_empty()
            && broker.heartbeat_epoch <= cutoff
            && !claims.iter().any(|claim| {
                claim.session_id == *session_id
                    && claim.session_incarnation == broker.incarnation
                    && claim.state == "active"
            })
            && !operations.iter().any(|operation| {
                operation.session_id == *session_id
                    && operation.session_incarnation == broker.incarnation
                    && matches!(
                        operation.state.as_str(),
                        "active" | "completing" | "reconcile_pending"
                    )
            })
            && matches!(
                fs::symlink_metadata(crate::session_dir(context, session_id)),
                Err(error) if error.kind() == io::ErrorKind::NotFound
            );
        !prunable
    });
    brokers.len() != before
}

fn lock_registry_with_maintenance(
    context: &CliContext,
    maintenance: RegistryMaintenance,
) -> Result<LockedRegistry, CliError> {
    let class = match maintenance {
        RegistryMaintenance::Full => lock_holder::HolderClass::FullMaintenance,
        RegistryMaintenance::Observational => lock_holder::HolderClass::Observational,
    };
    lock_registry_within(context, maintenance, class, LOCK_TIMEOUT)
}

fn lock_registry_within(
    context: &CliContext,
    maintenance: RegistryMaintenance,
    class: lock_holder::HolderClass,
    timeout: Duration,
) -> Result<LockedRegistry, CliError> {
    let root = coordination_root(context)?;
    #[cfg(test)]
    let timeout = mailbox_wait_contention_tests::before_lock(timeout);
    let lock = lock_private_store_within(context, REGISTRY_LOCK, timeout).map_err(|error| {
        #[cfg(test)]
        mailbox_wait_contention_tests::lock_failed(&error);
        lock_holder::annotate_timeout(&root, error)
    })?;
    let holder = lock_holder::PublishedHolder::publish(&root, class);
    let path = root.join(REGISTRY_FILE);
    let now = now_epoch();
    let mut registry = if let Some(snapshot) = registry_read::load(&path)? {
        let mut registry = (*snapshot).clone();
        registry.exclusion_coverage.get_or_insert_with(|| {
            // Until a current writer saves coverage, use the last legacy write
            // as the cutover. Observational requests must not extend it.
            let last_write = path
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
                .unwrap_or(now);
            remote_exclusion::Coverage::legacy(last_write)
        });
        registry
    } else {
        Registry {
            schema_version: REGISTRY_VERSION.to_string(),
            exclusion_coverage: Some(remote_exclusion::Coverage::default()),
            ..Registry::default()
        }
    };
    wake_deferral::overlay(&root, &mut registry);
    let mut renewed = if maintenance == RegistryMaintenance::Full {
        notification::normalize_registry(&mut registry, now)
    } else {
        false
    };
    if class == lock_holder::HolderClass::Lifecycle {
        renewed |= notification::resolve_unavailable_attempts(context, &mut registry, now);
    }
    if maintenance == RegistryMaintenance::Full {
        let Registry {
            claims, brokers, ..
        } = &mut registry;
        for claim in claims {
            if claim.state != "active" || claim.expires_at_epoch > now.saturating_add(15 * 60) {
                continue;
            }
            let Some(broker) = brokers.get(&claim.session_id) else {
                continue;
            };
            if broker.incarnation != claim.session_incarnation || broker.state != "ready" {
                continue;
            }

            if load_session_record(context, &claim.session_id).is_err() {
                continue;
            }

            if broker::capability_available(
                context,
                &claim.session_id,
                &claim.session_incarnation,
                &broker.capability_digest,
            ) && broker::heartbeat_fresh(
                context,
                &claim.session_id,
                &claim.session_incarnation,
                broker.heartbeat_epoch,
            ) {
                claim.expires_at_epoch = now.saturating_add(30 * 60);
                claim.expires_at = timestamp(claim.expires_at_epoch);
                renewed = true;
            }
        }
    }
    if maintenance == RegistryMaintenance::Full {
        renewed |= mailbox::maintain_retention(&mut registry, now);
        renewed |= prune_stale_stopped_brokers(context, &mut registry, now);
        renewed |= deleted_codex::expire(&mut registry, now);
    }
    if maintenance == RegistryMaintenance::Full {
        let operation_snapshots: Vec<_> = registry
            .operations
            .iter()
            .enumerate()
            .filter(|(_, lease)| {
                matches!(
                    lease.state.as_str(),
                    "active" | "completing" | "reconcile_pending"
                ) && lease.expires_at_epoch <= now.saturating_add(15 * 60)
            })
            .map(|(index, lease)| (index, lease.clone()))
            .collect();
        for (index, lease) in operation_snapshots {
            #[cfg(debug_assertions)]
            if let Some(path) =
                std::env::var_os("NILS_AGENT_SESSION_TEST_COORDINATION_OPERATION_PROBE_LOG")
            {
                use std::io::Write;

                if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(path) {
                    let _ = writeln!(log, "{}", lease.lease_id);
                }
            }
            let Some(broker) = registry.brokers.get(&lease.session_id) else {
                continue;
            };
            if broker.incarnation != lease.session_incarnation
                || broker.state != "ready"
                || !broker::capability_available(
                    context,
                    &lease.session_id,
                    &lease.session_incarnation,
                    &broker.capability_digest,
                )
                || !broker::heartbeat_fresh(
                    context,
                    &lease.session_id,
                    &lease.session_incarnation,
                    broker.heartbeat_epoch,
                )
            {
                continue;
            }
            let Ok(record) = load_session_record(context, &lease.session_id) else {
                continue;
            };
            let runtime_matches =
                crate::coordination_runtime_evidence(context, &record).is_ok_and(|runtime| {
                    runtime.status == crate::CoordinationRuntimeStatus::Running
                        && runtime.identity_digest == lease.runtime_identity_digest
                });
            let activity_matches = crate::activity::controller_state_for_record(context, &record)
                .is_some_and(|activity| {
                    activity.phase == crate::activity::TurnPhase::Working
                        && claims::activity_identity_digest(&activity)
                            == lease.activity_identity_digest
                });
            let descendant_matches = lease
                .descendant
                .as_ref()
                .is_some_and(claims::descendant_is_live);
            if runtime_matches && (activity_matches || descendant_matches) {
                let current = &mut registry.operations[index];
                current.state = "active".to_string();
                current.reconcile_observed_at_epoch = None;
                current.expires_at_epoch = now.saturating_add(30 * 60);
                current.expires_at = timestamp(current.expires_at_epoch);
                renewed = true;
            }
        }
    }
    if maintenance == RegistryMaintenance::Full {
        renewed |= claims::reclaim_expired_inactive_operations(context, &mut registry, now);
    }
    let mut locked = LockedRegistry {
        _lock: lock,
        holder,
        stamp_refresh: None,
        path,
        registry,
        admitted: 0,
    };
    if renewed {
        locked.save()?;
    } else if maintenance == RegistryMaintenance::Full {
        heartbeat_state::initialize(&locked.path, &locked.registry)?;
    }
    Ok(locked)
}

fn coordination_root(context: &CliContext) -> Result<PathBuf, CliError> {
    let root = context.state_dir.join("coordination");
    if let Ok(metadata) = fs::symlink_metadata(&root) {
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(store_untrusted());
        }
    } else {
        fs::create_dir_all(&root).map_err(|_| store_unavailable())?;
    }
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
        .map_err(|_| store_unavailable())?;
    let canonical_state = fs::canonicalize(&context.state_dir).map_err(|_| store_unavailable())?;
    let canonical_root = fs::canonicalize(&root).map_err(|_| store_unavailable())?;
    if !canonical_root.starts_with(&canonical_state) {
        return Err(store_untrusted());
    }
    Ok(root)
}

fn expire_claims_with_runtime_resolver(
    claims: &mut [context::WorkContextRecord],
    operations: &[claims::OperationLease],
    now: i64,
    mut runtime_stopped: impl FnMut(&str, &str) -> bool,
) -> bool {
    let mut changed = false;
    let mut stopped_runtime_cache = BTreeMap::new();
    for claim in claims {
        let bound_operation = operations.iter().any(|operation| {
            operation.claim_id == claim.claim_id
                && matches!(
                    operation.state.as_str(),
                    "active" | "completing" | "reconcile_pending"
                )
        });
        let can_expire =
            claim.state == "active" && claim.expires_at_epoch <= now && !bound_operation;
        let owner_runtime_stopped = can_expire
            && *stopped_runtime_cache
                .entry((claim.session_id.clone(), claim.session_incarnation.clone()))
                .or_insert_with(|| runtime_stopped(&claim.session_id, &claim.session_incarnation));
        if can_expire && owner_runtime_stopped {
            claim.state = "expired".to_string();
            claim.revision = claim.revision.saturating_add(1);
            claim.terminal_at_epoch = Some(now);
            changed = true;
        } else if matches!(claim.state.as_str(), "released" | "expired" | "stale")
            && claim.terminal_at_epoch.is_none()
        {
            claim.terminal_at_epoch = Some(now);
            changed = true;
        }
    }
    changed
}

pub(crate) fn clean_expired(registry: &mut Registry, now: i64) -> bool {
    let mut changed = deleted_codex::expire(registry, now);
    for operation in &mut registry.operations {
        if operation.state == "active" && operation.expires_at_epoch <= now {
            operation.state = "completing".to_string();
            operation.revision = operation.revision.saturating_add(1);
            changed = true;
        }
        if matches!(
            operation.state.as_str(),
            "completed" | "failed" | "abandoned"
        ) && operation.terminal_at_epoch.is_none()
        {
            operation.terminal_at_epoch = Some(now);
            changed = true;
        }
    }
    changed |= expire_claims_with_runtime_resolver(
        &mut registry.claims,
        &registry.operations,
        now,
        |session_id, session_incarnation| {
            registry
                .brokers
                .get(session_id)
                .filter(|broker| broker.incarnation == session_incarnation)
                .and_then(|broker| broker.runtime_identity.as_ref())
                .is_some_and(|identity| {
                    crate::coordination_runtime_status_for_identity(identity)
                        == crate::CoordinationRuntimeStatus::Stopped
                })
        },
    );
    changed |= mailbox::maintain_retention(registry, now);
    let operation_count = registry.operations.len();
    let claim_count = registry.claims.len();
    let cursor_count = registry.cursors.len();
    let completion_event_count = registry.completion_events.len();
    let acknowledgement_count = registry.advisory_acknowledgements.len();
    let observation_count = registry.advisory_observations.len();
    registry.operations.retain(|operation| {
        operation
            .terminal_at_epoch
            .is_none_or(|terminal| terminal > now.saturating_sub(TERMINAL_RETENTION_SECS))
    });
    registry.claims.retain(|claim| {
        claim
            .terminal_at_epoch
            .is_none_or(|terminal| terminal > now.saturating_sub(TERMINAL_RETENTION_SECS))
    });
    registry
        .cursors
        .retain(|_, cursor| cursor.expires_at_epoch > now);
    registry
        .advisory_acknowledgements
        .retain(|_, acknowledgement| acknowledgement.expires_at_epoch > now);
    registry.advisory_observations.retain(|_, observation| {
        observation.observed_at_epoch > now.saturating_sub(RECEIPT_TTL_SECS)
    });
    let operations = &registry.operations;
    registry.completion_events.retain(|event| {
        event.created_at_epoch > now.saturating_sub(RECEIPT_TTL_SECS)
            && operations.iter().any(|operation| {
                operation.lease_id == event.lease_id
                    && matches!(
                        operation.state.as_str(),
                        "active" | "completing" | "reconcile_pending"
                    )
            })
    });
    changed
        || registry.operations.len() != operation_count
        || registry.claims.len() != claim_count
        || registry.cursors.len() != cursor_count
        || registry.advisory_acknowledgements.len() != acknowledgement_count
        || registry.advisory_observations.len() != observation_count
        || registry.completion_events.len() != completion_event_count
}

/// Read-only daemon outbox reconciliation; this does not authorize a send.
/// Provider incident keys include the original runtime and remain stable when
/// the current runtime capability is used to submit a previously unsent notice.
pub(crate) fn auth_incident_receipt(
    context: &CliContext,
    session: &str,
    key: &str,
    expected_digest: &str,
) -> Result<Option<Value>, CliError> {
    let locked = lock_registry_observational(context)?;
    let receipt = locked
        .registry
        .receipts
        .iter()
        .find_map(|(stored_key, receipt)| {
            (receipt.principal == session
                && receipt.operation == "message-send"
                && receipt.expires_at_epoch > now_epoch()
                && *stored_key == receipt_key(session, &receipt.incarnation, "message-send", key))
            .then_some(receipt)
        });
    match receipt {
        Some(receipt) if receipt.digest != expected_digest => Err(CliError::data(
            "idempotency-key-conflict",
            "authentication notification identity differs",
            None,
        )),
        Some(receipt) => Ok(Some(receipt.outcome.clone())),
        None => receipt_compaction::sender_replay(
            &locked.registry,
            session,
            key,
            expected_digest,
            now_epoch(),
        ),
    }
}

pub(crate) fn idempotency_replay(
    registry: &Registry,
    key: &str,
    principal: &str,
    incarnation: &str,
    operation: &str,
    digest: &str,
) -> Result<Option<Value>, CliError> {
    validate_idempotency_key(key)?;
    let receipt_key = receipt_key(principal, incarnation, operation, key);
    let Some(receipt) = registry.receipts.get(&receipt_key) else {
        return receipt_compaction::fence_replay(registry, &receipt_key, digest, now_epoch());
    };
    if receipt.expires_at_epoch <= now_epoch() {
        return Ok(None);
    }
    if receipt.principal == principal
        && receipt.incarnation == incarnation
        && receipt.operation == operation
        && receipt.digest == digest
    {
        return Ok(Some(receipt.outcome.clone()));
    }
    Err(CliError::data(
        "idempotency-key-reused",
        "idempotency key is already bound to another request",
        None,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn store_receipt(
    registry: &mut Registry,
    key: String,
    principal: String,
    incarnation: String,
    operation: String,
    digest: String,
    outcome: Value,
    now: i64,
) -> Result<(), CliError> {
    let receipt_key = receipt_key(&principal, &incarnation, &operation, &key);
    let candidate = IdempotencyReceipt {
        principal,
        incarnation,
        operation,
        digest,
        outcome,
        expires_at_epoch: now.saturating_add(RECEIPT_TTL_SECS),
    };
    // Never discard delivery coverage in order to certify nondelivery.
    if candidate.operation != remote_exclusion::OPERATION {
        receipt_retention::make_room(
            registry,
            &candidate.principal,
            &receipt_key,
            candidate_receipt_bytes(&candidate),
            now,
        );
    }
    let principal = &candidate.principal;
    if !registry.receipts.contains_key(&receipt_key) {
        let refuse = |quota, count, limit| {
            Err(quota_exceeded(
                "coordination idempotency receipt quota exceeded",
                quota,
                count,
                limit,
            ))
        };
        if registry.receipts.len() >= MAX_RECEIPTS_GLOBAL {
            return refuse("receipts", registry.receipts.len(), MAX_RECEIPTS_GLOBAL);
        }
        let principal_receipts = registry
            .receipts
            .values()
            .filter(|receipt| &receipt.principal == principal)
            .count();
        if principal_receipts >= MAX_RECEIPTS_PER_PRINCIPAL {
            return refuse(
                "principal-receipts",
                principal_receipts,
                MAX_RECEIPTS_PER_PRINCIPAL,
            );
        }
    }
    // Charge only the delta: replacing a receipt releases the bytes its
    // predecessor held, so a replayed request cannot be billed twice. One pass
    // measures the principal and excludes the entry being replaced, so the
    // predecessor is never serialized twice.
    let retained_bytes =
        principal_receipt_bytes(registry, &candidate.principal, Some(&receipt_key));
    if retained_bytes.saturating_add(candidate_receipt_bytes(&candidate))
        > MAX_RECEIPT_BYTES_PER_PRINCIPAL
    {
        return Err(quota_exceeded(
            "coordination idempotency receipt byte budget exceeded",
            "principal-receipt-bytes",
            retained_bytes.saturating_add(candidate_receipt_bytes(&candidate)) as usize,
            MAX_RECEIPT_BYTES_PER_PRINCIPAL as usize,
        ));
    }
    registry.receipts.insert(receipt_key, candidate);
    Ok(())
}

/// Serialized size of one receipt, used for the per-principal byte budget.
///
/// `IdempotencyReceipt` is four `String`s, a `serde_json::Value`, and an `i64`,
/// none of which `serde_json` can fail to encode, so the fallback is defensive
/// and unreachable rather than a path with observed behavior.
fn receipt_bytes(receipt: &IdempotencyReceipt) -> Option<u64> {
    serde_json::to_vec(receipt)
        .ok()
        .map(|encoded| encoded.len() as u64)
}

/// Size charged for the receipt being admitted.
///
/// An unmeasurable candidate is charged the whole budget so it fails closed
/// instead of being admitted for free. This deliberately applies to the
/// candidate only: charging a retained receipt the whole budget would reject
/// every future store by that principal until its TTL expired, turning one
/// unmeasurable record into an outage for the principal that owns it.
fn candidate_receipt_bytes(receipt: &IdempotencyReceipt) -> u64 {
    receipt_bytes(receipt).unwrap_or(MAX_RECEIPT_BYTES_PER_PRINCIPAL)
}

/// Aggregate serialized bytes the registry currently retains for one principal,
/// skipping `excluded_key` so a replacement is charged as a delta.
fn principal_receipt_bytes(
    registry: &Registry,
    principal: &str,
    excluded_key: Option<&str>,
) -> u64 {
    registry
        .receipts
        .iter()
        .filter(|(key, receipt)| {
            receipt.principal == principal && excluded_key != Some(key.as_str())
        })
        .filter_map(|(_, receipt)| receipt_bytes(receipt))
        .fold(0, u64::saturating_add)
}

fn receipt_key(principal: &str, incarnation: &str, operation: &str, key: &str) -> String {
    request_digest(
        "idempotency-receipt-key",
        &(principal, incarnation, operation, key),
    )
}

fn validate_idempotency_key(key: &str) -> Result<(), CliError> {
    if !(8..=128).contains(&key.len())
        || !key.is_ascii()
        || key
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return Err(CliError::usage(
            "invalid-idempotency-key",
            "idempotency key must be 8-128 printable non-space ASCII bytes",
            None,
        ));
    }
    Ok(())
}

pub fn request_digest<T: Serialize>(operation: &str, value: &T) -> String {
    let mut digest = Sha256::new();
    digest.update(operation.as_bytes());
    digest.update([0]);
    digest.update(serde_json::to_vec(value).unwrap_or_default());
    hex(&digest.finalize())
}

pub(crate) fn ensure_fingerprint_key(registry: &mut Registry) {
    if registry.fingerprint_epoch == 0 {
        registry.fingerprint_epoch = 1;
    }
    if registry.fingerprint_key.is_empty() {
        registry.fingerprint_key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
    }
}

pub(crate) fn worktree_fingerprint(
    registry: &Registry,
    checkout: &Path,
) -> Result<String, CliError> {
    if registry.fingerprint_epoch == 0 || registry.fingerprint_key.len() < 32 {
        return Err(store_corrupt());
    }
    nils_common::coordination_projection::worktree_fingerprint(
        registry.fingerprint_epoch,
        &registry.fingerprint_key,
        checkout,
    )
    .ok_or_else(store_corrupt)
}

#[cfg(test)]
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut normalized = [0_u8; BLOCK];
    if key.len() > BLOCK {
        normalized[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        normalized[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36_u8; BLOCK];
    let mut outer_pad = [0x5c_u8; BLOCK];
    for index in 0..BLOCK {
        inner_pad[index] ^= normalized[index];
        outer_pad[index] ^= normalized[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner);
    outer.finalize().into()
}

pub fn digest_bytes(value: &[u8]) -> String {
    hex(&Sha256::digest(value))
}

fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn digest_eq(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.bytes()
        .zip(right.bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

pub fn now_epoch() -> i64 {
    #[cfg(test)]
    if let Some(epoch) = test_clock::epoch() {
        return epoch;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .try_into()
        .unwrap_or(i64::MAX)
}

pub fn timestamp(epoch: i64) -> String {
    Timestamp::from_second(epoch)
        .map(|value| value.to_string())
        .unwrap_or_else(|_| Timestamp::now().to_string())
}

pub fn unauthorized() -> CliError {
    CliError::data(
        "coordination-unauthorized",
        "coordination authority could not be verified",
        None,
    )
    .with_hint(format!(
        "this session is not a verified coordination broker incarnation; check `{} broker status` and ensure the session was launched under enforced coordination before retrying",
        crate::command_identity::executable(),
    ))
}

fn store_untrusted() -> CliError {
    CliError::runtime(
        "coordination-store-untrusted",
        "coordination store ownership or path is untrusted",
        None,
    )
}

fn store_corrupt() -> CliError {
    CliError::runtime(
        "coordination-store-corrupt",
        "coordination store is corrupt or unsupported",
        None,
    )
}

fn store_unavailable() -> CliError {
    CliError::runtime(
        "coordination-unavailable",
        "coordination store is unavailable",
        None,
    )
}

/// `quota-exceeded` with content-free details naming the exhausted quota, its
/// count and limit, and the evaluating host. `side` is `local` until a
/// federation boundary relabels it `source` or `destination`.
pub(crate) fn quota_exceeded(message: &str, quota: &str, count: usize, limit: usize) -> CliError {
    let host = crate::non_empty_env("AGENT_SESSION_MACHINE")
        .or_else(|| crate::non_empty_env("AGENT_SESSION_HOST"))
        .or_else(crate::short_hostname)
        .unwrap_or_else(|| "unknown".to_string());
    let message = if mailbox::recipient_quota(quota) {
        format!("{message}; {}", mailbox::quota_recovery_hint())
    } else {
        message.to_string()
    };
    let mut details = serde_json::json!({
        "quota": quota, "count": count, "limit": limit, "host": host, "side": "local",
    });
    if mailbox::recipient_quota(quota) {
        details["recovery"] = mailbox::quota_recovery();
    }
    CliError::data(
        "quota-exceeded",
        format!("{message} ({quota} {count}/{limit})"),
        Some(details),
    )
}

/// Relabels a quota refusal with the federation host and side that evaluated it.
pub(crate) fn quota_origin(mut error: CliError, host: &str, side: &str) -> CliError {
    if error.code() == "quota-exceeded"
        && let Some(Value::Object(details)) = error.details_mut()
    {
        details.insert("host".into(), host.into());
        details.insert("side".into(), side.into());
    }
    error
}

pub(crate) fn public_summary(context: &CliContext, session_id: &str) -> CoordinationSummary {
    public_summary_registry_snapshot(context)
        .as_ref()
        .map(|registry| public_summary_from_registry(context, registry, session_id))
        .unwrap_or_default()
}

fn read_registry_snapshot(context: &CliContext) -> Result<Registry, CliError> {
    Ok((*registry_read::snapshot(context)?).clone())
}

pub(crate) fn public_summary_registry_snapshot(context: &CliContext) -> Option<Arc<Registry>> {
    registry_read::snapshot(context).ok()
}

pub(crate) fn public_summary_from_registry(
    context: &CliContext,
    registry: &Registry,
    session_id: &str,
) -> CoordinationSummary {
    let claim = registry
        .claims
        .iter()
        .find(|claim| claim.session_id == session_id && claim.state == "active");
    CoordinationSummary {
        work_context_state: claim.map(|claim| claim.state.clone()),
        claim_id: claim.map(|claim| claim.claim_id.clone()),
        claim_expires_at: claim.map(|claim| claim.expires_at.clone()),
        unread_message_count: registry
            .messages
            .iter()
            .filter(|message| {
                message.recipient_session_id == session_id && message.state == "unread"
            })
            .count(),
        mailbox_quota_warning: mailbox::quota_warning(registry, session_id, now_epoch()),
        notice_delay: notice_delay::for_session(registry, session_id, now_epoch()),
        coordination_conflict_severity: claims::conflict_severity_for_session(
            context, registry, session_id,
        ),
        coordination_available: registry.brokers.get(session_id).is_some_and(|broker| {
            broker.state == "ready"
                && broker::capability_available(
                    context,
                    session_id,
                    &broker.incarnation,
                    &broker.capability_digest,
                )
                && broker::heartbeat_fresh(
                    context,
                    session_id,
                    &broker.incarnation,
                    broker.heartbeat_epoch,
                )
        }),
    }
}
pub(crate) use notice_delay::CoordinationSummary;

pub(crate) fn json_value<T: Serialize>(value: T) -> Result<Value, CliError> {
    serde_json::to_value(value).map_err(|_| {
        CliError::runtime(
            "coordination-store-corrupt",
            "coordination result could not be serialized",
            None,
        )
    })
}

pub fn read_bounded_json<T: for<'de> Deserialize<'de>>(
    path: &Path,
    max_bytes: u64,
    code: &'static str,
) -> Result<T, CliError> {
    let bytes = read_bounded_bytes(path, max_bytes, code)?;
    serde_json::from_slice(&bytes)
        .map_err(|_| CliError::data(code, "coordination input is invalid", None))
}

pub fn read_bounded_bytes(
    path: &Path,
    max_bytes: u64,
    code: &'static str,
) -> Result<Vec<u8>, CliError> {
    let mut file = File::open(path)
        .map_err(|_| CliError::data(code, "coordination input could not be read", None))?;
    let metadata = file
        .metadata()
        .map_err(|_| CliError::data(code, "coordination input could not be read", None))?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return Err(CliError::data(code, "coordination input is invalid", None));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.by_ref()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| CliError::data(code, "coordination input could not be read", None))?;
    if bytes.len() as u64 > max_bytes {
        return Err(CliError::data(code, "coordination input is invalid", None));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn broker_entry(session: &str, state: &str, heartbeat_epoch: i64) -> BrokerRecord {
        BrokerRecord {
            session_id: session.to_string(),
            incarnation: format!("{session}-inc"),
            coordination_mode: Default::default(),
            capability_digest: if state == "stopped" {
                String::new()
            } else {
                digest_bytes(session.as_bytes())
            },
            generation: 1,
            state: state.to_string(),
            heartbeat_at: timestamp(heartbeat_epoch),
            heartbeat_epoch,
            runtime_identity: None,
            runtime_identity_digest: String::new(),
            lost_since_epoch: None,
            binary_version: None,
            resume_evidence: None,
        }
    }

    fn active_claim(
        session: &str,
        incarnation: &str,
        expires_at_epoch: i64,
    ) -> context::WorkContextRecord {
        context::WorkContextRecord {
            schema_version: String::new(),
            session_id: session.to_string(),
            session_incarnation: incarnation.to_string(),
            claim_id: format!("{session}-claim"),
            revision: 1,
            state: "active".to_string(),
            intent: String::new(),
            tier: String::new(),
            repositories: Vec::new(),
            worktrees: Vec::new(),
            extra: Default::default(),
            provider_refs: Vec::new(),
            plan_refs: Vec::new(),
            scopes: Vec::new(),
            summary: String::new(),
            updated_at: String::new(),
            expires_at: String::new(),
            expires_at_epoch,
            terminal_at_epoch: None,
        }
    }

    fn live_operation(
        session: &str,
        incarnation: &str,
        expires_at_epoch: i64,
    ) -> claims::OperationLease {
        claims::OperationLease {
            schema_version: String::new(),
            lease_id: format!("{session}-lease"),
            session_id: session.to_string(),
            session_incarnation: incarnation.to_string(),
            claim_id: format!("{session}-claim"),
            claim_revision: 1,
            operation: "edit".to_string(),
            targets: Vec::new(),
            provider_targets: Vec::new(),
            pull_request_targets: Vec::new(),
            state: "reconcile_pending".to_string(),
            revision: 1,
            started_at: String::new(),
            expires_at: String::new(),
            expires_at_epoch,
            terminal_at_epoch: None,
            execution_token_digest: String::new(),
            activity_revision: 1,
            activity_identity_digest: String::new(),
            runtime_identity_digest: String::new(),
            descendant: None,
            reconcile_observed_at_epoch: None,
            outcome: None,
        }
    }

    #[test]
    fn full_maintenance_prunes_only_stale_stopped_brokers_of_deleted_sessions() {
        let temporary = tempfile::TempDir::new().expect("temporary state");
        let context = CliContext {
            state_dir: temporary.path().join("state"),
            host: None,
        };
        let now = now_epoch();
        let two_days_ago = now - 2 * 24 * 60 * 60;
        {
            let mut locked = lock_registry_observational(&context).expect("registry");
            for (session, state, epoch) in [
                ("deleted-stale", "stopped", two_days_ago),
                ("deleted-recent", "stopped", now - 60),
                ("present-stale", "stopped", two_days_ago),
                ("deleted-ready", "ready", two_days_ago),
                ("deleted-claimed", "stopped", two_days_ago),
                ("deleted-operating", "stopped", two_days_ago),
                ("deleted-other-claim", "stopped", two_days_ago),
                ("deleted-capable", "stopped", two_days_ago),
            ] {
                locked
                    .registry
                    .brokers
                    .insert(session.to_string(), broker_entry(session, state, epoch));
            }
            // Live coordination state for the exact incarnation keeps its broker;
            // a claim for another incarnation does not.
            let far = now + 24 * 60 * 60;
            locked.registry.claims.push(active_claim(
                "deleted-claimed",
                "deleted-claimed-inc",
                far,
            ));
            locked
                .registry
                .claims
                .push(active_claim("deleted-other-claim", "previous-inc", far));
            locked.registry.operations.push(live_operation(
                "deleted-operating",
                "deleted-operating-inc",
                far,
            ));
            locked
                .registry
                .brokers
                .get_mut("deleted-capable")
                .expect("capable broker")
                .capability_digest = digest_bytes(b"still-capable");
            locked.save().expect("seed registry");
        }
        fs::create_dir_all(crate::session_dir(&context, "present-stale")).expect("session dir");

        let observed = lock_registry_observational(&context).expect("observational registry");
        assert_eq!(
            observed.registry.brokers.len(),
            8,
            "observation never prunes"
        );
        drop(observed);

        let maintained = lock_registry(&context).expect("maintained registry");
        let mut kept: Vec<_> = maintained.registry.brokers.keys().cloned().collect();
        kept.sort();
        assert_eq!(
            kept,
            [
                "deleted-capable",
                "deleted-claimed",
                "deleted-operating",
                "deleted-ready",
                "deleted-recent",
                "present-stale",
            ]
        );
        drop(maintained);

        let persisted = lock_registry_observational(&context).expect("persisted registry");
        assert!(!persisted.registry.brokers.contains_key("deleted-stale"));
    }

    #[test]
    fn public_snapshot_of_large_registry_does_not_wait_for_writer_lock() {
        let temporary = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: temporary.path().join("state"),
            host: None,
        };
        let mut locked = lock_registry_observational(&context).unwrap();
        // Generic synthetic history, never a copy of a live registry.
        for index in 0..5855 {
            locked.registry.receipts.insert(
                format!("receipt-{index}"),
                IdempotencyReceipt {
                    principal: format!("principal-{}", index % 126),
                    incarnation: "fixture".into(),
                    operation: "message-send".into(),
                    digest: "fixture-digest".into(),
                    outcome: json!({"message_id": index, "body": "x".repeat(2100)}),
                    expires_at_epoch: now_epoch() + RECEIPT_TTL_SECS,
                },
            );
        }
        locked.save().unwrap();
        let bytes = fs::metadata(&locked.path).unwrap().len();
        let start = Instant::now();
        let snapshot = public_summary_registry_snapshot(&context);
        let elapsed = start.elapsed();
        eprintln!(
            "fixture registry_bytes={bytes} snapshot_ms={}",
            elapsed.as_millis()
        );
        assert!(
            snapshot.is_some(),
            "atomic observational snapshot must remain available under contention"
        );
        assert!(elapsed < LOCK_TIMEOUT);
        assert_eq!(snapshot.unwrap().receipts.len(), 5855);
    }

    #[test]
    fn public_summary_does_not_maintain_the_registry() {
        let temporary = tempfile::TempDir::new().expect("temporary state");
        let state_dir = temporary.path().join("state");
        let coordination = state_dir.join("coordination");
        fs::create_dir_all(&coordination).expect("coordination directory");
        let registry_path = coordination.join(REGISTRY_FILE);
        let registry = json!({
            "schema_version": REGISTRY_VERSION,
            "notifications": {
                "invalid": {
                    "target_session_id": "",
                    "target_incarnation": "incarnation",
                    "generation": 1
                }
            }
        });
        let before = serde_json::to_vec_pretty(&registry).expect("registry bytes");
        write_atomic(&registry_path, &before, SECRET_FILE_MODE).expect("registry fixture");
        let context = CliContext {
            state_dir,
            host: None,
        };

        let summary = public_summary(&context, "missing");

        assert!(!summary.coordination_available);
        assert_eq!(summary.unread_message_count, 0);
        assert_eq!(fs::read(registry_path).expect("registry remains"), before);

        let snapshot = public_summary_registry_snapshot(&context).expect("registry snapshot");
        assert_eq!(snapshot.notifications.len(), 1);
        assert!(
            !coordination.join(REGISTRY_LOCK).exists(),
            "observation must not create a lock file"
        );
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(SECRET_FILE_MODE)
            .open(coordination.join(REGISTRY_LOCK))
            .expect("registry lock");
        // The snapshot must not retain the lock while row projections use it.
        assert_eq!(
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
    }

    use serde_json::json;

    #[test]
    fn bounded_reader_rejects_an_oversized_regular_file_before_allocating_its_length() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let path = tmp.path().join("oversized.json");
        fs::write(&path, vec![b'x'; 65]).expect("fixture");

        let error =
            read_bounded_bytes(&path, 64, "oversized-input").expect_err("must reject oversized");
        assert_eq!(error.code(), "oversized-input");
    }

    #[test]
    fn digest_comparison_is_exact() {
        assert!(digest_eq("abc", "abc"));
        assert!(!digest_eq("abc", "abd"));
        assert!(!digest_eq("abc", "ab"));
    }

    #[test]
    fn hmac_sha256_matches_the_rfc_4231_vector() {
        let digest = hmac_sha256(&[0x0b; 20], b"Hi There");
        assert_eq!(
            hex(&digest),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn coordination_review_expired_operation_and_bound_claim_remain_fail_closed() {
        let mut registry: Registry = serde_json::from_value(json!({
            "schema_version": REGISTRY_VERSION,
            "claims": [{
                "schema_version": "agent-session.work-context.v1",
                "session_id": "session",
                "session_incarnation": "incarnation",
                "claim_id": "claim",
                "revision": 1,
                "state": "active",
                "intent": "implementation",
                "tier": "program",
                "repositories": ["example/repository"],
                "worktrees": [],
                "provider_refs": [],
                "plan_refs": [],
                "scopes": [{"kind": "repository", "repository": "example/repository", "value": ""}],
                "summary": "fixture",
                "updated_at": "2030-01-01T00:00:00Z",
                "expires_at": "2030-01-01T00:00:01Z",
                "expires_at_epoch": 1
            }],
            "operations": [{
                "schema_version": "agent-session.operation-lease.v1",
                "lease_id": "lease",
                "session_id": "session",
                "session_incarnation": "incarnation",
                "claim_id": "claim",
                "claim_revision": 1,
                "operation": "edit",
                "targets": [{"kind": "repository", "repository": "example/repository", "value": ""}],
                "state": "active",
                "revision": 1,
                "started_at": "2030-01-01T00:00:00Z",
                "expires_at": "2030-01-01T00:00:01Z",
                "expires_at_epoch": 1,
                "execution_token_digest": "digest"
            }]
        })).expect("registry");
        clean_expired(&mut registry, 2);
        assert_eq!(registry.operations[0].state, "completing");
        assert_eq!(registry.claims[0].state, "active");
    }

    #[test]
    fn coordination_review_terminal_retention_reclaims_mail_and_notifications() {
        let mut registry: Registry = serde_json::from_value(json!({
            "schema_version": REGISTRY_VERSION,
            "messages": [{
                "schema_version": "agent-session.message.v1",
                "message_id": "message",
                "sender_session_id": "sender",
                "sender_incarnation": "sender-incarnation",
                "recipient_session_id": "recipient",
                "recipient_incarnation": "recipient-incarnation",
                "state": "acknowledged",
                "revision": 2,
                "reply_to": null,
                "reply_depth": 0,
                "created_at": "2030-01-01T00:00:00Z",
                "created_at_epoch": 0,
                "expires_at": "2030-01-01T00:00:01Z",
                "expires_at_epoch": 1,
                "terminal_at_epoch": 1,
                "body_bytes": 4,
                "body": "body"
            }],
            "notifications": {
                "message": {
                    "message_id": "message",
                    "target_session_id": "recipient",
                    "target_incarnation": "recipient-incarnation",
                    "state": "queued",
                    "attempted_at_epoch": 1
                }
            }
        }))
        .expect("registry");
        assert!(clean_expired(
            &mut registry,
            ACKNOWLEDGED_MESSAGE_RETENTION_SECS + 2
        ));
        assert!(registry.messages.is_empty());
        assert!(registry.notifications.is_empty());
    }

    #[test]
    fn coordination_review_round2_acknowledged_mail_is_retained_for_24_hours() {
        let now = 24 * 60 * 60;
        let mut registry: Registry = serde_json::from_value(json!({
            "schema_version": REGISTRY_VERSION,
            "messages": [{
                "schema_version": "agent-session.message.v1",
                "message_id": "acknowledged-message",
                "sender_session_id": "sender",
                "sender_incarnation": "sender-incarnation",
                "recipient_session_id": "recipient",
                "recipient_incarnation": "recipient-incarnation",
                "state": "acknowledged",
                "revision": 2,
                "reply_to": null,
                "reply_depth": 0,
                "created_at": "2030-01-01T00:00:00Z",
                "created_at_epoch": 0,
                "expires_at": "2030-01-08T00:00:00Z",
                "expires_at_epoch": i64::MAX,
                "terminal_at_epoch": now - 6 * 60,
                "body_bytes": 4,
                "body": "body"
            }]
        }))
        .expect("registry");
        clean_expired(&mut registry, now);
        assert_eq!(registry.messages.len(), 1);
    }

    #[test]
    fn coordination_review_unknown_runtime_retains_expired_conflict_fence() {
        let mut registry: Registry = serde_json::from_value(json!({
            "schema_version": REGISTRY_VERSION,
            "brokers": {
                "session": {
                    "session_id": "session",
                    "incarnation": "incarnation",
                    "capability_digest": "digest",
                    "generation": 1,
                    "state": "degraded",
                    "heartbeat_at": "2030-01-01T00:00:00Z",
                    "heartbeat_epoch": 1,
                    "runtime_identity": {"malformed": true},
                    "runtime_identity_digest": "runtime"
                }
            },
            "claims": [{
                "schema_version": "agent-session.work-context.v1",
                "session_id": "session",
                "session_incarnation": "incarnation",
                "claim_id": "claim",
                "revision": 1,
                "state": "active",
                "intent": "implementation",
                "tier": "program",
                "repositories": ["example/repository"],
                "worktrees": [],
                "provider_refs": [],
                "plan_refs": [],
                "scopes": [{"kind": "repository", "repository": "example/repository", "value": ""}],
                "summary": "fixture",
                "updated_at": "2030-01-01T00:00:00Z",
                "expires_at": "2030-01-01T00:00:01Z",
                "expires_at_epoch": 1
            }]
        }))
        .expect("registry");
        assert_eq!(
            registry.brokers["session"].coordination_mode,
            crate::cli::CoordinationMode::Advisory
        );

        clean_expired(&mut registry, 2);
        assert_eq!(registry.claims[0].state, "active");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn expired_claim_runtime_cache_is_fenced_by_exact_incarnation() {
        let pid_namespace =
            fs::metadata("/proc/self/ns/pid").expect("current PID namespace metadata");
        let claim = |claim_id: &str, incarnation: &str| {
            json!({
                "schema_version": "agent-session.work-context.v1",
                "session_id": "session",
                "session_incarnation": incarnation,
                "claim_id": claim_id,
                "revision": 1,
                "state": "active",
                "intent": "implementation",
                "tier": "program",
                "repositories": ["example/repository"],
                "worktrees": [],
                "provider_refs": [],
                "plan_refs": [],
                "scopes": [{
                    "kind": "repository",
                    "repository": "example/repository",
                    "value": ""
                }],
                "summary": "fixture",
                "updated_at": "2030-01-01T00:00:00Z",
                "expires_at": "2030-01-01T00:00:01Z",
                "expires_at_epoch": 1
            })
        };
        let mut registry: Registry = serde_json::from_value(json!({
            "schema_version": REGISTRY_VERSION,
            "brokers": {
                "session": {
                    "session_id": "session",
                    "incarnation": "incarnation-a",
                    "capability_digest": "digest",
                    "generation": 1,
                    "state": "degraded",
                    "heartbeat_at": "2030-01-01T00:00:00Z",
                    "heartbeat_epoch": 1,
                    "runtime_identity": {
                        "launch_id": "stopped-runtime",
                        "session_id": "$1",
                        "pane_id": "%1",
                        "pane_pid": 2147483647,
                        "process_group_id": 2147483647,
                        "pid_namespace": {
                            "device": pid_namespace.dev(),
                            "inode": pid_namespace.ino(),
                            "boot_id": crate::linux_boot_id().expect("boot id")
                        }
                    },
                    "runtime_identity_digest": "runtime"
                }
            },
            "claims": [
                claim("claim-a-1", "incarnation-a"),
                claim("claim-a-2", "incarnation-a"),
                claim("claim-b", "incarnation-b")
            ]
        }))
        .expect("registry");

        clean_expired(&mut registry, 2);

        assert_eq!(registry.claims[0].state, "expired");
        assert_eq!(registry.claims[1].state, "expired");
        assert_eq!(
            registry.claims[2].state, "active",
            "a cached stopped result must never cross the incarnation fence"
        );
    }

    #[test]
    fn claim_expiry_probes_only_eligible_exact_runtime_pairs_once() {
        let claim = |claim_id: &str, incarnation: &str, state: &str, expires_at_epoch: i64| {
            json!({
                "schema_version": "agent-session.work-context.v1",
                "session_id": "session",
                "session_incarnation": incarnation,
                "claim_id": claim_id,
                "revision": 1,
                "state": state,
                "intent": "implementation",
                "tier": "program",
                "repositories": ["example/repository"],
                "worktrees": [],
                "provider_refs": [],
                "plan_refs": [],
                "scopes": [],
                "summary": "fixture",
                "updated_at": "2030-01-01T00:00:00Z",
                "expires_at": "2030-01-01T00:00:01Z",
                "expires_at_epoch": expires_at_epoch
            })
        };
        let mut registry: Registry = serde_json::from_value(json!({
            "claims": [
                claim("eligible-a-1", "incarnation-a", "active", 1),
                claim("eligible-a-2", "incarnation-a", "active", 1),
                claim("eligible-b", "incarnation-b", "active", 1),
                claim("unexpired", "incarnation-unexpired", "active", i64::MAX),
                claim("terminal", "incarnation-terminal", "released", 1),
                claim("bound", "incarnation-bound", "active", 1)
            ],
            "operations": [{
                "schema_version": "agent-session.operation-lease.v1",
                "lease_id": "lease",
                "session_id": "session",
                "session_incarnation": "incarnation-bound",
                "claim_id": "bound",
                "claim_revision": 1,
                "operation": "edit",
                "targets": [],
                "state": "active",
                "revision": 1,
                "started_at": "2030-01-01T00:00:00Z",
                "expires_at": "2030-01-01T00:10:00Z",
                "expires_at_epoch": i64::MAX,
                "execution_token_digest": "digest"
            }]
        }))
        .expect("registry");
        let mut calls = BTreeMap::new();

        assert!(expire_claims_with_runtime_resolver(
            &mut registry.claims,
            &registry.operations,
            2,
            |session_id, incarnation| {
                *calls
                    .entry((session_id.to_string(), incarnation.to_string()))
                    .or_insert(0) += 1;
                incarnation == "incarnation-a"
            }
        ));

        assert_eq!(
            calls,
            BTreeMap::from([
                (("session".to_string(), "incarnation-a".to_string()), 1),
                (("session".to_string(), "incarnation-b".to_string()), 1)
            ])
        );
        assert_eq!(registry.claims[0].state, "expired");
        assert_eq!(registry.claims[1].state, "expired");
        assert_eq!(registry.claims[2].state, "active");
        assert_eq!(registry.claims[3].state, "active");
        assert_eq!(registry.claims[4].state, "released");
        assert_eq!(registry.claims[5].state, "active");
    }
}

#[cfg(test)]
mod receipt_byte_budget_tests {
    use super::*;
    use serde_json::json;

    const PRINCIPAL: &str = "worker";

    /// Every fixture shares one shape so its serialized size is exactly
    /// `filler` plus a fixed envelope, which the boundary tests measure rather
    /// than assume.
    fn receipt(principal: &str, filler: usize, expires_at_epoch: i64) -> IdempotencyReceipt {
        IdempotencyReceipt {
            principal: principal.to_string(),
            incarnation: "incarnation".to_string(),
            operation: "operation".to_string(),
            digest: "digest".to_string(),
            outcome: json!({ "payload": "x".repeat(filler) }),
            expires_at_epoch,
        }
    }

    fn measured(principal: &str, filler: usize) -> u64 {
        receipt_bytes(&receipt(principal, filler, i64::MAX)).expect("fixture serializes")
    }

    /// Envelope overhead: the serialized size of a receipt whose outcome
    /// payload is empty.
    fn envelope() -> u64 {
        measured(PRINCIPAL, 0)
    }

    fn seed(registry: &mut Registry, principal: &str, count: usize, filler: usize, expiry: i64) {
        for index in 0..count {
            registry.receipts.insert(
                format!("{principal}-seed-{index}"),
                receipt(principal, filler, expiry),
            );
        }
    }

    fn store(
        registry: &mut Registry,
        principal: &str,
        key: &str,
        filler: usize,
    ) -> Result<(), CliError> {
        store_receipt(
            registry,
            key.to_string(),
            principal.to_string(),
            "incarnation".to_string(),
            "operation".to_string(),
            "digest".to_string(),
            json!({ "payload": "x".repeat(filler) }),
            0,
        )
    }

    /// Seed the principal to exactly `target` retained bytes using uniform
    /// receipts, returning the residual the caller still has to fill.
    fn seed_to(registry: &mut Registry, target: u64, filler: usize) -> u64 {
        let unit = measured(PRINCIPAL, filler);
        let count = (target / unit) as usize;
        seed(registry, PRINCIPAL, count, filler, i64::MAX);
        target - (count as u64 * unit)
    }

    #[test]
    fn a_store_that_exactly_fills_the_budget_is_admitted() {
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        // Leave room for one candidate of a known size, then size that
        // candidate so retained + candidate lands exactly on the budget.
        let candidate_filler = 8 * 1024;
        let candidate = measured(PRINCIPAL, candidate_filler);
        let residual = seed_to(
            &mut registry,
            MAX_RECEIPT_BYTES_PER_PRINCIPAL - candidate,
            filler,
        );
        // Absorb the residual with one extra receipt so the aggregate is exact.
        if residual > envelope() {
            registry.receipts.insert(
                "worker-residual".to_string(),
                receipt(PRINCIPAL, (residual - envelope()) as usize, i64::MAX),
            );
        }
        let retained = principal_receipt_bytes(&registry, PRINCIPAL, None);
        assert_eq!(
            retained + candidate,
            MAX_RECEIPT_BYTES_PER_PRINCIPAL,
            "the fixture must sit exactly on the budget"
        );

        store(
            &mut registry,
            PRINCIPAL,
            "idempotency-key-0001",
            candidate_filler,
        )
        .expect("a store that exactly fills the budget must be admitted");
    }

    #[test]
    fn one_byte_over_the_budget_is_refused() {
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        let candidate_filler = 8 * 1024;
        let candidate = measured(PRINCIPAL, candidate_filler);
        let residual = seed_to(
            &mut registry,
            MAX_RECEIPT_BYTES_PER_PRINCIPAL - candidate,
            filler,
        );
        if residual > envelope() {
            registry.receipts.insert(
                "worker-residual".to_string(),
                receipt(PRINCIPAL, (residual - envelope()) as usize, i64::MAX),
            );
        }
        // One more byte than the exact fit.
        registry.receipts.insert(
            "worker-overflow".to_string(),
            receipt(PRINCIPAL, 1, i64::MAX),
        );
        let over = principal_receipt_bytes(&registry, PRINCIPAL, None) + candidate;
        assert!(over > MAX_RECEIPT_BYTES_PER_PRINCIPAL);

        let error = store(
            &mut registry,
            PRINCIPAL,
            "idempotency-key-0001",
            candidate_filler,
        )
        .expect_err("exceeding the budget must be refused");

        assert_eq!(error.code(), "quota-exceeded");
        assert!(
            error.message().contains("byte budget"),
            "the byte-budget axis must be named, not the count quota: {}",
            error.message()
        );
    }

    #[test]
    fn the_candidate_receipt_counts_against_the_budget() {
        // Retained bytes alone stay under the budget; only adding the
        // candidate crosses it. A budget that ignored the candidate would
        // admit this store.
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        let candidate_filler = 512 * 1024;
        let candidate = measured(PRINCIPAL, candidate_filler);
        let residual = seed_to(
            &mut registry,
            MAX_RECEIPT_BYTES_PER_PRINCIPAL - (candidate / 2),
            filler,
        );
        let _ = residual;
        let retained = principal_receipt_bytes(&registry, PRINCIPAL, None);
        assert!(
            retained <= MAX_RECEIPT_BYTES_PER_PRINCIPAL,
            "retained bytes alone must stay within budget"
        );
        assert!(
            retained + candidate > MAX_RECEIPT_BYTES_PER_PRINCIPAL,
            "only the candidate may push the principal over"
        );

        let error = store(
            &mut registry,
            PRINCIPAL,
            "idempotency-key-0001",
            candidate_filler,
        )
        .expect_err("the candidate's own bytes must be charged");

        assert!(
            error.message().contains("byte budget"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn mixed_outcome_sizes_are_summed_rather_than_counted() {
        let mut registry = Registry::default();
        // A deliberately heterogeneous principal: many small receipts and a
        // few large ones. A count-based or count-times-unit accounting would
        // get this wrong.
        seed(&mut registry, PRINCIPAL, 512, 1024, i64::MAX);
        for index in 0..16 {
            registry.receipts.insert(
                format!("worker-large-{index}"),
                receipt(PRINCIPAL, 64 * 1024, i64::MAX),
            );
        }
        let expected: u64 = 512 * measured(PRINCIPAL, 1024) + 16 * measured(PRINCIPAL, 64 * 1024);
        assert_eq!(
            principal_receipt_bytes(&registry, PRINCIPAL, None),
            expected,
            "the aggregate must sum differing sizes"
        );
        assert!(expected < MAX_RECEIPT_BYTES_PER_PRINCIPAL);

        store(&mut registry, PRINCIPAL, "idempotency-key-0001", 1024)
            .expect("a small receipt must still be admitted while headroom remains");

        // Now consume the headroom with large receipts until the same small
        // store is refused.
        let mut index = 100;
        loop {
            let used = principal_receipt_bytes(&registry, PRINCIPAL, None);
            if used + measured(PRINCIPAL, 64 * 1024) > MAX_RECEIPT_BYTES_PER_PRINCIPAL {
                break;
            }
            registry.receipts.insert(
                format!("worker-large-{index}"),
                receipt(PRINCIPAL, 64 * 1024, i64::MAX),
            );
            index += 1;
        }
        let remaining =
            MAX_RECEIPT_BYTES_PER_PRINCIPAL - principal_receipt_bytes(&registry, PRINCIPAL, None);
        let oversized = (remaining + envelope()) as usize;

        let error = store(&mut registry, PRINCIPAL, "idempotency-key-0002", oversized)
            .expect_err("the mixed aggregate must refuse once it crosses the budget");

        assert!(
            error.message().contains("byte budget"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn a_second_principal_keeps_its_own_byte_budget() {
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        seed_to(&mut registry, MAX_RECEIPT_BYTES_PER_PRINCIPAL, filler);

        store(
            &mut registry,
            "other-worker",
            "idempotency-key-0001",
            filler,
        )
        .expect("an unrelated principal must not inherit another principal's usage");
    }

    #[test]
    fn overwriting_one_receipt_charges_only_the_delta() {
        // Seed to exactly one receipt of headroom. The replacement then only
        // fits if the predecessor's bytes are credited back: an accounting
        // that counted the replaced receipt twice would exceed the budget and
        // refuse. A fixture with slack would pass either way, so the tight
        // headroom is what gives this test its power.
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        let unit = measured(PRINCIPAL, filler);
        seed_to(
            &mut registry,
            MAX_RECEIPT_BYTES_PER_PRINCIPAL - unit,
            filler,
        );

        let key = "idempotency-key-0001";
        store(&mut registry, PRINCIPAL, key, filler).expect("the first store must fit");
        let after_first = principal_receipt_bytes(&registry, PRINCIPAL, None);
        let occupied = registry.receipts.len();
        assert!(
            after_first.saturating_add(unit) > MAX_RECEIPT_BYTES_PER_PRINCIPAL,
            "the fixture must leave no room for a second copy of the receipt"
        );

        store(&mut registry, PRINCIPAL, key, filler)
            .expect("replacing a receipt must charge only the delta");

        assert_eq!(
            principal_receipt_bytes(&registry, PRINCIPAL, None),
            after_first,
            "an identical replacement must not change the principal's aggregate"
        );
        assert_eq!(
            registry.receipts.len(),
            occupied,
            "the replacement must not add a second receipt"
        );
    }

    #[test]
    fn a_rejected_store_preserves_replay_for_every_retained_receipt() {
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        seed_to(&mut registry, MAX_RECEIPT_BYTES_PER_PRINCIPAL, filler);
        let retained = serde_json::to_value(&registry.receipts).expect("retained receipts encode");

        store(&mut registry, PRINCIPAL, "idempotency-key-0001", filler)
            .expect_err("the store must be refused");

        assert_eq!(
            serde_json::to_value(&registry.receipts).expect("surviving receipts encode"),
            retained,
            "rejection must evict nothing, so retained receipts stay replayable"
        );
    }

    #[test]
    fn expiring_receipts_releases_the_budget_they_held() {
        // The deliberate reject-rather-than-evict policy makes a permanently
        // wedged principal the highest-consequence failure mode, so prove the
        // TTL prune actually gives the budget back.
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        let now = 1_000_000;
        let unit = measured(PRINCIPAL, filler);
        let count = (MAX_RECEIPT_BYTES_PER_PRINCIPAL / unit) as usize;
        seed(&mut registry, PRINCIPAL, count, filler, now - 1);

        store(&mut registry, PRINCIPAL, "idempotency-key-0001", filler)
            .expect_err("the principal starts wedged at the budget");

        registry
            .receipts
            .retain(|_, receipt| receipt.expires_at_epoch > now);

        assert_eq!(
            principal_receipt_bytes(&registry, PRINCIPAL, None),
            0,
            "the prune must release every expired receipt's bytes"
        );
        store(&mut registry, PRINCIPAL, "idempotency-key-0001", filler)
            .expect("the budget must be usable again after expiry");
    }

    #[test]
    fn the_budget_binds_after_a_registry_round_trip_through_disk() {
        // Unlike an in-process clone, this proves the bound survives the
        // encode/decode the registry file actually goes through.
        let mut registry = Registry::default();
        let filler = 64 * 1024;
        seed_to(&mut registry, MAX_RECEIPT_BYTES_PER_PRINCIPAL, filler);

        let temporary = tempfile::TempDir::new().expect("temporary state");
        let path = temporary.path().join(REGISTRY_FILE);
        write_atomic(
            &path,
            &serde_json::to_vec_pretty(&registry).expect("registry encodes"),
            SECRET_FILE_MODE,
        )
        .expect("registry persists");
        let reloaded: Registry =
            serde_json::from_slice(&fs::read(&path).expect("registry reads")).expect("decodes");
        let mut reloaded = reloaded;

        assert_eq!(
            principal_receipt_bytes(&reloaded, PRINCIPAL, None),
            principal_receipt_bytes(&registry, PRINCIPAL, None),
            "the reloaded registry must carry the same retained bytes"
        );
        let error = store(&mut reloaded, PRINCIPAL, "idempotency-key-0001", filler)
            .expect_err("the budget must still bind after a reload");

        assert!(
            error.message().contains("byte budget"),
            "{}",
            error.message()
        );
    }
}

#[cfg(test)]
mod contention_tests;

#[cfg(test)]
mod lock_holder_tests;

#[cfg(test)]
mod mailbox_wait_contention_tests;

#[cfg(all(test, target_os = "linux"))]
mod poll_read_tests;

#[cfg(test)]
mod registry_busy_host_tests;

#[cfg(test)]
mod handover_tests;
