//! A receipt is evidence only in the store that published its exact bytes.
use super::*;
use crate::start_resume::deleted_codex::{Moment, Receipt, Staged, storage, unknown};

const MAX_ENTRIES: usize = 4096;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    receipt_id: String,
    digest: String,
    incarnation: String,
    expires_at_epoch: i64,
}

fn key(conversation: &str) -> String {
    digest_bytes(format!("codex:{conversation}").as_bytes())
}

pub(super) fn expire(registry: &mut Registry, now: i64) -> bool {
    let before = registry.deleted_codex.len();
    registry
        .deleted_codex
        .retain(|_, entry| entry.expires_at_epoch > now);
    before != registry.deleted_codex.len()
}

fn check_broker(registry: &Registry, receipt: &Receipt) -> Result<(), CliError> {
    let broker = registry
        .brokers
        .get(&receipt.source_id)
        .ok_or_else(unknown)?;
    // Match coordination_runtime_evidence's digest representation. The full
    // identity comparison separately covers the macOS boot field.
    let mut identity = receipt.current.clone();
    identity.macos_boot_id = None;
    if broker.session_id != receipt.source_id
        || broker.incarnation != receipt.incarnation
        || broker.generation != receipt.generation
        || broker.state != "stopped"
        || !broker.capability_digest.is_empty()
        || broker.runtime_identity.as_ref()
            != Some(&serde_json::to_value(&receipt.current).map_err(|_| unknown())?)
        || broker.runtime_identity_digest
            != digest_bytes(&serde_json::to_vec(&identity).map_err(|_| unknown())?)
    {
        return Err(unknown());
    }
    auth_effects::ensure_settled(registry, &receipt.source_id, &receipt.incarnation)
}

/// The guarded deletion caller must commit the directory rename first.
#[allow(dead_code)] // Publication is connected in the deletion slice of #5315.
pub(crate) fn publish(
    context: &CliContext,
    staged: Staged,
    moment: &Moment,
) -> Result<(), CliError> {
    let mut locked = lock_registry_for_lifecycle(context).map_err(|_| unknown())?;
    let (receipt, digest) = staged.read(context)?;
    receipt.check_time(moment)?;
    check_broker(&locked.registry, &receipt)?;
    let key = key(&receipt.conversation_id);
    let entries = &mut locked.registry.deleted_codex;
    if entries.len() >= MAX_ENTRIES && !entries.contains_key(&key) {
        return Err(unknown());
    }
    entries.insert(
        key,
        Entry {
            receipt_id: receipt.receipt_id,
            digest,
            incarnation: receipt.incarnation,
            expires_at_epoch: receipt.expires_at_epoch,
        },
    );
    locked.save().map_err(|_| unknown())
}

/// Read one committed registry generation without locking or maintenance.
#[allow(dead_code)] // Admission and the one-use claim are deferred to #5315 PR 4.
pub(crate) fn verify(
    context: &CliContext,
    conversation: &str,
    moment: &Moment,
) -> Result<Receipt, CliError> {
    let root = heartbeat_state::observational_root(context).map_err(|_| unknown())?;
    if fs::symlink_metadata(root).map_err(|_| unknown())?.mode() & 0o077 != 0 {
        return Err(unknown());
    }
    let registry = registry_read::snapshot(context).map_err(|_| unknown())?;
    let entry = registry
        .deleted_codex
        .get(&key(conversation))
        .ok_or_else(unknown)?;
    if registry.deleted_codex.len() > MAX_ENTRIES || entry.expires_at_epoch <= moment.now {
        return Err(unknown());
    }
    let receipt = storage::read(context, &entry.receipt_id, &entry.digest)?;
    if receipt.conversation_id != conversation
        || receipt.incarnation != entry.incarnation
        || receipt.expires_at_epoch != entry.expires_at_epoch
    {
        return Err(unknown());
    }
    receipt.check_time(moment)?;
    check_broker(&registry, &receipt)?;
    Ok(receipt)
}

#[cfg(test)]
mod tests;
