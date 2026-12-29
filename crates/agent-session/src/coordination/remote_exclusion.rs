//! Destination exclusion and coverage of the delivery evidence it relies on.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::remote::{
    self, Address, Origin, RECEIVE_INCARNATION, RECEIVE_OPERATION, RECEIVE_PRINCIPAL,
};
use super::{IdempotencyReceipt, Registry, incarnation, now_epoch, receipt_key, store_receipt};
use crate::{CliContext, CliError};

const REQUEST_SCHEMA: &str = "agent-session.remote-exclusion.v1";
const RECEIPT_SCHEMA: &str = "agent-session.remote-exclusion-receipt.v1";
pub(super) const OPERATION: &str = "remote-message-exclude";
pub(super) const RETENTION_SECS: i64 = 24 * 60 * 60;
pub(super) const FUTURE_SKEW_SECS: i64 = 60;
const DELIVERY_BINDING: &str = "exclusion_binding";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    schema_version: String,
    message_id: String,
    from: Address,
    to: Address,
    envelope_sha256: String,
    created_at_epoch: i64,
    expires_at_epoch: i64,
}

impl Request {
    fn validate(&self, machine: &str) -> Result<String, CliError> {
        let id = message_key(&self.message_id).ok_or_else(remote::invalid)?;
        let valid_address = |address: &Address| {
            !address.machine.trim().is_empty()
                && crate::validate_id(&address.session_id).is_ok()
                && !address.session_incarnation.trim().is_empty()
        };
        if self.schema_version != REQUEST_SCHEMA
            || !valid_address(&self.from)
            || !valid_address(&self.to)
            || self.to.machine != machine
            || self.envelope_sha256.len() != 64
            || !self
                .envelope_sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            || !(1..=super::mailbox::MAX_EXPIRY_SECS)
                .contains(&self.expires_at_epoch.saturating_sub(self.created_at_epoch))
            || self.expires_at_epoch.checked_add(RETENTION_SECS).is_none()
            || self.created_at_epoch > now_epoch().saturating_add(FUTURE_SKEW_SECS)
        {
            return Err(remote::invalid());
        }
        Ok(id)
    }

    fn receipt(&self, state: &str, reason: &str, persisted: i64, retain: Option<i64>) -> Value {
        json!({
            "schema_version": RECEIPT_SCHEMA,
            "message_id": self.message_id,
            "from": self.from,
            "to": self.to,
            "envelope_sha256": self.envelope_sha256,
            "created_at_epoch": self.created_at_epoch,
            "expires_at_epoch": self.expires_at_epoch,
            "state": state,
            "reason": reason,
            "persisted_at_epoch": persisted,
            "retain_until_epoch": retain,
        })
    }
}

pub(super) fn message_key(id: &str) -> Option<String> {
    uuid::Uuid::parse_str(id).ok().map(|id| id.to_string())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct Coverage {
    gap: Option<Gap>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Gap {
    // Legacy coverage has no proven lower bound. Keep it absent on disk.
    first_created_at_epoch: Option<i64>,
    last_created_at_epoch: i64,
    retain_until_epoch: i64,
}

impl Coverage {
    /// An old registry had no durable record of lost delivery evidence.
    pub(super) fn legacy(now: i64) -> Self {
        let last = now.saturating_add(FUTURE_SKEW_SECS);
        Self {
            gap: Some(Gap {
                first_created_at_epoch: None,
                last_created_at_epoch: last,
                retain_until_epoch: retain_until(
                    last.saturating_add(super::mailbox::MAX_EXPIRY_SECS),
                ),
            }),
        }
    }

    fn includes(&self, created: i64, now: i64) -> bool {
        self.gap.as_ref().is_some_and(|gap| {
            gap.retain_until_epoch > now
                && gap
                    .first_created_at_epoch
                    .is_none_or(|first| first <= created)
                && created <= gap.last_created_at_epoch
        })
    }

    pub(super) fn merge(&mut self, other: Self, now: i64) -> bool {
        let Some(other) = other.gap.filter(|gap| gap.retain_until_epoch > now) else {
            return false;
        };
        if let Some(gap) = self.gap.as_mut().filter(|gap| gap.retain_until_epoch > now) {
            gap.first_created_at_epoch =
                gap.first_created_at_epoch.min(other.first_created_at_epoch);
            gap.last_created_at_epoch = gap.last_created_at_epoch.max(other.last_created_at_epoch);
            gap.retain_until_epoch = gap.retain_until_epoch.max(other.retain_until_epoch);
        } else {
            self.gap = Some(other);
        }
        true
    }

    fn dropped_delivery(&mut self, first: i64, last: i64, retain: i64, now: i64) -> bool {
        self.merge(
            Self {
                gap: Some(Gap {
                    first_created_at_epoch: Some(first),
                    last_created_at_epoch: last,
                    retain_until_epoch: retain,
                }),
            },
            now,
        )
    }

    pub(super) fn evicted(&mut self, receipt: &IdempotencyReceipt, now: i64) -> bool {
        if receipt.operation != RECEIVE_OPERATION {
            return false;
        }
        let expires = receipt.expires_at_epoch.saturating_sub(RETENTION_SECS);
        // Without a retained result, expired envelopes are already ineligible.
        if expires <= now {
            return false;
        }
        let created = receipt.outcome[DELIVERY_BINDING]["created_at_epoch"].as_i64();
        self.dropped_delivery(
            created.unwrap_or_else(|| expires.saturating_sub(super::mailbox::MAX_EXPIRY_SECS)),
            created.unwrap_or(expires),
            receipt.expires_at_epoch,
            now,
        )
    }
}

pub(super) fn save_gap(registry: &mut Registry, gap: Coverage, now: i64) {
    if gap.gap.is_none() {
        return;
    }
    if registry
        .exclusion_coverage
        .get_or_insert_with(|| Coverage::legacy(now))
        .merge(gap, now)
    {
        fence(registry);
    }
}

pub(super) fn fence(registry: &mut Registry) {
    registry.schema_version =
        nils_common::coordination_projection::EXCLUSION_REGISTRY_VERSION.into();
}

pub(super) fn note_eviction(registry: &mut Registry, receipt: &IdempotencyReceipt, now: i64) {
    let mut gap = Coverage::default();
    if gap.evicted(receipt, now) {
        save_gap(registry, gap, now);
    }
}

pub(super) fn retain_until(expires: i64) -> i64 {
    expires.saturating_add(RETENTION_SECS)
}

fn retained<'a>(
    registry: &'a Registry,
    operation: &str,
    id: &str,
    now: i64,
) -> Option<&'a IdempotencyReceipt> {
    registry
        .receipts
        .get(&receipt_key(
            RECEIVE_PRINCIPAL,
            RECEIVE_INCARNATION,
            operation,
            id,
        ))
        .filter(|receipt| receipt.expires_at_epoch > now)
}

