//! Mailbox admission limits, shared by every path that persists a message.
use super::Registry;
use super::mailbox::{MAX_SESSION_BYTES, MAX_SESSION_MESSAGES, counts_toward_quota};
use crate::CliError;

const PAIR_RATE_PER_MINUTE: usize = 30;
const PAIR_BURST: usize = 10;

/// Terminal mail is retained history: it is never delivered or handled again.
pub(super) fn is_terminal(state: &str) -> bool {
    matches!(
        state,
        "acknowledged" | "expired" | "deleted" | "transferred"
    )
}

pub(super) fn check_pair_rate(
    registry: &Registry,
    sender_session_id: &str,
    recipient_id: &str,
    now: i64,
    now_millis: i64,
) -> Result<(), CliError> {
    let pair_recent = registry
        .messages
        .iter()
        .filter(|message| {
            message.sender_session_id == sender_session_id
                && message.recipient_session_id == recipient_id
                && message.created_at_epoch > now.saturating_sub(60)
        })
        .count();
    if pair_recent >= PAIR_RATE_PER_MINUTE {
        return Err(CliError::data(
            "rate-limited",
            "coordination message rate limit exceeded",
            None,
        ));
    }
    let pair_burst = registry
        .messages
        .iter()
        .filter(|message| {
            message.sender_session_id == sender_session_id
                && message.recipient_session_id == recipient_id
                && message.created_at_epoch_millis > now_millis.saturating_sub(1_000)
        })
        .count();
    if pair_burst >= PAIR_BURST {
        return Err(CliError::data(
            "rate-limited",
            "coordination message burst limit exceeded",
            None,
        ));
    }
    Ok(())
}

pub(super) fn check_capacity(
    registry: &mut Registry,
    recipient_id: &str,
    body_bytes: usize,
    keep_message_id: Option<&str>,
    now: i64,
) -> Result<(), CliError> {
    // Acknowledged and expired messages are retained only for idempotency and
    // audit; they never count toward the per-recipient quota.
    let live_for_recipient: Vec<_> = registry
        .messages
        .iter()
        .filter(|message| {
            message.recipient_session_id == recipient_id && counts_toward_quota(message, now)
        })
        .collect();
    let recipient_count = live_for_recipient.len();
    let recipient_bytes: usize = live_for_recipient
        .iter()
        .map(|message| message.body_bytes)
        .sum();
    let registry_bytes = registry_message_bytes(registry);
    if registry_bytes.saturating_add(body_bytes) > super::MAX_REGISTRY_BYTES as usize {
        // Retained terminal bodies must not starve live delivery: reclaim the
        // oldest ones before refusing.
        evict_terminal_messages(registry, body_bytes, keep_message_id);
    }
    let registry_bytes = registry_message_bytes(registry);
    let refuse = |quota, count, limit| {
        Err(super::quota_exceeded(
            "coordination mailbox quota exceeded",
            quota,
            count,
            limit,
        ))
    };
    if recipient_count >= MAX_SESSION_MESSAGES {
        return refuse("recipient-messages", recipient_count, MAX_SESSION_MESSAGES);
    }
    if recipient_bytes.saturating_add(body_bytes) > MAX_SESSION_BYTES {
        return refuse(
            "recipient-bytes",
            recipient_bytes.saturating_add(body_bytes),
            MAX_SESSION_BYTES,
        );
    }
    // Mirror the enforced whole-registry cap (`super::MAX_REGISTRY_BYTES`,
    // 68 MiB) so a send is refused before the persisted registry can exceed it.
    if registry_bytes.saturating_add(body_bytes) > super::MAX_REGISTRY_BYTES as usize {
        return refuse(
            "registry-message-bytes",
            registry_bytes.saturating_add(body_bytes),
            super::MAX_REGISTRY_BYTES as usize,
        );
    }
    Ok(())
}

fn registry_message_bytes(registry: &Registry) -> usize {
    registry
        .messages
        .iter()
        .filter(|message| message.state != "deleted")
        .map(|message| message.body_bytes)
        .sum()
}

fn evict_terminal_messages(
    registry: &mut Registry,
    body_bytes: usize,
    keep_message_id: Option<&str>,
) {
    let cap = super::MAX_REGISTRY_BYTES as usize;
    let mut total = registry_message_bytes(registry);
    let mut terminal: Vec<_> = registry
        .messages
        .iter()
        .filter(|message| {
            matches!(
                message.state.as_str(),
                "acknowledged" | "expired" | "transferred"
            ) && Some(message.message_id.as_str()) != keep_message_id
        })
        .map(|message| {
            (
                message.terminal_at_epoch.unwrap_or(0),
                message.message_id.clone(),
                message.body_bytes,
            )
        })
        .collect();
    terminal.sort();
    let mut evicted = std::collections::BTreeSet::new();
    for (_, message_id, bytes) in terminal {
        if total.saturating_add(body_bytes) <= cap {
            break;
        }
        total = total.saturating_sub(bytes);
        evicted.insert(message_id);
    }
    registry
        .messages
        .retain(|message| !evicted.contains(&message.message_id));
    registry
        .notifications
        .retain(|key, _| !evicted.contains(key));
}
