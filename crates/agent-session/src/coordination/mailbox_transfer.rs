//! Operator transfer of unread mail from a stopped session to its successor.
//!
//! The source record lock, which guarded delete also takes, is held from the
//! stopped-runtime proof through one registry save. A local successor's lock is
//! held with it, so a source message leaves `unread` only together with the
//! copy the successor holds. A successor on another machine is reached through
//! the federation journal, and the source changes only after its receipt.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::forwarding;
use super::mailbox::{self, StoredMessage};
use super::mailbox_admission::check_capacity;
use super::remote::transfer::{Draft, Held, Ledger};
use super::remote::{Address, DELIVERY_VERSION, Origin};
use super::{
    LockedRegistry, Registry, clean_expired, incarnation, lock_registry,
    lock_registry_observational, now_epoch, timestamp,
};
use crate::cli::message_transfer::MessageTransferArgs;
use crate::{CliContext, CliError, SessionRecord};

const RESULT_VERSION: &str = "agent-session.message-transfer.v1";
/// The successor already holds a copy the source forwarded to it.
const ALREADY_FORWARDED: &str = "already-forwarded";
/// Another successor holds or may hold a copy.
const DESTINATION_CONFLICT: &str = "message-transfer-destination-conflict";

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

    fn copy(
        source_message_id: &str,
        destination_message_id: String,
        state: &'static str,
        reason: Option<String>,
    ) -> Self {
        Self {
            source_message_id: source_message_id.into(),
            destination_message_id: Some(destination_message_id),
            state,
            reason,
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
    let remote = remote_machines(context, args.to_machine.as_deref(), &machine)?;
    if remote.is_none() && args.from == args.to {
        return Err(destination_invalid(
            "the successor must be a different session from the source",
        ));
    }
    // A successor on another machine has no record here. Sorted so that two
    // transfers cannot wait on each other.
    let mut ids = vec![args.from.as_str()];
    if remote.is_none() {
        ids.push(&args.to);
        ids.sort_unstable();
    }
    for id in &ids {
        exact_record(context, id)?;
    }
    let _locks = ids
        .iter()
        .map(|id| crate::acquire_session_record_lock(context, id))
        .collect::<Result<Vec<_>, _>>()?;
    let source = exact_record(context, &args.from)?;
    crate::delete_recovery::stopped::verify_stopped_runtime(
        context,
        &source,
        &args.from_incarnation,
        &crate::resolve_tmux_bin(args.tmux_bin.as_deref()),
    )?;
    let destination = match &remote {
        Some(_) => None,
        None => Some(exact_record(context, &args.to)?),
    };
    if destination
        .as_ref()
        .is_some_and(|record| incarnation(record).ok().as_ref() != Some(&args.to_incarnation))
    {
        return Err(CliError::data(
            "session-incarnation-conflict",
            "message target session was replaced",
            None,
        ));
    }
    let (source_machine, destination_machine) =
        remote.clone().unwrap_or_else(|| (machine.clone(), machine));
    let from = Address {
        machine: source_machine,
        session_id: source.id,
        session_incarnation: args.from_incarnation,
    };
    let to = Address {
        machine: destination_machine,
        session_id: args.to,
        session_incarnation: args.to_incarnation,
    };
    if !Origin::Session(to.clone()).valid() {
        return Err(destination_invalid("the successor address is incomplete"));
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
    if let Some(destination) = &destination {
        require_live(
            context,
            &locked.registry,
            destination,
            &to.session_incarnation,
        )?;
    }
    let mut ledger = Ledger::open(context)?;
    let rows = match (&remote, args.apply) {
        (Some(_), apply) => queue(&mut locked, &mut ledger, &from, &to, apply, now)?,
        (None, true) => commit(context, &mut locked, &ledger, &from, &to, now)?,
        (None, false) => preview(&locked.registry, &ledger, &from, &to, now),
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

fn destination_invalid(message: &str) -> CliError {
    CliError::data("message-transfer-destination-invalid", message, None)
}

/// The source and destination machines when the successor is on another one.
/// The local daemon's name for this machine is the one its relay accepts.
fn remote_machines(
    context: &CliContext,
    target: Option<&str>,
    machine: &str,
) -> Result<Option<(String, String)>, CliError> {
    let Some(target) = target.filter(|target| *target != machine) else {
        return Ok(None);
    };
    let local = super::remote::daemon_endpoint(context)?.1.ok_or_else(|| {
        CliError::runtime(
            "remote-messaging-unavailable",
            "the local daemon does not name its machine",
            None,
        )
    })?;
    Ok((local != target).then(|| (local, target.to_string())))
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

pub(super) fn require_live(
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

fn preview(
    registry: &Registry,
    ledger: &Ledger,
    from: &Address,
    to: &Address,
    now: i64,
) -> Vec<Row> {
    select(registry, from, to, now)
        .iter()
        .map(|message| {
            if let Some(record) = &message.transfer {
                return Row::delivered(&message.message_id, record);
            }
            if matches!(ledger.held(from, to, &message.message_id), Held::Elsewhere) {
                return Row::pending(&message.message_id, "blocked", Some(DESTINATION_CONFLICT));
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

/// Copies of one run share their admission second, so inbox order falls to the
/// message id: assign ids in the order the source held the mail.
fn ordered_ids(count: usize) -> Vec<String> {
    let mut ids: Vec<_> = (0..count)
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect();
    ids.sort_unstable();
    ids
}

/// Queue mail for a successor on another machine, and mark what the journal
/// shows as persisted there. Nothing leaves `unread` before its receipt.
fn queue(
    locked: &mut LockedRegistry,
    ledger: &mut Ledger,
    from: &Address,
    to: &Address,
    apply: bool,
    now: i64,
) -> Result<Vec<Row>, CliError> {
    let mut moved = false;
    let mut rows = Vec::new();
    let selected = select(&locked.registry, from, to, now);
    let ids = ordered_ids(selected.len());
    for (message, copy_id) in selected.into_iter().zip(ids) {
        let source_id = message.message_id.as_str();
        if let Some(record) = &message.transfer {
            rows.push(Row::delivered(source_id, record));
            continue;
        }
        let row = match ledger.held(from, to, source_id) {
            Held::Delivered {
                message_id,
                persisted_at_epoch,
                notification_suppressed,
                forwarded,
            } => {
                let record = TransferRecord {
                    destination: to.clone(),
                    message_id,
                    persisted_at_epoch,
                    notification_suppressed,
                    already_forwarded: forwarded,
                };
                let row = Row::delivered(source_id, &record);
                if apply {
                    settle(&mut locked.registry, source_id, record, now)?;
                    moved = true;
                }
                row
            }
            Held::Queued { message_id } => Row::copy(source_id, message_id, "queued", None),
            Held::Elsewhere => Row::pending(source_id, "blocked", Some(DESTINATION_CONFLICT)),
            Held::Unknown {
                message_id,
                reason,
                replayable,
            } => {
                if apply && replayable {
                    match ledger.resend(locked, &message_id, message.body.clone(), now) {
                        Ok(()) => Row::copy(source_id, message_id, "queued", None),
                        Err(error) => Row::copy(
                            source_id,
                            message_id,
                            "delivery-unknown",
                            Some(error.code().into()),
                        ),
                    }
                } else {
                    Row::copy(source_id, message_id, "delivery-unknown", reason)
                }
            }
            Held::Nowhere {
                refused: Some((message_id, reason)),
            } if !apply => Row::copy(source_id, message_id, "rejected", reason),
            Held::Nowhere { .. } => match provenance(&locked.registry, &message, from, to, now) {
                Err(error) => Row::pending(source_id, "blocked", Some(error.code())),
                Ok(_) if !apply => Row::pending(source_id, "eligible", None),
                Ok(forwarding) => {
                    let draft = Draft {
                        source_message_id: source_id.into(),
                        message_id: copy_id.clone(),
                        body: message.body.clone(),
                        category: message.category,
                        expires_at_epoch: message.expires_at_epoch,
                        forwarding,
                    };
                    match ledger.send(locked, from, to, draft, now) {
                        Ok(()) => Row::copy(source_id, copy_id, "queued", None),
                        Err(error) if error.code() == "quota-exceeded" => {
                            Row::pending(source_id, "rejected", Some(error.code()))
                        }
                        Err(error) => return Err(error),
                    }
                }
            },
        };
        rows.push(row);
    }
    if moved {
        locked.save()?;
    }
    Ok(rows)
}

/// Persist every admissible copy and its source change with one save. A refused
/// message is left exactly as it was. The pair send rate does not apply: it
/// would fail a larger handoff part-way. Recipient and registry limits do.
fn commit(
    context: &CliContext,
    locked: &mut LockedRegistry,
    ledger: &Ledger,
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
    let ids = ordered_ids(selected.len());
    for (message, copy_id) in selected.into_iter().zip(ids) {
        if let Some(record) = &message.transfer {
            rows.push(Row::delivered(&message.message_id, record));
            continue;
        }
        if matches!(ledger.held(from, to, &message.message_id), Held::Elsewhere) {
            rows.push(Row::pending(
                &message.message_id,
                "blocked",
                Some(DESTINATION_CONFLICT),
            ));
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

/// Apply the same eligibility rules as native preview under the pinned
/// registry. The wire projection cannot serialize a StoredMessage.
pub(super) fn evidence(
    context: &CliContext,
    registry: &Registry,
    op: &super::handover::participant::Operation,
) -> Result<Value, CliError> {
    let address = |id: &super::handover::Identity| Address {
        machine: id.machine.clone(),
        session_id: id.session_id.clone(),
        session_incarnation: id.session_incarnation.clone(),
    };
    let from = address(&op.source);
    let to = address(&op.destination);
    let now = now_epoch();
    let ledger = Ledger::open(context)?;
    let rows = preview(registry, &ledger, &from, &to, now);
    let mut messages = Vec::new();
    for (row, message) in rows.into_iter().zip(select(registry, &from, &to, now)) {
        let mut projected = json!(row);
        projected["source_revision"] = json!(message.revision);
        messages.push(projected);
    }
    let (mut remaining, mut other) = (0usize, 0usize);
    for m in &registry.messages {
        if m.recipient_session_id == from.session_id
            && m.state == "unread"
            && m.expires_at_epoch > now
        {
            if m.recipient_incarnation == from.session_incarnation {
                remaining += 1;
            } else {
                other += 1;
            }
        }
    }
    Ok(json!({"messages":messages,"remaining_unread":remaining,"other_incarnation_unread":other}))
}
