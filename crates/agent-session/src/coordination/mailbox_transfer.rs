//! Operator transfer of unread mail from a stopped session to its successor.
//!
//! Both session record locks are held from the stopped-runtime proof through
//! one registry save, so a source message leaves `unread` only together with
//! the copy the successor holds. Guarded delete holds the same source lock.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::forwarding;
use super::mailbox::{self, StoredMessage};
use super::mailbox_admission::check_capacity;
use super::remote::{Address, DELIVERY_VERSION};
use super::{
    LockedRegistry, Registry, clean_expired, incarnation, lock_registry,
    lock_registry_observational, now_epoch, timestamp,
};
use crate::cli::message_transfer::MessageTransferArgs;
use crate::{CliContext, CliError, SessionRecord};

const RESULT_VERSION: &str = "agent-session.message-transfer.v1";
/// The successor already holds a copy the source forwarded to it.
const ALREADY_FORWARDED: &str = "already-forwarded";

/// Stored on a source message in the same save that persists or finds the
/// successor's copy. A rerun rebuilds the destination id and receipt from it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct TransferRecord {
    pub destination: Address,
    pub message_id: String,
    pub persisted_at_epoch: i64,
    #[serde(default, skip_serializing_if = "super::notification_policy::is_false")]
    pub notification_suppressed: bool,
    #[serde(default, skip_serializing_if = "super::notification_policy::is_false")]
    pub already_forwarded: bool,
}

impl TransferRecord {
    fn forwarded(copy: &StoredMessage, to: &Address) -> Self {
        Self {
            destination: to.clone(),
            message_id: copy.message_id.clone(),
            persisted_at_epoch: copy.created_at_epoch,
            notification_suppressed: copy.notification_suppressed,
            already_forwarded: true,
        }
    }

    fn receipt(&self) -> Value {
        let mut receipt = json!({
            "schema_version": DELIVERY_VERSION,
            "message_id": self.message_id,
            "state": "delivered",
            "recipient": self.destination,
            "persisted_at_epoch": self.persisted_at_epoch,
        });
        if self.notification_suppressed {
            receipt["notification_suppressed"] = json!(true);
        }
        receipt
    }
}

#[derive(Serialize)]
struct Row {
    source_message_id: String,
    destination_message_id: Option<String>,
    state: &'static str,
    reason: Option<String>,
    receipt: Option<Value>,
}

impl Row {
    fn pending(source_message_id: &str, state: &'static str, reason: Option<&str>) -> Self {
        Self {
            source_message_id: source_message_id.into(),
            destination_message_id: None,
            state,
            reason: reason.map(str::to_string),
            receipt: None,
        }
    }

    fn delivered(source_message_id: &str, record: &TransferRecord) -> Self {
        Self {
            source_message_id: source_message_id.into(),
            destination_message_id: Some(record.message_id.clone()),
            state: "delivered",
            reason: record.already_forwarded.then(|| ALREADY_FORWARDED.into()),
            receipt: Some(record.receipt()),
        }
    }
}

pub(super) fn run(context: &CliContext, args: MessageTransferArgs) -> i32 {
    let format = args.format;
    super::render_coordination("message-transfer", format, transfer(context, args))
}

fn transfer(context: &CliContext, args: MessageTransferArgs) -> Result<Value, CliError> {
    // Refused before any read that could reveal another session's mail. No
    // session capability grants this: it would let one session take another's.
    if crate::non_empty_env("AGENT_SESSION_ID").is_some() {
        return Err(CliError::data(
            "message-transfer-forbidden",
            "message transfer is an operator command and cannot run inside a managed session",
            None,
        ));
    }
    let machine = crate::board::machine_identity(None, context);
    if args
        .to_machine
        .as_deref()
        .is_some_and(|target| target != machine)
    {
        return Err(CliError::data(
            "message-transfer-remote-unsupported",
            "transfer to another machine is not supported",
            None,
        ));
    }
    if args.from == args.to {
        return Err(CliError::data(
            "message-transfer-destination-invalid",
            "the successor must be a different session from the source",
            None,
        ));
    }
    // Sorted so that two transfers cannot wait on each other.
    let mut ids = [args.from.as_str(), args.to.as_str()];
    ids.sort_unstable();
    exact_record(context, ids[0])?;
    exact_record(context, ids[1])?;
    let _first = crate::acquire_session_record_lock(context, ids[0])?;
    let _second = crate::acquire_session_record_lock(context, ids[1])?;
    let source = exact_record(context, &args.from)?;
    let destination = exact_record(context, &args.to)?;
    crate::delete_recovery::stopped::verify_stopped_runtime(
        context,
        &source,
        &args.from_incarnation,
        &crate::resolve_tmux_bin(args.tmux_bin.as_deref()),
    )?;
    if incarnation(&destination).ok().as_deref() != Some(args.to_incarnation.as_str()) {
        return Err(CliError::data(
            "session-incarnation-conflict",
            "message target session was replaced",
            None,
        ));
    }

    let mut locked = if args.apply {
        lock_registry(context)?
    } else {
        lock_registry_observational(context)?
    };
    let now = now_epoch();
    if args.apply {
        clean_expired(&mut locked.registry, now);
    }
    require_live(
        context,
        &locked.registry,
        &destination,
        &args.to_incarnation,
    )?;
    let from = Address {
        machine: machine.clone(),
        session_id: source.id,
        session_incarnation: args.from_incarnation,
    };
    let to = Address {
        machine,
        session_id: destination.id,
        session_incarnation: args.to_incarnation,
    };
    let rows = if args.apply {
        commit(context, &mut locked, &from, &to, now)?
    } else {
        preview(&locked.registry, &from, &to, now)
    };

    let (exact, other): (Vec<_>, Vec<_>) = locked
        .registry
        .messages
        .iter()
        .filter(|message| {
            message.recipient_session_id == from.session_id
                && message.state == "unread"
                && message.expires_at_epoch > now
        })
        .partition(|message| message.recipient_incarnation == from.session_incarnation);
    Ok(json!({
        "schema_version": RESULT_VERSION,
        "source": from,
        "destination": to,
        "applied": args.apply,
        // Guarded delete counts unread mail of every source incarnation.
        "complete": args.apply && exact.is_empty() && other.is_empty(),
        "remaining_unread": exact.len(),
        "other_incarnation_unread": other.len(),
        "messages": rows,
    }))
}

