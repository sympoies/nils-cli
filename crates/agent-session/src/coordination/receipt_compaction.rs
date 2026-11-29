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
use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use super::{IdempotencyReceipt, RECEIPT_TTL_SECS, Registry, TERMINAL_RETENTION_SECS};

fn finished(
    receipt: &IdempotencyReceipt,
    messages: &HashMap<&str, (&str, Option<i64>)>,
    now: i64,
) -> bool {
    if receipt.expires_at_epoch > now.saturating_add(RECEIPT_TTL_SECS) {
        return false;
    }
    let Some(message_id) = receipt.outcome.get("message_id").and_then(Value::as_str) else {
        return false;
    };
    match messages.get(message_id) {
        None => true,
        Some((state, terminal_at)) => {
            matches!(*state, "acknowledged" | "expired" | "deleted")
                && terminal_at
                    .is_some_and(|terminal| terminal <= now.saturating_sub(TERMINAL_RETENTION_SECS))
        }
    }
}

/// Drop finished receipts and count them per principal. Returns whether the
/// registry changed.
pub(super) fn compact_finished(registry: &mut Registry, now: i64) -> bool {
    let Registry {
        messages,
        receipts,
        receipt_evictions,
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
    let mut compacted: BTreeMap<String, u64> = BTreeMap::new();
    receipts.retain(|_, receipt| {
        let drop = finished(receipt, &messages, now);
        if drop {
            *compacted.entry(receipt.principal.clone()).or_default() += 1;
        }
        !drop
    });
    if compacted.is_empty() {
        return false;
    }
    let cutoff = now.saturating_sub(RECEIPT_TTL_SECS);
    receipt_evictions.retain(|_, record| record.last_activity_epoch() > cutoff);
    for (principal, count) in compacted {
        let record = receipt_evictions.entry(principal).or_default();
        record.compacted = record.compacted.saturating_add(count);
        record.last_compacted_at_epoch = now;
    }
    true
}

#[cfg(test)]
#[path = "receipt_compaction_tests.rs"]
mod tests;