fn conflict() -> CliError {
    CliError::data(
        "idempotency-key-conflict",
        "message ID has a different binding",
        None,
    )
}

fn ineligible(reason: &'static str) -> CliError {
    CliError::data(
        "remote-exclusion-ineligible",
        "remote message cannot be excluded",
        Some(json!({"reason": reason})),
    )
}

pub(super) fn check_admission(registry: &Registry, id: &str, now: i64) -> Result<(), CliError> {
    if retained(registry, OPERATION, id, now).is_some() {
        return Err(CliError::data(
            "idempotency-key-conflict",
            "message ID is excluded",
            None,
        ));
    }
    Ok(())
}

pub(super) fn remove_delivery_binding(receipt: &mut Value) {
    if let Some(receipt) = receipt.as_object_mut() {
        receipt.remove(DELIVERY_BINDING);
    }
}

/// Retain the ordinary receive receipt and its exclusion binding together.
/// A full receipt store can still admit mail. Lost evidence closes coverage
/// in the same registry transaction as the message.
#[allow(clippy::too_many_arguments)]
pub(super) fn record_delivery(
    registry: &mut Registry,
    id: &str,
    origin: &Origin,
    digest: String,
    created: i64,
    expires: i64,
    receipt: &Value,
    now: i64,
) -> Result<(), CliError> {
    let mut stored = receipt.clone();
    stored[DELIVERY_BINDING] = json!({"from": origin, "created_at_epoch": created});
    match store_receipt(
        registry,
        id.into(),
        RECEIVE_PRINCIPAL.into(),
        RECEIVE_INCARNATION.into(),
        RECEIVE_OPERATION.into(),
        digest,
        stored,
        now,
    ) {
        Ok(()) => {
            let key = receipt_key(
                RECEIVE_PRINCIPAL,
                RECEIVE_INCARNATION,
                RECEIVE_OPERATION,
                id,
            );
            registry
                .receipts
                .get_mut(&key)
                .expect("just inserted")
                .expires_at_epoch = retain_until(expires);
            Ok(())
        }
        Err(error) if error.code() == "quota-exceeded" => {
            let mut gap = Coverage::default();
            gap.dropped_delivery(created, created, retain_until(expires), now);
            save_gap(registry, gap, now);
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn exclude(
    context: &CliContext,
    machine: &str,
    request: Request,
) -> Result<Value, CliError> {
    let id = request.validate(machine)?;
    let session = crate::acquire_session_record_lock(context, &request.to.session_id)
        .map_err(|_| remote::unavailable())?;
    exclude_session_locked(context, request, &id, &session)
}

pub(super) fn exclude_session_locked(
    context: &CliContext,
    request: Request,
    id: &str,
    _session: &crate::SessionRecordLock,
) -> Result<Value, CliError> {
    // Observational maintenance leaves the evidence untouched while deciding
    // eligibility. The save below uses the same lock as inbox admission.
    let mut locked =
        super::lock_registry_observational(context).map_err(|_| remote::unavailable())?;
    let now = now_epoch();
    let registry = &mut locked.registry;
    if let Some(prior) = retained(registry, RECEIVE_OPERATION, id, now)
        .or_else(|| retained(registry, RECEIVE_OPERATION, &request.message_id, now))
    {
        return previous_delivery(registry, &request, prior);
    }
    if let Some(prior) = retained(registry, OPERATION, id, now) {
        let matched = request.receipt(
            "excluded",
            prior.outcome["reason"]
                .as_str()
                .ok_or_else(remote::unavailable)?,
            prior.outcome["persisted_at_epoch"]
                .as_i64()
                .ok_or_else(remote::unavailable)?,
            Some(prior.expires_at_epoch),
        );
        return if prior.outcome == matched {
            Ok(matched)
        } else {
            Err(conflict())
        };
    }
    if request.expires_at_epoch <= now {
        return Err(ineligible("expired"));
    }
    if registry
        .exclusion_coverage
        .as_ref()
        .is_some_and(|coverage| coverage.includes(request.created_at_epoch, now))
        || registry
            .messages
            .iter()
            .any(|message| message_key(&message.message_id).as_deref() == Some(id))
    {
        return Err(ineligible("coverage-gap"));
    }
    let reason = recipient_reason(context, registry, &request.to)?;
    let retain = retain_until(request.expires_at_epoch);
    let saved = request.receipt("excluded", reason, now, Some(retain));
    // Observational locking skips pruning. Expired records cannot consume a slot.
    registry
        .receipts
        .retain(|_, receipt| receipt.expires_at_epoch > now);
    store_receipt(
        registry,
        id.into(),
        RECEIVE_PRINCIPAL.into(),
        RECEIVE_INCARNATION.into(),
        OPERATION.into(),
        request.envelope_sha256,
        saved.clone(),
        now,
    )
    .map_err(exclusion_store_error)?;
    let key = receipt_key(RECEIVE_PRINCIPAL, RECEIVE_INCARNATION, OPERATION, id);
    registry
        .receipts
        .get_mut(&key)
        .expect("just inserted")
        .expires_at_epoch = retain;
    fence(registry);
    locked.save().map_err(exclusion_store_error)?;
    Ok(saved)
}

fn exclusion_store_error(error: CliError) -> CliError {
    if error.code() == "quota-exceeded" {
        ineligible("evidence-storage-full")
    } else {
        remote::unavailable()
    }
}

fn previous_delivery(
    registry: &Registry,
    request: &Request,
    prior: &IdempotencyReceipt,
) -> Result<Value, CliError> {
    if prior.digest != request.envelope_sha256
        || prior.outcome["message_id"] != request.message_id
        || prior.outcome["recipient"] != json!(request.to)
        || prior.expires_at_epoch != retain_until(request.expires_at_epoch)
    {
        return Err(conflict());
    }
    let binding = &prior.outcome[DELIVERY_BINDING];
    if binding.is_null() {
        let message = registry
            .messages
            .iter()
            .find(|message| message.message_id == request.message_id)
            .ok_or_else(|| ineligible("coverage-gap"))?;
        if remote::sender_address(message).as_ref() != Some(&request.from)
            || message.remote_created_at_epoch != Some(request.created_at_epoch)
        {
            return Err(conflict());
        }
    } else if binding["from"] != json!(request.from)
        || binding["created_at_epoch"] != request.created_at_epoch
    {
        return Err(conflict());
    }
    let persisted = prior.outcome["persisted_at_epoch"]
        .as_i64()
        .ok_or_else(remote::unavailable)?;
    Ok(request.receipt("delivered", "already-delivered", persisted, None))
}

fn recipient_reason(
    context: &CliContext,
    registry: &Registry,
    address: &Address,
) -> Result<&'static str, CliError> {
    let path = crate::session_dir(context, &address.session_id).join("session.json");
    let record = match std::fs::symlink_metadata(&path) {
        Ok(_) => crate::load_session_record(context, &address.session_id)
            .map_err(|_| remote::unavailable())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok("recipient-unknown");
        }
        Err(_) => return Err(remote::unavailable()),
    };
    if record.id != address.session_id {
        return Err(remote::unavailable());
    }
    if incarnation(&record).map_err(|_| ineligible("recipient-active"))?
        != address.session_incarnation
    {
        return Err(ineligible("recipient-restarted"));
    }
    let stopped_broker = registry.brokers.get(&record.id).is_some_and(|broker| {
        broker.incarnation == address.session_incarnation
            && broker.state == "stopped"
            && broker.capability_digest.is_empty()
    });
    let stopped_runtime = || {
        crate::coordination_runtime_evidence(context, &record)
            .is_ok_and(|evidence| evidence.status == crate::CoordinationRuntimeStatus::Stopped)
    };
    if stopped_broker || stopped_runtime() {
        Ok("recipient-retired")
    } else {
        Err(ineligible("recipient-active"))
    }
}

pub(super) fn drop_delivery_for_space(registry: &mut Registry, id: &str, now: i64) -> bool {
    let key = receipt_key(
        RECEIVE_PRINCIPAL,
        RECEIVE_INCARNATION,
        RECEIVE_OPERATION,
        id,
    );
    let Some(receipt) = registry.receipts.remove(&key) else {
        return false;
    };
    note_eviction(registry, &receipt, now);
    true
}