/// A record addressed by its whole id; a unique prefix is not enough here.
fn exact_record(context: &CliContext, id: &str) -> Result<SessionRecord, CliError> {
    let record = crate::load_session_record(context, id)?;
    if record.id != id {
        return Err(CliError::runtime(
            "session-not-found",
            format!("session not found: {id}"),
            Some(json!({ "id": id })),
        ));
    }
    Ok(record)
}

fn require_live(
    context: &CliContext,
    registry: &Registry,
    destination: &SessionRecord,
    expected: &str,
) -> Result<(), CliError> {
    registry
        .brokers
        .get(&destination.id)
        .filter(|broker| {
            broker.incarnation == expected
                && broker.state == "ready"
                && super::broker::capability_available(
                    context,
                    &destination.id,
                    expected,
                    &broker.capability_digest,
                )
                && super::broker::heartbeat_fresh(
                    context,
                    &destination.id,
                    expected,
                    broker.heartbeat_epoch,
                )
        })
        .map(|_| ())
        .ok_or_else(|| {
            CliError::runtime(
                "coordination-unavailable",
                "recipient coordination broker is unavailable",
                None,
            )
        })
}

/// Unread mail of the exact source incarnation, and mail an earlier pass
/// already moved to this destination, in inbox order.
fn select(registry: &Registry, from: &Address, to: &Address, now: i64) -> Vec<StoredMessage> {
    let mut selected: Vec<_> = registry
        .messages
        .iter()
        .filter(|message| {
            message.recipient_session_id == from.session_id
                && message.recipient_incarnation == from.session_incarnation
                && ((message.state == "unread" && message.expires_at_epoch > now)
                    || message
                        .transfer
                        .as_ref()
                        .is_some_and(|record| &record.destination == to))
        })
        .cloned()
        .collect();
    selected.sort_by(|a, b| {
        (a.created_at_epoch, &a.message_id).cmp(&(b.created_at_epoch, &b.message_id))
    });
    selected
}

/// A retained copy the source forwarded to the successor, directly or through
/// others. Copying again would deliver the same message twice. A copy left
/// unhandled at an earlier successor incarnation does not count: the current
/// one cannot read it.
fn forwarded_copy<'a>(
    registry: &'a Registry,
    message: &StoredMessage,
    from: &Address,
    to: &Address,
) -> Option<&'a StoredMessage> {
    registry.messages.iter().find(|copy| {
        copy.recipient_session_id == to.session_id
            && (copy.recipient_incarnation == to.session_incarnation
                || matches!(copy.state.as_str(), "read" | "acknowledged" | "transferred"))
            && copy.body == message.body
            && copy.forwarding.as_ref().is_some_and(|provenance| {
                provenance.hops.iter().any(|hop| {
                    hop.source_message_id == message.message_id
                        && hop.forwarder.machine == from.machine
                        && hop.forwarder.session_id == from.session_id
                })
            })
    })
}

/// The same provenance rules as `message forward`, including its refusals.
fn provenance(
    registry: &Registry,
    message: &StoredMessage,
    from: &Address,
    to: &Address,
    now: i64,
) -> Result<forwarding::Provenance, CliError> {
    let request = forwarding::Request {
        message: message.message_id.clone(),
        if_revision: message.revision,
        categories: Vec::new(),
    };
    let source = forwarding::source(registry, from, &request, now)?;
    forwarding::append(source, from.clone(), to.clone(), now)
}

fn preview(registry: &Registry, from: &Address, to: &Address, now: i64) -> Vec<Row> {
    select(registry, from, to, now)
        .iter()
        .map(|message| {
            if let Some(record) = &message.transfer {
                return Row::delivered(&message.message_id, record);
            }
            if let Some(copy) = forwarded_copy(registry, message, from, to) {
                let mut row =
                    Row::pending(&message.message_id, "eligible", Some(ALREADY_FORWARDED));
                row.destination_message_id = Some(copy.message_id.clone());
                return row;
            }
            match provenance(registry, message, from, to, now) {
                Ok(_) => Row::pending(&message.message_id, "eligible", None),
                Err(error) => Row::pending(&message.message_id, "blocked", Some(error.code())),
            }
        })
        .collect()
}

