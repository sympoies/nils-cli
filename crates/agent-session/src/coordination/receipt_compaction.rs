//! Proactive compaction of finished idempotency receipts.
//!
//! Every registry write rewrites the whole file, so receipts retained for a
//! full TTL after their work finished make every later write more expensive.
//! Full registry maintenance therefore drops a receipt as soon as its outcome
//! names a message that has been terminal for one terminal-retention window, or
//! that is no longer retained. Receipts for unread or read messages, receipts
//! that name no message (claims, operations), and receipts that carry an
//! explicit replay horizon beyond the default TTL (remote receive receipts keep
//! the envelope replay window) are never compacted. Compaction is counted per
//! principal in `receipt_evictions` next to cap evictions.
//!
//! A compacted receipt leaves a compact fence (a digest prefix, the message id
//! and the original expiry) for the rest of its TTL, so a late retry of the
//! same request replays a thin outcome instead of delivering a duplicate, and a
//! different request under the same key is still refused.
use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::mailbox_admission::is_terminal;
use super::{
    CliError, IdempotencyReceipt, MAX_RECEIPTS_GLOBAL, RECEIPT_TTL_SECS, Registry,
    TERMINAL_RETENTION_SECS,
};

const DIGEST_PREFIX_LEN: usize = 16;

/// What survives of a compacted receipt. Field names are short because the
/// registry holds one entry per compacted receipt.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ReceiptFence {
    #[serde(rename = "d")]
    digest_prefix: String,
    #[serde(rename = "m")]
    message_id: String,
    #[serde(rename = "e")]
    expires_at_epoch: i64,
    /// Sender principal and incarnation of a `message-send` receipt, so the
    /// provider-incident reconciliation can match the stable key across a
    /// runtime replacement.
    #[serde(rename = "p", default, skip_serializing_if = "Option::is_none")]
    principal: Option<String>,
    #[serde(rename = "i", default, skip_serializing_if = "Option::is_none")]
    incarnation: Option<String>,
}

impl ReceiptFence {
    fn thin_outcome(&self) -> Value {
        json!({"message_id": self.message_id, "receipt_compacted": true})
    }
}

fn digest_prefix(digest: &str) -> String {
    digest.chars().take(DIGEST_PREFIX_LEN).collect()
}

/// Replay for a key whose receipt was compacted: the same request gets a thin
/// outcome naming its message, a different request is refused as for a live
/// receipt, and an unknown or expired key is a fresh request.
pub(super) fn fence_replay(
    registry: &Registry,
    receipt_key: &str,
    digest: &str,
    now: i64,
) -> Result<Option<Value>, CliError> {
    let Some(fence) = registry
        .receipt_fences
        .get(receipt_key)
        .filter(|fence| fence.expires_at_epoch > now)
    else {
        return Ok(None);
    };
    if fence.digest_prefix == digest_prefix(digest) {
        return Ok(Some(fence.thin_outcome()));
    }
    Err(CliError::data(
        "idempotency-key-reused",
        "idempotency key is already bound to another request",
        None,
    ))
}

fn finished(
    receipt: &IdempotencyReceipt,
    messages: &HashMap<&str, (&str, Option<i64>)>,
    now: i64,
) -> bool {
    if receipt.operation == super::remote_exclusion::OPERATION
        || receipt.expires_at_epoch > now.saturating_add(RECEIPT_TTL_SECS)
    {
        return false;
    }
    let Some(message_id) = receipt.outcome.get("message_id").and_then(Value::as_str) else {
        return false;
    };
    match messages.get(message_id) {
        None => true,
        Some((state, terminal_at)) => {
            is_terminal(state)
                && terminal_at
                    .is_some_and(|terminal| terminal <= now.saturating_sub(TERMINAL_RETENTION_SECS))
        }
    }
}

/// Provider-incident reconciliation for a compacted `message-send` receipt: the
/// stable key is matched across every incarnation of the sending session.
pub(super) fn sender_replay(
    registry: &Registry,
    session: &str,
    key: &str,
    digest: &str,
    now: i64,
) -> Result<Option<Value>, CliError> {
    let Some(fence) = registry
        .receipt_fences
        .iter()
        .find_map(|(stored_key, fence)| {
            (fence.expires_at_epoch > now
                && fence.principal.as_deref() == Some(session)
                && fence.incarnation.as_deref().is_some_and(|incarnation| {
                    *stored_key == super::receipt_key(session, incarnation, "message-send", key)
                }))
            .then_some(fence)
        })
    else {
        return Ok(None);
    };
    if fence.digest_prefix != digest_prefix(digest) {
        return Err(CliError::data(
            "idempotency-key-conflict",
            "authentication notification identity differs",
            None,
        ));
    }
    Ok(Some(fence.thin_outcome()))
}

/// Drop finished receipts and count them per principal. Returns whether the
/// registry changed.
pub(super) fn compact_finished(registry: &mut Registry, now: i64) -> bool {
    let Registry {
        messages,
        receipts,
        receipt_evictions,
        receipt_fences,
        ..
    } = registry;
    let messages: HashMap<&str, (&str, Option<i64>)> = messages
        .iter()
        .map(|message| {
            (
                message.message_id.as_str(),
                (message.state.as_str(), message.terminal_at_epoch),
            )
        })
        .collect();
    let fences_before = receipt_fences.len();
    receipt_fences.retain(|_, fence| fence.expires_at_epoch > now);
    let mut compacted: BTreeMap<String, u64> = BTreeMap::new();
    let mut gap = super::remote_exclusion::Coverage::default();
    receipts.retain(|key, receipt| {
        let drop = finished(receipt, &messages, now);
        if drop {
            gap.evicted(receipt, now);
            *compacted.entry(receipt.principal.clone()).or_default() += 1;
            if let Some(message_id) = receipt.outcome.get("message_id").and_then(Value::as_str) {
                receipt_fences.insert(
                    key.clone(),
                    ReceiptFence {
                        digest_prefix: digest_prefix(&receipt.digest),
                        message_id: message_id.to_string(),
                        expires_at_epoch: receipt.expires_at_epoch,
                        principal: (receipt.operation == "message-send")
                            .then(|| receipt.principal.clone()),
                        incarnation: (receipt.operation == "message-send")
                            .then(|| receipt.incarnation.clone()),
                    },
                );
            }
        }
        !drop
    });
    // Fences are bounded like receipts; the ones nearest expiry go first.
    if receipt_fences.len() > MAX_RECEIPTS_GLOBAL {
        let mut by_expiry: Vec<_> = receipt_fences
            .iter()
            .map(|(key, fence)| (fence.expires_at_epoch, key.clone()))
            .collect();
        by_expiry.sort();
        for (_, key) in by_expiry
            .into_iter()
            .take(receipt_fences.len() - MAX_RECEIPTS_GLOBAL)
        {
            receipt_fences.remove(&key);
        }
    }
    if compacted.is_empty() {
        return receipt_fences.len() != fences_before;
    }
    let cutoff = now.saturating_sub(RECEIPT_TTL_SECS);
    receipt_evictions.retain(|_, record| record.last_activity_epoch() > cutoff);
    for (principal, count) in compacted {
        let record = receipt_evictions.entry(principal).or_default();
        record.compacted = record.compacted.saturating_add(count);
        record.last_compacted_at_epoch = now;
    }
    super::remote_exclusion::save_gap(registry, gap, now);
    true
}

#[cfg(test)]
#[path = "receipt_compaction_tests.rs"]
mod tests;
