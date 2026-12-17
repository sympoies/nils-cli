use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine as _;
use notify::event::{AccessKind, AccessMode, ModifyKind};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::mailbox;
use super::{CliError, clean_expired, coordination_root, now_epoch, revalidate_capability_file};
use crate::CliContext;
use crate::SessionRecord;
use crate::cli::MessageWaitArgs;

mod registry;
pub(super) use registry::WaitBudget;

// An atomic replacement can produce no filesystem event. Bound the time
// before we look for unread mail again even when the watcher stays silent.
const REGISTRY_RECHECK_INTERVAL: Duration = Duration::from_millis(500);
const CANCELLATION_CHECK_INTERVAL: Duration = Duration::from_millis(100);
const CURSOR_SCHEMA: &str = "agent-session.message-wait-any-unread.cursor.v1";
const MAX_CURSOR_BYTES: usize = 16 * 1024;
const MAX_CURSOR_IDS: usize = mailbox::MAX_SESSION_MESSAGES;
const MAX_CURSOR_ID_BYTES: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct WaitCursor {
    schema_version: String,
    recipient_session_id: String,
    recipient_incarnation: String,
    seen_message_ids: BTreeSet<String>,
}

pub(super) fn wait_with_cancellation(
    context: &CliContext,
    args: &MessageWaitArgs,
    cancelled: Option<&AtomicBool>,
) -> Result<Value, CliError> {
    let capability_file = super::mailbox::resolve_capability_file(args.capability_file.as_deref())?;
    let timeout = mailbox::parse_wait(&args.timeout)?;
    let wait = WaitBudget::new(timeout, cancelled, timeout_error);
    let (record, recipient_incarnation) =
        wait.authenticate(context, &args.session, &capability_file)?;
    let cursor = args.newer_than.as_deref().map(parse_cursor).transpose()?;
    if cursor.as_ref().is_some_and(|cursor| {
        cursor.schema_version != CURSOR_SCHEMA
            || cursor.recipient_session_id != record.id
            || cursor.recipient_incarnation != recipient_incarnation
    }) {
        return Err(cursor_invalid());
    }

    // Watch the containing directory because registry writes replace the file
    // atomically. Install the watcher before the first registry read so an
    // arrival between setup and that read is either observed or returned.
    let root = coordination_root(context)?
        .canonicalize()
        .map_err(|_| notification_error())?;
    let (events_tx, events_rx) = mpsc::channel();
    let registry_path = root.join(super::REGISTRY_FILE);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        // Reads and lock activity must not wake the waiter: rechecking the
        // registry produces those notifications itself. Always forward errors.
        if event
            .as_ref()
            .is_ok_and(|event| !changes_registry(event, &registry_path))
        {
            return;
        }
        let _ = events_tx.send(event);
    })
    .map_err(|_| notification_error())?;
    watcher
        .watch(&root, RecursiveMode::NonRecursive)
        .map_err(|_| notification_error())?;

    #[cfg(test)]
    let mut events_rx = events_rx;
    loop {
        let mut locked = match wait.lock_registry(context) {
            Ok(locked) => locked,
            // The budget expired while acquiring the lock. One final re-read
            // must not lose an arrival published within it (#4357).
            Err(error) if error.code() == "wait-timeout" => {
                return final_arrival(
                    context,
                    &wait,
                    &record,
                    &recipient_incarnation,
                    cursor.as_ref(),
                    &capability_file,
                );
            }
            Err(error) => return Err(error),
        };
        let registry_changed = clean_expired(&mut locked.registry, now_epoch());
        revalidate_capability_file(
            context,
            &locked.registry,
            &record,
            &recipient_incarnation,
            &capability_file,
        )?;

        let (rows, seen_message_ids) = collect_arrival(
            &locked.registry,
            &record,
            &recipient_incarnation,
            cursor.as_ref(),
            wait.deadline_epoch_millis(),
        );

        if !rows.is_empty() {
            let cursor = WaitCursor {
                schema_version: CURSOR_SCHEMA.to_string(),
                recipient_session_id: record.id.clone(),
                recipient_incarnation: recipient_incarnation.clone(),
                seen_message_ids,
            };
            if registry_changed {
                locked.save()?;
            }
            return Ok(json!({
                "schema_version": "agent-session.message-wait-any-unread.v1",
                "status": "arrived",
                "messages": rows,
                "cursor": encode_cursor(&cursor)?,
            }));
        }
        if registry_changed {
            locked.save()?;
        }
        drop(locked);

        #[cfg(test)]
        super::mailbox_wait_contention_tests::install_silent_watcher(&mut events_rx);

        let remaining = wait.remaining();
        if remaining.is_zero() {
            return final_arrival(
                context,
                &wait,
                &record,
                &recipient_incarnation,
                cursor.as_ref(),
                &capability_file,
            );
        }
        let wait_duration = if cancelled.is_some() {
            remaining.min(CANCELLATION_CHECK_INTERVAL)
        } else {
            remaining.min(REGISTRY_RECHECK_INTERVAL)
        };
        match events_rx.recv_timeout(wait_duration) {
            Ok(Ok(_event)) => {}
            Ok(Err(_)) => return Err(notification_error()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(notification_error()),
        }
    }
}