/// Mark the source row as held by the successor. It is saved by the caller.
fn settle(
    registry: &mut Registry,
    message_id: &str,
    record: TransferRecord,
    now: i64,
) -> Result<(), CliError> {
    let source = registry
        .messages
        .iter_mut()
        .find(|row| row.message_id == message_id)
        .ok_or_else(mailbox::message_not_found)?;
    source.state = "transferred".into();
    source.revision = source.revision.saturating_add(1);
    source.terminal_at_epoch = Some(now);
    source.transfer = Some(record);
    Ok(())
}

/// Persist every admissible copy and its source change with one save. A refused
/// message is left exactly as it was. The pair send rate does not apply: it
/// would fail a larger handoff part-way. Recipient and registry limits do.
fn commit(
    context: &CliContext,
    locked: &mut LockedRegistry,
    from: &Address,
    to: &Address,
    now: i64,
) -> Result<Vec<Row>, CliError> {
    let percent = super::notification_policy::mailbox_alert_percent(context, &to.session_id)?;
    super::mailbox_quota::rearm(&mut locked.registry, &to.session_id, percent, now);
    let mut moved = false;
    let mut copied = false;
    let mut rows = Vec::new();
    let selected = select(&locked.registry, from, to, now);
    // Copies of one run share their admission second, so inbox order falls to
    // the message id: assign ids in the order the source held the mail.
    let mut ids: Vec<_> = selected
        .iter()
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect();
    ids.sort_unstable();
    for (message, copy_id) in selected.into_iter().zip(ids) {
        if let Some(record) = &message.transfer {
            rows.push(Row::delivered(&message.message_id, record));
            continue;
        }
        if let Some(copy) = forwarded_copy(&locked.registry, &message, from, to) {
            let record = TransferRecord::forwarded(copy, to);
            rows.push(Row::delivered(&message.message_id, &record));
            settle(&mut locked.registry, &message.message_id, record, now)?;
            moved = true;
            continue;
        }
        let provenance = match provenance(&locked.registry, &message, from, to, now) {
            Ok(provenance) => provenance,
            Err(error) => {
                rows.push(Row::pending(
                    &message.message_id,
                    "blocked",
                    Some(error.code()),
                ));
                continue;
            }
        };
        if let Err(error) = check_capacity(
            &mut locked.registry,
            &to.session_id,
            message.body_bytes,
            None,
            now,
        ) {
            rows.push(Row::pending(
                &message.message_id,
                "rejected",
                Some(error.code()),
            ));
            continue;
        }
        let record = persist_copy(
            context, locked, &message, copy_id, provenance, from, to, now,
        )?;
        rows.push(Row::delivered(&message.message_id, &record));
        settle(&mut locked.registry, &message.message_id, record, now)?;
        moved = true;
        copied = true;
    }
    if copied {
        super::mailbox_quota::admitted(
            &mut locked.registry,
            &to.session_id,
            &to.session_incarnation,
            percent,
            now,
            &mut json!({}),
        );
    }
    if moved {
        locked.save()?;
    }
    Ok(rows)
}

/// The copy carries the same body, category and expiry. Its own creation time
/// is its admission time, which inbox and wait cursors order by; the original
/// creation time stays in the provenance.
#[allow(clippy::too_many_arguments)]
fn persist_copy(
    context: &CliContext,
    locked: &mut LockedRegistry,
    message: &StoredMessage,
    copy_id: String,
    provenance: forwarding::Provenance,
    from: &Address,
    to: &Address,
    now: i64,
) -> Result<TransferRecord, CliError> {
    let mut copy = StoredMessage {
        message_id: copy_id,
        sender_session_id: from.session_id.clone(),
        sender_incarnation: from.session_incarnation.clone(),
        recipient_session_id: to.session_id.clone(),
        recipient_incarnation: to.session_incarnation.clone(),
        state: "unread".into(),
        revision: 1,
        reply_to: None,
        reply_by_epoch: None,
        reply_sent_at_epoch: None,
        reply_depth: 0,
        created_at: timestamp(now),
        created_at_epoch: now,
        remote_created_at_epoch: None,
        created_at_epoch_millis: mailbox::now_epoch_millis(),
        published_at_epoch_millis: None,
        terminal_at_epoch: None,
        forwarded_from_incarnation: None,
        forwarded_at_epoch: None,
        notification_suppressed: false,
        forwarding: Some(provenance),
        resume_carry: None,
        transfer: None,
        ..message.clone()
    };
    super::notification_policy::admit(context, &mut locked.registry, &mut copy, now)?;
    let record = TransferRecord {
        destination: to.clone(),
        message_id: copy.message_id.clone(),
        persisted_at_epoch: now,
        notification_suppressed: copy.notification_suppressed,
        already_forwarded: false,
    };
    locked.admit_message(copy);
    Ok(record)
}
