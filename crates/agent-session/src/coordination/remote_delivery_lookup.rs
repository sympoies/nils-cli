//! Resolve delivery IDs from their owning local or federated store.

use super::super::{Registry, mailbox::StoredMessage, notification};
use serde_json::{Value, json};

use crate::{CliContext, CliError};

use super::super::delegation;
use super::{invalid, lock_journal, lock_registry, now_epoch, projection};

pub(crate) fn delivery(
    context: &CliContext,
    session: &str,
    token: &str,
    id: &str,
) -> Result<Value, CliError> {
    // Remote ids live in the federation journal, so the lookup needs no registry lock.
    let (_, current) = delegation::authenticate_snapshot_first(
        context,
        session,
        token,
        delegation::Use::CapabilityOnly,
    )?;
    let locked = lock_journal(context)?;
    if let Some(item) = locked.registry.find(|item| {
        item.message_id == id
            && item.sender.principal() == session
            && item.sender.generation() == current
    }) {
        return Ok(projection(&item));
    }
    drop(locked);

    // Same-machine sends are admitted directly into the mailbox registry and
    // never create a federation journal entry. Resolve those accepted IDs from
    // the store that owns them after checking the remote outbox first.
    let mut mailbox = lock_registry(context)?;
    super::super::clean_expired(&mut mailbox.registry, now_epoch());
    if let Some(message) = mailbox.registry.messages.iter().find(|message| {
        message.message_id == id
            && message.sender_session_id == session
            && message.sender_incarnation == current
    }) {
        let mut value = serde_json::to_value(super::super::mailbox::metadata(message))
            .map_err(|_| invalid())?;
        if let Some(wake) = wake_status(context, &mailbox.registry, message) {
            value["wake"] = wake;
        }
        return Ok(value);
    }
    Err(CliError::data(
        "message-not-found",
        "delivery does not exist; verify the message ID and sender session, then retry the original send with the same idempotency key",
        None,
    ))
}

/// Project only the wake covering this authorized message. A newer attempt
/// may belong to a different sender, even on the same recipient incarnation.
pub(super) fn wake_status(
    context: &CliContext,
    registry: &Registry,
    message: &StoredMessage,
) -> Option<Value> {
    let record = crate::load_session_record(context, &message.recipient_session_id).ok()?;
    if crate::structured_runtime::for_record(&record).is_none()
        || record.runtime.as_ref()?.launch_id != message.recipient_incarnation
        || message.notification_suppressed
    {
        return None;
    }
    let receipt = registry.notifications.values().find(|receipt| {
        receipt.target_session_id == message.recipient_session_id
            && receipt.target_incarnation == message.recipient_incarnation
    })?;
    if receipt.notified_message_ids.contains(&message.message_id) {
        return Some(json!({"state":"prompt_submitted","reason":"prompt-accepted","detail":null}));
    }
    let covered = receipt.attempted_message_ids.contains(&message.message_id);
    match receipt.state.as_str() {
        "queued" | "undeliverable" if message.state == "unread" => {}
        "attempting" | "attempt_unknown" if covered => {}
        "attempting" if message.state == "unread" => {
            return Some(json!({"state":"queued","reason":"notification-pending","detail":null}));
        }
        _ => return None,
    }
    Some(json!({
        "state":receipt.state,
        "reason":receipt.last_reason.as_deref().map(notification::safe_reason),
        "detail":notification::reason_detail(receipt),
    }))
}