/// One final re-read at an exhausted deadline. An arrival published within
/// the budget must be returned even when the notification stream was silent
/// until then (#4357): the loop's last `recv_timeout` consumed the remaining
/// budget, and a plain timeout return would skip the registry read that
/// would have observed the arrival. This final read never waits for the lock.
///
/// This read re-runs capability revalidation exactly like the loop body: a
/// deadline read must not carry weaker authority than an iteration read.
/// Revocation stops the broker and clears its capability digest but retains
/// the recipient's unread rows, so without this check a session revoked while
/// the wait was in flight could drain that retained mail here even though the
/// loop would have refused it on the next iteration. Revalidation passes for
/// a live broker and refuses only a dead or revoked one, so a bounded wait
/// still owes its caller the `wait-timeout` outcome whenever authority holds.
fn final_arrival(
    context: &CliContext,
    wait: &WaitBudget,
    record: &SessionRecord,
    recipient_incarnation: &str,
    cursor: Option<&WaitCursor>,
    capability_file: &Path,
) -> Result<Value, CliError> {
    let mut locked = wait.lock_registry_final(context)?;
    // Expire stale mail for the filter without persisting: the deadline has
    // passed, so this read writes nothing back.
    clean_expired(&mut locked.registry, now_epoch());
    revalidate_capability_file(
        context,
        &locked.registry,
        record,
        recipient_incarnation,
        capability_file,
    )?;
    let (rows, seen_message_ids) = collect_arrival(
        &locked.registry,
        record,
        recipient_incarnation,
        cursor,
        wait.deadline_epoch_millis(),
    );
    if rows.is_empty() {
        return Err(timeout_error());
    }
    let cursor = WaitCursor {
        schema_version: CURSOR_SCHEMA.to_string(),
        recipient_session_id: record.id.clone(),
        recipient_incarnation: recipient_incarnation.to_string(),
        seen_message_ids,
    };
    Ok(json!({
        "schema_version": "agent-session.message-wait-any-unread.v1",
        "status": "arrived",
        "messages": rows,
        "cursor": encode_cursor(&cursor)?,
    }))
}

/// Collect the unread arrivals a wait must return: messages for this
/// recipient incarnation that are still unread, were published at or before
/// the wait's deadline, and were not already delivered through the cursor.
/// The deadline bound keeps the final deadline read (#4357) from delivering
/// mail a waiter descheduled across expiry published after its budget; the
/// loop observes the same bound, so no read path outruns it. A row carrying
/// a publication stamp (#4863) is bound by that stamp, which the commit
/// samples as it begins after every admission step; rows written before the
/// stamp existed keep the created-time bound. Returns the metadata rows and
/// the updated seen-id set for the response cursor.
fn collect_arrival(
    registry: &super::Registry,
    record: &SessionRecord,
    recipient_incarnation: &str,
    cursor: Option<&WaitCursor>,
    deadline_epoch_millis: i64,
) -> (Vec<mailbox::MessageMetadata>, BTreeSet<String>) {
    let current_unread_ids: BTreeSet<_> = registry
        .messages
        .iter()
        .filter(|message| is_recipient_unread(message, record, recipient_incarnation))
        .map(|message| message.message_id.clone())
        .collect();
    let mut seen_message_ids: BTreeSet<_> = cursor
        .map(|cursor| cursor.seen_message_ids.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|message_id| current_unread_ids.contains(message_id))
        .collect();
    let unread: Vec<_> = registry
        .messages
        .iter()
        .filter(|message| {
            is_recipient_unread(message, record, recipient_incarnation)
                && message.created_at_epoch_millis <= deadline_epoch_millis
                && message
                    .published_at_epoch_millis
                    .is_none_or(|published| published <= deadline_epoch_millis)
                && !seen_message_ids.contains(&message.message_id)
        })
        .collect();
    let rows: Vec<_> = unread
        .iter()
        .map(|message| {
            seen_message_ids.insert(message.message_id.clone());
            mailbox::metadata(message)
        })
        .collect();
    (rows, seen_message_ids)
}

fn is_recipient_unread(
    message: &mailbox::StoredMessage,
    record: &SessionRecord,
    recipient_incarnation: &str,
) -> bool {
    message.recipient_session_id == record.id
        && message.recipient_incarnation == recipient_incarnation
        && message.state == "unread"
}

fn changes_registry(event: &Event, registry_path: &std::path::Path) -> bool {
    event.paths.iter().any(|path| path == registry_path)
        && matches!(
            event.kind,
            EventKind::Create(_)
                | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_))
                | EventKind::Access(AccessKind::Close(AccessMode::Write))
        )
}

fn encode_cursor(cursor: &WaitCursor) -> Result<String, CliError> {
    if cursor.seen_message_ids.len() > MAX_CURSOR_IDS
        || cursor.seen_message_ids.iter().any(|id| {
            id.is_empty() || id.len() > MAX_CURSOR_ID_BYTES || id.chars().any(char::is_control)
        })
    {
        return Err(cursor_invalid());
    }
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(cursor).expect("wait cursor serializes"));
    if encoded.len() > MAX_CURSOR_BYTES {
        return Err(cursor_invalid());
    }
    Ok(encoded)
}

fn parse_cursor(value: &str) -> Result<WaitCursor, CliError> {
    if value.is_empty() || value.len() > MAX_CURSOR_BYTES {
        return Err(cursor_invalid());
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| cursor_invalid())?;
    let cursor: WaitCursor = serde_json::from_slice(&bytes).map_err(|_| cursor_invalid())?;
    if cursor.seen_message_ids.len() > MAX_CURSOR_IDS
        || cursor.seen_message_ids.iter().any(|id| {
            id.is_empty() || id.len() > MAX_CURSOR_ID_BYTES || id.chars().any(char::is_control)
        })
        || cursor.recipient_session_id.is_empty()
        || cursor.recipient_session_id.len() > MAX_CURSOR_ID_BYTES
        || cursor.recipient_incarnation.is_empty()
        || cursor.recipient_incarnation.len() > MAX_CURSOR_ID_BYTES
        || cursor.recipient_session_id.chars().any(char::is_control)
        || cursor.recipient_incarnation.chars().any(char::is_control)
    {
        return Err(cursor_invalid());
    }
    Ok(cursor)
}

fn cursor_invalid() -> CliError {
    CliError::data("cursor-invalid", "message wait cursor is invalid", None)
}

fn notification_error() -> CliError {
    CliError::runtime(
        "wait-notification-error",
        "message wait could not monitor mailbox changes",
        Some(json!({
            "retryable": true,
            "next_action": "retry_wait",
            "recovery": {"kind": "recreate_wait"}
        })),
    )
}

fn timeout_error() -> CliError {
    CliError::unavailable(
        "wait-timeout",
        "message wait reached its bounded timeout",
        Some(json!({
            "retryable": true,
            "next_action": "retry_wait",
            "recovery": {"kind": "same_cursor"}
        })),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{WaitCursor, encode_cursor, notification_error, parse_cursor, timeout_error};
    use pretty_assertions::assert_eq;

    #[test]
    fn registry_event_filter_ignores_reads_locks_and_unrelated_writes() {
        use notify::event::{CreateKind, DataChange, RenameMode};
        use notify::{Event, EventKind};
        let registry = std::path::Path::new("/fixture/coordination/registry.json");
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Modify(super::ModifyKind::Data(DataChange::Any)),
            EventKind::Modify(super::ModifyKind::Name(RenameMode::To)),
            EventKind::Access(super::AccessKind::Close(super::AccessMode::Write)),
        ] {
            assert!(super::changes_registry(
                &Event::new(kind).add_path(registry.into()),
                registry
            ));
            assert!(!super::changes_registry(
                &Event::new(kind).add_path("/fixture/coordination/registry.lock".into()),
                registry
            ));
        }
        for kind in [
            EventKind::Access(super::AccessKind::Read),
            EventKind::Access(super::AccessKind::Open(super::AccessMode::Read)),
            EventKind::Access(super::AccessKind::Close(super::AccessMode::Read)),
            EventKind::Modify(super::ModifyKind::Metadata(
                notify::event::MetadataKind::Any,
            )),
        ] {
            assert!(!super::changes_registry(
                &Event::new(kind).add_path(registry.into()),
                registry
            ));
        }
    }

    #[test]
    fn cursor_round_trips_recipient_binding_and_seen_ids() {
        let cursor = WaitCursor {
            schema_version: super::CURSOR_SCHEMA.to_string(),
            recipient_session_id: "recipient-session".to_string(),
            recipient_incarnation: "recipient-incarnation".to_string(),
            seen_message_ids: BTreeSet::from(["0d2d87fc-7ec2-4b92-a248-4ed17ea2d407".to_string()]),
        };
        let decoded = parse_cursor(&encode_cursor(&cursor).unwrap()).unwrap();
        assert_eq!(decoded.schema_version, cursor.schema_version);
        assert_eq!(decoded.recipient_session_id, cursor.recipient_session_id);
        assert_eq!(decoded.recipient_incarnation, cursor.recipient_incarnation);
        assert_eq!(decoded.seen_message_ids, cursor.seen_message_ids);
    }

    #[test]
    fn cursor_rejects_malformed_values() {
        assert!(parse_cursor("not-a-cursor").is_err());
        assert!(parse_cursor(&"A".repeat(super::MAX_CURSOR_BYTES + 1)).is_err());
        let too_many = WaitCursor {
            schema_version: super::CURSOR_SCHEMA.to_string(),
            recipient_session_id: "recipient-session".to_string(),
            recipient_incarnation: "recipient-incarnation".to_string(),
            seen_message_ids: (0..=super::MAX_CURSOR_IDS)
                .map(|index| format!("message-{index}"))
                .collect(),
        };
        assert_eq!(
            encode_cursor(&too_many).unwrap_err().code(),
            "cursor-invalid"
        );
    }

    #[test]
    fn recoverable_wait_errors_expose_typed_recovery_details() {
        for error in [timeout_error(), notification_error()] {
            let data = error.into_inner();
            let details = data.details.expect("recovery details");
            assert_eq!(details["retryable"].as_bool(), Some(true));
            assert_eq!(details["next_action"].as_str(), Some("retry_wait"));
            assert!(details["recovery"].is_object());
            assert!(data.message.contains("wait"));
            assert!(!data.message.contains('/'));
            assert_eq!(
                data.exit_code,
                if data.code == "wait-timeout" { 69 } else { 1 }
            );
        }
    }
}
