use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cli::{
    MessageAckArgs, MessageCategory, MessageForwardArgs, MessageInboxArgs, MessageReminderArgs,
    MessageReplyArgs, MessageSendArgs, MessageShowArgs, MessageWaitArgs,
};
use crate::metadata::send_labels::Label;
use crate::{CliContext, CliError};

use super::{
    Registry, authenticate_from_file, clean_expired, idempotency_replay, incarnation, json_value,
    lock_registry, now_epoch, request_digest, revalidate_capability_file, store_receipt, timestamp,
};

const MESSAGE_VERSION: &str = "agent-session.message.v1";
pub(super) const BODY_MAX_BYTES: usize = 16 * 1024;
pub(super) const BODY_SOURCE_INVALID_MESSAGE: &str =
    "body file must be a readable regular file; symbolic links are not supported";
const DEFAULT_EXPIRY_SECS: i64 = 24 * 60 * 60;
pub(super) const MAX_EXPIRY_SECS: i64 = 7 * 24 * 60 * 60;
pub(super) const MAX_SESSION_MESSAGES: usize = 256;
pub(super) const MAX_SESSION_BYTES: usize = 4 * 1024 * 1024;
const PAIR_RATE_PER_MINUTE: usize = 30;
const PAIR_BURST: usize = 10;
const CURSOR_TTL_SECS: i64 = 60 * 60;
const MAX_CURSORS: usize = 4_096;
const MAX_PRINCIPAL_CURSORS: usize = 128;
const DEFAULT_PAGE: usize = 50;
const MAX_PAGE: usize = 100;
const MAX_WAIT_SECS: u64 = 60;
pub(super) const MAX_REPLY_DEPTH: u8 = 16;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StoredMessage {
    pub schema_version: String,
    pub message_id: String,
    pub sender_session_id: String,
    pub sender_incarnation: String,
    pub recipient_session_id: String,
    pub recipient_incarnation: String,
    pub state: String,
    pub revision: u64,
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_by_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_sent_at_epoch: Option<i64>,
    pub reply_depth: u8,
    pub created_at: String,
    pub created_at_epoch: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_created_at_epoch: Option<i64>,
    #[serde(default)]
    pub created_at_epoch_millis: i64,
    /// Registry publication stamp in epoch milliseconds: sampled by the
    /// commit operation as it begins, after every admission step and under
    /// the registry lock, so the wait deadline gate binds eligibility to
    /// committed publication rather than to the earlier created-time sample
    /// (sympoies/nils-cli#4863). Rows written before this stamp existed omit
    /// it and keep the created-time bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at_epoch_millis: Option<i64>,
    pub expires_at: String,
    pub expires_at_epoch: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_at_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_from_incarnation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_at_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<MessageCategory>,
    #[serde(default, skip_serializing_if = "super::notification_policy::is_false")]
    pub notification_suppressed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarding: Option<super::forwarding::Provenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_carry: Option<ResumeCarry>,
    pub body_bytes: usize,
    pub body: String,
}

/// Same-session resume continuity audit (`sympoies/nils-cli#2302`).
///
/// Written only when a verified resume replaced the exact predecessor
/// incarnation. Sender, creation time, expiry and category are never changed;
/// this records which incarnations held the message and when it last moved.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ResumeCarry {
    pub original_recipient_incarnation: String,
    pub from_incarnation: String,
    pub carry_count: u32,
    pub carried_at: String,
    pub carried_at_epoch: i64,
}

/// Incarnation-free projection for the authenticated recipient.
#[derive(Clone, Debug, Serialize)]
struct ResumeCarryView {
    carry_count: u32,
    carried_at: String,
    carried_at_epoch: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct InboxCursor {
    pub recipient_session_id: String,
    pub recipient_incarnation: String,
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<MessageCategory>,
    pub after_created_at_epoch: i64,
    pub after_message_id: String,
    pub expires_at_epoch: i64,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct MessageMetadata {
    category: MessageCategory,
    notification_suppressed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    forwarding: Option<super::forwarding::Provenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resume_carry: Option<ResumeCarryView>,
    schema_version: String,
    message_id: String,
    sender: Value,
    recipient_session_id: String,
    state: String,
    revision: u64,
    reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_by: Option<String>,
    created_at: String,
    expires_at: String,
    body_bytes: usize,
}

#[derive(Debug, Serialize)]
struct RelatedMetadata {
    #[serde(flatten)]
    metadata: MessageMetadata,
    #[serde(flatten)]
    relation: super::mailbox_sender_relation::View,
}

fn related_metadata(
    message: &StoredMessage,
    relations: &super::mailbox_sender_relation::SenderRelations,
) -> RelatedMetadata {
    RelatedMetadata {
        metadata: metadata(message),
        relation: relations.view(message),
    }
}

#[derive(Debug, Serialize)]
struct MessageBodyView {
    #[serde(flatten)]
    metadata: RelatedMetadata,
    body: MessageBody,
}

#[derive(Clone, Debug, Serialize)]
struct MessageBody {
    classification: &'static str,
    text: String,
}

pub(crate) fn send(context: &CliContext, mut args: MessageSendArgs) -> Result<Value, CliError> {
    // Move the expectation out so it can be borrowed while the rest of args is routed.
    let expectation = args.expect_label.take();
    let label = expectation.as_deref().map(Label::parse).transpose()?;
    let Some(recipient) = args.to_session.take() else {
        if label.is_some() {
            return Err(label_unsupported());
        }
        return super::service_reply::cli_send(context, args);
    };
    // A machine that names this host is the local mailbox, never the federation outbox.
    let local_machine = crate::board::machine_identity(None, context);
    if args
        .to_machine
        .as_deref()
        .is_some_and(|machine| machine != local_machine)
    {
        return super::remote::cli_send(context, args, &recipient, label.as_ref());
    }
    send_impl(context, args, &recipient, label)
}

fn label_unsupported() -> CliError {
    CliError::unavailable(
        "send-label-unsupported",
        "delivery label expectations require a session destination",
        None,
    )
}

fn send_impl(
    context: &CliContext,
    args: MessageSendArgs,
    recipient: &str,
    label: Option<Label<'_>>,
) -> Result<Value, CliError> {
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    let machine = crate::board::machine_identity(None, context);
    let (record, sender_incarnation) = super::delegation::authenticate_file(
        context,
        &args.from_session,
        Some(&capability_file),
        super::delegation::Use::LocalMessageSend {
            machine: &machine,
            recipient,
        },
        true,
    )?;
    let body = read_body(&args.body_file)?;
    send_authenticated(
        context,
        &record.id,
        &sender_incarnation,
        recipient,
        body,
        args.reply_to,
        args.expires_in.as_deref(),
        args.reply_by.as_deref(),
        args.idempotency_key,
        "message-send",
        &capability_file,
        None,
        None,
        None,
        None,
        args.category,
        None,
        label,
    )
}

pub(crate) fn forward(context: &CliContext, args: MessageForwardArgs) -> Result<Value, CliError> {
    let machine = crate::board::machine_identity(None, context);
    if args
        .to_machine
        .as_deref()
        .is_some_and(|target| target != machine)
    {
        return super::remote::cli_forward(context, args);
    }
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    let (record, current) = authenticate_from_file(context, &args.session, Some(&capability_file))?;
    let mut request = super::forwarding::Request {
        message: args.message,
        if_revision: args.if_revision,
        categories: args.categories,
    };
    request.normalize();
    let digest = request_digest(
        "message-forward",
        &json!({
            "source": request, "recipient": args.to_session, "machine": machine,
        }),
    );
    let body = {
        let mut locked = lock_registry(context)?;
        clean_expired(&mut locked.registry, now_epoch());
        revalidate_capability_file(
            context,
            &locked.registry,
            &record,
            &current,
            &capability_file,
        )?;
        if let Some(replay) = idempotency_replay(
            &locked.registry,
            &args.idempotency_key,
            &record.id,
            &current,
            "message-forward",
            &digest,
        )? {
            return Ok(replay);
        }
        super::forwarding::source(
            &locked.registry,
            &super::remote::Address {
                machine,
                session_id: record.id.clone(),
                session_incarnation: current.clone(),
            },
            &request,
            now_epoch(),
        )?
        .body
        .clone()
    };
    send_authenticated(
        context,
        &record.id,
        &current,
        &args.to_session,
        body,
        None,
        None,
        None,
        args.idempotency_key,
        "message-forward",
        &capability_file,
        None,
        None,
        None,
        Some(digest),
        None,
        Some(&request),
        None,
    )
}

/// Claim the authenticated recipient's pending mailbox reminder.
///
/// A runtime without a serve prompt route (DSH) asks at its own safe model-step
/// boundary. The claim is the same locked generation compare-and-swap serve
/// uses, so one generation is announced once by exactly one owner; the
/// returned text is the fixed body-free prompt, or `null` when no live unread
/// generation is pending.
pub(crate) fn reminder(context: &CliContext, args: MessageReminderArgs) -> Result<Value, CliError> {
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    // One bounded acquisition: the claim either completes well inside the
    // calling hook's child deadline or gives up without claiming.
    let (record, recipient_incarnation, mut locked) =
        super::authenticate_reminder_from_file(context, &args.session, Some(&capability_file))?;
    let now = now_epoch();
    clean_expired(&mut locked.registry, now);
    revalidate_capability_file(
        context,
        &locked.registry,
        &record,
        &recipient_incarnation,
        &capability_file,
    )?;
    let resolved = super::notification::resolve_drained_generation(
        &mut locked.registry,
        &record.id,
        &recipient_incarnation,
        now,
    );
    // A hook may strip the writer environment while the daemon still writes
    // notices. That is not evidence that its Codex recipient is unsupported:
    // leave the generation unclaimed for the controller's delivery decision.
    let claimed = if record.agent == "codex" && !crate::notice::writers_enabled() {
        None
    } else {
        super::notification::claim_hook_reminder(
            context,
            &mut locked.registry,
            &record.id,
            &recipient_incarnation,
            now,
        )
    };
    if claimed.is_some() || resolved {
        locked.save()?;
    }
    Ok(json!({
        "session_id": record.id,
        "generation": claimed.as_ref().map(|candidate| candidate.generation),
        "reminder": claimed.as_ref().map(super::notification_prompt),
    }))
}

pub(crate) fn inbox(context: &CliContext, mut args: MessageInboxArgs) -> Result<Value, CliError> {
    let session = args
        .session
        .clone()
        .or_else(|| crate::non_empty_env("AGENT_SESSION_ID"))
        .ok_or_else(|| {
            CliError::usage(
                "session-required",
                "inbox requires --session or AGENT_SESSION_ID",
                None,
            )
        })?;
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    let (record, recipient_incarnation) =
        authenticate_from_file(context, &session, Some(&capability_file))?;
    args.categories.sort_unstable();
    args.categories.dedup();
    let filters = InboxFilters {
        state: args.state.as_deref(),
        cursor: args.cursor.as_deref(),
        limit: args.limit,
        categories: &args.categories,
    };
    let limit = filters.validate()?;
    let now = now_epoch();
    let mut locked = lock_registry(context)?;
    clean_expired(&mut locked.registry, now);
    revalidate_capability_file(
        context,
        &locked.registry,
        &record,
        &recipient_incarnation,
        &capability_file,
    )?;
    let (page, next_cursor) = inbox_page(
        &mut locked.registry,
        &record.id,
        &recipient_incarnation,
        &filters,
        limit,
        now,
    )?;
    let relations = super::mailbox_sender_relation::SenderRelations::new(context, &record);
    let rows: Vec<_> = page
        .into_iter()
        .map(|message| RelatedMetadata {
            metadata: metadata(message),
            relation: relations.inbox_view(message),
        })
        .collect();
    let warning = quota_warning(&locked.registry, &record.id, now);
    locked.save()?;
    Ok(json!({
        "schema_version": "agent-session.message-inbox.v1",
        "guidance": super::mailbox_sender_relation::inbox_guidance(),
        "messages": rows,
        "next_cursor": next_cursor,
        "mailbox_quota_warning": warning,
    }))
}

pub(super) struct InboxFilters<'a> {
    pub state: Option<&'a str>,
    pub cursor: Option<&'a str>,
    pub limit: Option<usize>,
    pub categories: &'a [MessageCategory],
}

impl InboxFilters<'_> {
    pub(super) fn validate(&self) -> Result<usize, CliError> {
        let limit = self.limit.unwrap_or(DEFAULT_PAGE);
        if limit == 0 || limit > MAX_PAGE {
            return Err(CliError::usage(
                "cursor-invalid",
                "inbox limit must be between 1 and 100",
                None,
            ));
        }
        if self.state.is_some_and(|state| {
            !matches!(
                state,
                "unread" | "read" | "acknowledged" | "quarantined" | "expired"
            )
        }) {
            return Err(CliError::usage(
                "cursor-invalid",
                "inbox state filter is invalid",
                None,
            ));
        }
        Ok(limit)
    }
}

pub(super) fn inbox_page<'a>(
    registry: &'a mut Registry,
    recipient: &str,
    incarnation: &str,
    filters: &InboxFilters<'_>,
    limit: usize,
    now: i64,
) -> Result<(Vec<&'a StoredMessage>, Option<String>), CliError> {
    let mut messages: Vec<_> = registry
        .messages
        .iter()
        .filter(|message| {
            message.recipient_session_id == recipient
                && message.recipient_incarnation == incarnation
                && filters.state.is_none_or(|state| message.state == state)
                && (filters.categories.is_empty()
                    || filters
                        .categories
                        .contains(&message.category.unwrap_or_default()))
        })
        .collect();
    messages.sort_by(|left, right| {
        (left.created_at_epoch, &left.message_id).cmp(&(right.created_at_epoch, &right.message_id))
    });
    let start = match filters.cursor {
        Some(cursor) => {
            let cursor = registry
                .cursors
                .get(cursor)
                .ok_or_else(|| CliError::data("cursor-invalid", "inbox cursor is invalid", None))?;
            if cursor.recipient_session_id != recipient
                || cursor.recipient_incarnation != incarnation
                || cursor.state.as_deref() != filters.state
                || cursor.categories != filters.categories
                || cursor.expires_at_epoch <= now
            {
                return Err(CliError::data(
                    "cursor-invalid",
                    "inbox cursor is invalid",
                    None,
                ));
            }
            messages
                .iter()
                .position(|message| {
                    (message.created_at_epoch, &message.message_id)
                        > (cursor.after_created_at_epoch, &cursor.after_message_id)
                })
                .unwrap_or(messages.len())
        }
        None => 0,
    };
    let total = messages.len();
    let page: Vec<_> = messages.into_iter().skip(start).take(limit).collect();
    let next_cursor = if start.saturating_add(page.len()) < total {
        let last = page.last().expect("a remaining page has a predecessor");
        let desired = InboxCursor {
            recipient_session_id: recipient.to_owned(),
            recipient_incarnation: incarnation.to_owned(),
            state: filters.state.map(str::to_owned),
            categories: filters.categories.to_vec(),
            after_created_at_epoch: last.created_at_epoch,
            after_message_id: last.message_id.clone(),
            expires_at_epoch: now.saturating_add(CURSOR_TTL_SECS),
        };
        let existing = registry
            .cursors
            .iter()
            .find(|(_, cursor)| {
                cursor.recipient_session_id == desired.recipient_session_id
                    && cursor.recipient_incarnation == desired.recipient_incarnation
                    && cursor.state == desired.state
                    && cursor.categories == desired.categories
                    && cursor.after_created_at_epoch == desired.after_created_at_epoch
                    && cursor.after_message_id == desired.after_message_id
            })
            .map(|(key, _)| key.clone());
        let opaque = if let Some(existing) = existing {
            registry
                .cursors
                .get_mut(&existing)
                .expect("existing cursor remains present")
                .expires_at_epoch = desired.expires_at_epoch;
            existing
        } else {
            let principal_cursors = registry
                .cursors
                .values()
                .filter(|cursor| {
                    cursor.recipient_session_id == recipient
                        && cursor.recipient_incarnation == incarnation
                })
                .count();
            if registry.cursors.len() >= MAX_CURSORS {
                return Err(super::quota_exceeded(
                    "coordination cursor quota exceeded",
                    "cursors",
                    registry.cursors.len(),
                    MAX_CURSORS,
                ));
            }
            if principal_cursors >= MAX_PRINCIPAL_CURSORS {
                return Err(super::quota_exceeded(
                    "coordination cursor quota exceeded",
                    "recipient-cursors",
                    principal_cursors,
                    MAX_PRINCIPAL_CURSORS,
                ));
            }
            let opaque = uuid::Uuid::new_v4().simple().to_string();
            registry.cursors.insert(opaque.clone(), desired);
            opaque
        };
        Some(opaque)
    } else {
        None
    };
    Ok((page, next_cursor))
}

pub(crate) fn show(context: &CliContext, args: MessageShowArgs) -> Result<Value, CliError> {
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    let (record, recipient_incarnation) =
        authenticate_from_file(context, &args.session, Some(&capability_file))?;
    let now = now_epoch();
    let mut locked = lock_registry(context)?;
    clean_expired(&mut locked.registry, now);
    revalidate_capability_file(
        context,
        &locked.registry,
        &record,
        &recipient_incarnation,
        &capability_file,
    )?;
    let message = find_recipient_message_mut(
        &mut locked.registry,
        &record.id,
        &recipient_incarnation,
        &args.message,
    )?;
    if message.state == "expired" {
        return Err(message_expired());
    }
    if message.state == "unread" {
        message.state = "read".to_string();
        message.revision = message.revision.saturating_add(1);
    }
    let sender = super::remote::sender_address(message)
        .map(|a| a.session_id)
        .unwrap_or_else(|| message.sender_session_id.clone());
    let result = MessageBodyView {
        metadata: related_metadata(
            message,
            &super::mailbox_sender_relation::SenderRelations::new(context, &record),
        ),
        body: MessageBody {
            classification: body_classification(message),
            text: message.body.clone(),
        },
    };
    locked.save()?;
    drop(locked);
    crate::conversation::archive::mail(
        context,
        &record.id,
        &args.message,
        Some(&sender),
        &result.body.text,
    );
    json_value(result)
}

pub(crate) fn ack(context: &CliContext, args: MessageAckArgs) -> Result<Value, CliError> {
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    let (record, recipient_incarnation) =
        authenticate_from_file(context, &args.session, Some(&capability_file))?;
    let digest = request_digest(
        "message-ack",
        &json!({
            "message": args.message,
            "if_revision": args.if_revision,
        }),
    );
    let now = now_epoch();
    let mut locked = lock_registry(context)?;
    clean_expired(&mut locked.registry, now);
    revalidate_capability_file(
        context,
        &locked.registry,
        &record,
        &recipient_incarnation,
        &capability_file,
    )?;
    if let Some(replay) = idempotency_replay(
        &locked.registry,
        &args.idempotency_key,
        &record.id,
        &recipient_incarnation,
        "message-ack",
        &digest,
    )? {
        return Ok(replay);
    }
    let message = find_recipient_message_mut(
        &mut locked.registry,
        &record.id,
        &recipient_incarnation,
        &args.message,
    )?;
    if message.state == "expired" {
        return Err(message_expired());
    }
    if message.revision != args.if_revision {
        return Err(message_revision_conflict());
    }
    message.state = "acknowledged".to_string();
    message.revision = message.revision.saturating_add(1);
    message.terminal_at_epoch = Some(now);
    let outcome = json_value(metadata(message))?;
    store_receipt(
        &mut locked.registry,
        args.idempotency_key,
        record.id,
        recipient_incarnation,
        "message-ack".to_string(),
        digest,
        outcome.clone(),
        now,
    )?;
    locked.save()?;
    Ok(outcome)
}

pub(crate) fn reply(context: &CliContext, args: MessageReplyArgs) -> Result<Value, CliError> {
    reply_with_service(context, args, None)
}

pub(super) fn reply_with_service(
    context: &CliContext,
    args: MessageReplyArgs,
    daemon: Option<super::service_reply::Daemon<'_>>,
) -> Result<Value, CliError> {
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    let (record, sender_incarnation) =
        authenticate_from_file(context, &args.session, Some(&capability_file))?;
    let body = read_body(&args.body_file)?;
    let digest = reply_request_digest(
        &record.id,
        &args.message,
        &body,
        args.if_revision,
        args.category,
    );
    let _sender_lock = crate::acquire_session_record_lock(context, &record.id)
        .map_err(|_| super::unauthorized())?;
    let sender =
        crate::load_session_record(context, &record.id).map_err(|_| super::unauthorized())?;
    let mut locked = lock_registry(context)?;
    let now = now_epoch();
    let registry_changed = clean_expired(&mut locked.registry, now);
    revalidate_capability_file(
        context,
        &locked.registry,
        &sender,
        &sender_incarnation,
        &capability_file,
    )?;
    if let Some(replay) = idempotency_replay(
        &locked.registry,
        &args.idempotency_key,
        &record.id,
        &sender_incarnation,
        "message-reply",
        &digest,
    )? {
        if daemon.is_none() && super::service_reply::is_service_result(&replay) {
            drop(locked);
            drop(_sender_lock);
            return super::service_reply::cli_reply(context, args, body);
        }
        if registry_changed {
            locked.save()?;
        }
        return Ok(replay);
    }
    let original = locked
        .registry
        .messages
        .iter()
        .find(|message| {
            message.message_id == args.message
                && message.recipient_session_id == record.id
                && message.recipient_incarnation == sender_incarnation
        })
        .cloned();
    if let Some(parent) = original.as_ref()
        && super::service::is_service_principal(&parent.sender_session_id)
    {
        if let Some(daemon) = daemon {
            return super::service_reply::commit(
                locked,
                daemon,
                (&record.id, &sender_incarnation),
                parent,
                super::service_reply::Request::checked(args, body),
                digest,
                now,
            );
        }
        drop(locked);
        drop(_sender_lock);
        return super::service_reply::cli_reply(context, args, body);
    }
    if original
        .as_ref()
        .is_none_or(|message| super::remote::is_remote_sender(&message.sender_session_id))
        && let Some(replay) =
            super::remote::reply_replay(context, &record.id, &sender_incarnation, &args, &body)?
    {
        if record_reply(&mut locked.registry, Some(&args.message), now_epoch()) || registry_changed
        {
            locked.save()?;
        }
        return Ok(replay);
    }

    if registry_changed {
        locked.save()?;
    }
    drop(locked);
    drop(_sender_lock);
    let original = original.ok_or_else(message_not_found)?;
    if super::remote::is_remote_sender(&original.sender_session_id) {
        return super::remote::cli_reply(context, &args, &original, body);
    }
    if original.state == "expired" {
        return Err(message_expired());
    }
    if original.reply_depth >= MAX_REPLY_DEPTH {
        return Err(CliError::data(
            "reply-depth-exceeded",
            "message reply depth limit exceeded",
            None,
        ));
    }
    send_authenticated(
        context,
        &record.id,
        &sender_incarnation,
        &original.sender_session_id,
        body,
        Some(original.message_id),
        None,
        None,
        args.idempotency_key,
        "message-reply",
        &capability_file,
        Some(original.reply_depth.saturating_add(1)),
        Some(&original.sender_incarnation),
        Some(args.if_revision),
        Some(digest),
        args.category,
        None,
        None,
    )
}

pub(super) fn reply_request_digest(
    sender_session_id: &str,
    message_id: &str,
    body: &str,
    if_revision: u64,
    category: Option<MessageCategory>,
) -> String {
    let mut input = json!({
        "sender": sender_session_id,
        "reply_to": message_id,
        "body_digest": super::digest_bytes(body.as_bytes()),
        "if_revision": if_revision,
    });
    if let Some(category) = category {
        input["category"] = json!(category);
    }
    request_digest("message-reply", &input)
}

pub(crate) fn wait(context: &CliContext, args: MessageWaitArgs) -> Result<Value, CliError> {
    wait_with_cancellation(context, args, None)
}

pub(crate) fn wait_with_cancellation(
    context: &CliContext,
    args: MessageWaitArgs,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Value, CliError> {
    if args.any_unread {
        return super::mailbox_wait::wait_with_cancellation(context, &args, cancelled);
    }
    if args.message.is_none() || args.if_revision.is_none() {
        return Err(CliError::usage(
            "wait-selector-required",
            "message wait requires --message with --if-revision, or --any-unread",
            None,
        ));
    }
    let capability_file = resolve_capability_file(args.capability_file.as_deref())?;
    let timeout = parse_wait(&args.timeout)?;
    let wait = super::mailbox_wait::WaitBudget::new(timeout, cancelled, revision_wait_timeout);
    let (record, recipient_incarnation) =
        wait.authenticate(context, &args.session, &capability_file)?;
    loop {
        let mut locked = wait.lock_registry(context)?;
        let registry_changed = clean_expired(&mut locked.registry, now_epoch());
        revalidate_capability_file(
            context,
            &locked.registry,
            &record,
            &recipient_incarnation,
            &capability_file,
        )?;
        let message = locked
            .registry
            .messages
            .iter()
            .find(|message| {
                Some(message.message_id.as_str()) == args.message.as_deref()
                    && message.recipient_session_id == record.id
                    && message.recipient_incarnation == recipient_incarnation
            })
            .cloned();
        let Some(message) = message else {
            if registry_changed {
                locked.save()?;
            }
            return Err(message_not_found());
        };
        if message.state == "expired" {
            if registry_changed {
                locked.save()?;
            }
            return Err(message_expired());
        }
        if Some(message.revision) != args.if_revision {
            let result = json_value(MessageBodyView {
                metadata: related_metadata(
                    &message,
                    &super::mailbox_sender_relation::SenderRelations::new(context, &record),
                ),
                body: MessageBody {
                    classification: body_classification(&message),
                    text: message.body.clone(),
                },
            });
            if registry_changed {
                locked.save()?;
            }
            return result;
        }
        if registry_changed {
            locked.save()?;
        }
        drop(locked);
        let remaining = wait.remaining();
        if remaining.is_zero() {
            return Err(revision_wait_timeout());
        }
        thread::sleep(Duration::from_millis(50).min(remaining));
    }
}

fn revision_wait_timeout() -> CliError {
    CliError::runtime(
        "wait-timeout",
        "message wait reached its bounded timeout",
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn send_authenticated(
    context: &CliContext,
    sender_session_id: &str,
    sender_incarnation: &str,
    recipient_session_id: &str,
    body: String,
    reply_to: Option<String>,
    expires_in: Option<&str>,
    reply_by: Option<&str>,
    idempotency_key: String,
    operation: &'static str,
    capability_file: &Path,
    explicit_reply_depth: Option<u8>,
    expected_recipient_incarnation: Option<&str>,
    expected_parent_revision: Option<u64>,
    request_digest_override: Option<String>,
    category: Option<MessageCategory>,
    forward_request: Option<&super::forwarding::Request>,
    expected_label: Option<Label<'_>>,
) -> Result<Value, CliError> {
    if sender_session_id == recipient_session_id && reply_to.is_some() {
        return Err(CliError::data(
            "reply-depth-exceeded",
            "self-recursive replies are not allowed",
            None,
        ));
    }
    let expiry_secs = parse_expiry(expires_in)?;
    let reply_by_secs = parse_reply_by(reply_by)?;
    let digest = request_digest_override.unwrap_or_else(|| {
        let mut input = json!({
            "sender": sender_session_id,
            "recipient": recipient_session_id,
            "body_digest": super::digest_bytes(body.as_bytes()),
            "reply_to": reply_to,
            "expiry_secs": expiry_secs,
            "if_revision": expected_parent_revision,
        });
        if let Some(seconds) = reply_by_secs {
            input["reply_by_secs"] = json!(seconds);
        }
        if let Some(category) = category {
            input["category"] = json!(category);
        }
        if let Some(label) = &expected_label {
            input["expect_label"] = json!(label);
        }
        request_digest(operation, &input)
    });
    {
        let _sender_lock = crate::acquire_session_record_lock(context, sender_session_id)
            .map_err(|_| super::unauthorized())?;
        let sender = crate::load_session_record(context, sender_session_id)
            .map_err(|_| super::unauthorized())?;
        let mut locked = lock_registry(context)?;
        clean_expired(&mut locked.registry, now_epoch());
        super::delegation::revalidate_file(
            context,
            &locked.registry,
            &sender.id,
            sender_incarnation,
            capability_file,
            super::delegation::Use::LocalMessageSend {
                machine: &crate::board::machine_identity(None, context),
                recipient: recipient_session_id,
            },
        )?;
        if let Some(replay) = idempotency_replay(
            &locked.registry,
            &idempotency_key,
            sender_session_id,
            sender_incarnation,
            operation,
            &digest,
        )? {
            return Ok(replay);
        }
    }
    // A guarded send must lock the same canonical ID as the label writer,
    // even when the caller addresses that session by a unique prefix.
    let guarded_recipient_id = expected_label
        .as_ref()
        .map(|_| {
            crate::load_session_record(context, recipient_session_id)
                .map(|record| record.id)
                .map_err(|_| message_not_found())
        })
        .transpose()?;
    let recipient_lock_id = guarded_recipient_id
        .as_deref()
        .unwrap_or(recipient_session_id);
    let mut lifecycle_ids = vec![sender_session_id, recipient_lock_id];
    lifecycle_ids.sort_unstable();
    lifecycle_ids.dedup();
    let mut _lifecycle_locks = Vec::with_capacity(lifecycle_ids.len());
    for session_id in lifecycle_ids {
        _lifecycle_locks.push(
            crate::acquire_session_record_lock(context, session_id)
                .map_err(|_| message_not_found())?,
        );
    }
    let sender = crate::load_session_record(context, sender_session_id)
        .map_err(|_| super::unauthorized())?;
    let recipient =
        crate::load_session_record(context, recipient_lock_id).map_err(|_| message_not_found())?;
    // If the canonical record disappeared, a prefix fallback would load a
    // different record whose lock we do not hold.
    if guarded_recipient_id.is_some() && recipient.id != recipient_lock_id {
        return Err(message_not_found());
    }
    let recipient_incarnation = incarnation(&recipient).map_err(|_| message_not_found())?;
    if expected_recipient_incarnation.is_some_and(|expected| expected != recipient_incarnation) {
        return Err(CliError::data(
            "session-incarnation-conflict",
            "message target session was replaced",
            None,
        ));
    }
    let now = now_epoch();
    let mut locked = lock_registry(context)?;
    clean_expired(&mut locked.registry, now);
    super::delegation::revalidate_file(
        context,
        &locked.registry,
        &sender.id,
        sender_incarnation,
        capability_file,
        super::delegation::Use::LocalMessageSend {
            machine: &crate::board::machine_identity(None, context),
            recipient: recipient_session_id,
        },
    )?;
    if let Some(replay) = idempotency_replay(
        &locked.registry,
        &idempotency_key,
        sender_session_id,
        sender_incarnation,
        operation,
        &digest,
    )? {
        return Ok(replay);
    }
    // The recipient record lock in _lifecycle_locks covers both the comparison
    // and the registry save. Label rotation takes the same lock.
    if let Some(label) = expected_label {
        label.check(&recipient)?;
        #[cfg(test)]
        AFTER_LABEL_CHECK.with(|hook| {
            if let Some(hook) = hook.take() {
                hook();
            }
        });
    }
    let broker = locked
        .registry
        .brokers
        .get(&recipient.id)
        .filter(|broker| {
            broker.incarnation == recipient_incarnation
                && broker.state == "ready"
                && super::broker::capability_available(
                    context,
                    &recipient.id,
                    &recipient_incarnation,
                    &broker.capability_digest,
                )
                && super::broker::heartbeat_fresh(
                    context,
                    &recipient.id,
                    &recipient_incarnation,
                    broker.heartbeat_epoch,
                )
        })
        .ok_or_else(|| {
            CliError::runtime(
                "coordination-unavailable",
                "recipient coordination broker is unavailable",
                None,
            )
        })?;
    let recipient_incarnation = broker.incarnation.clone();
    let machine = crate::board::machine_identity(None, context);
    let (forwarding, expiry_epoch, category) = if let Some(request) = forward_request {
        let actor = super::remote::Address {
            machine: machine.clone(),
            session_id: sender_session_id.into(),
            session_incarnation: sender_incarnation.into(),
        };
        let source = super::forwarding::source(&locked.registry, &actor, request, now)?;
        if source.body != body {
            return Err(CliError::data(
                "message-forward-invalid",
                "forward source body changed",
                None,
            ));
        }
        let provenance = super::forwarding::append(
            source,
            actor,
            super::remote::Address {
                machine,
                session_id: recipient.id.clone(),
                session_incarnation: recipient_incarnation.clone(),
            },
            now,
        )?;
        (Some(provenance), source.expires_at_epoch, source.category)
    } else {
        (None, now.saturating_add(expiry_secs), category)
    };
    let now_millis = now_epoch_millis();
    let alert_percent = super::notification_policy::mailbox_alert_percent(context, &recipient.id)?;
    super::mailbox_quota::rearm(&mut locked.registry, &recipient.id, alert_percent, now);
    if let Err(error) = admit_message(
        &mut locked.registry,
        sender_session_id,
        &recipient.id,
        body.len(),
        reply_to.as_deref(),
        now,
        now_millis,
    ) {
        if error.code() == "quota-exceeded" {
            super::mailbox_quota::rejected(
                &mut locked.registry,
                super::remote::Address {
                    machine: crate::board::machine_identity(None, context),
                    session_id: sender_session_id.into(),
                    session_incarnation: sender_incarnation.into(),
                }
                .into(),
                super::remote::Address {
                    machine: crate::board::machine_identity(None, context),
                    session_id: recipient.id.clone(),
                    session_incarnation: recipient_incarnation.clone(),
                },
                category,
                now,
            );
            locked.save()?;
        }
        return Err(error);
    }
    let reply_depth = match reply_to.as_deref() {
        Some(parent_id) => {
            let parent = locked
                .registry
                .messages
                .iter()
                .find(|message| {
                    message.message_id == parent_id
                        && message.recipient_session_id == sender_session_id
                        && message.recipient_incarnation == sender_incarnation
                })
                .ok_or_else(message_not_found)?;
            if parent.state == "expired" || parent.expires_at_epoch <= now {
                return Err(message_expired());
            }
            if expected_parent_revision.is_some_and(|revision| parent.revision != revision) {
                return Err(message_revision_conflict());
            }
            if super::remote::is_remote_sender(&parent.sender_session_id)
                || parent.sender_session_id != recipient.id
                || parent.sender_incarnation != recipient_incarnation
            {
                return Err(message_not_found());
            }
            let expected =
                explicit_reply_depth.unwrap_or_else(|| parent.reply_depth.saturating_add(1));
            if expected > MAX_REPLY_DEPTH {
                return Err(CliError::data(
                    "reply-depth-exceeded",
                    "message reply depth limit exceeded",
                    None,
                ));
            }
            expected
        }
        None => 0,
    };
    let mut message = StoredMessage {
        schema_version: MESSAGE_VERSION.to_string(),
        message_id: uuid::Uuid::new_v4().to_string(),
        sender_session_id: sender_session_id.to_string(),
        sender_incarnation: sender_incarnation.to_string(),
        recipient_session_id: recipient.id.clone(),
        recipient_incarnation: recipient_incarnation.clone(),
        state: "unread".to_string(),
        revision: 1,
        reply_to,
        reply_by_epoch: reply_by_secs.map(|seconds| now.saturating_add(seconds)),
        reply_sent_at_epoch: None,
        reply_depth,
        created_at: timestamp(now),
        created_at_epoch: now,
        remote_created_at_epoch: None,
        created_at_epoch_millis: now_millis,
        published_at_epoch_millis: None,
        expires_at: timestamp(expiry_epoch),
        expires_at_epoch: expiry_epoch,
        terminal_at_epoch: None,
        forwarded_from_incarnation: None,
        forwarded_at_epoch: None,
        category,
        notification_suppressed: false,
        forwarding,
        resume_carry: None,
        body_bytes: body.len(),
        body,
    };
    let notification =
        super::notification_policy::admit(context, &mut locked.registry, &mut message, now)?;
    let mut outcome = json_value(metadata(&message))?;
    outcome
        .as_object_mut()
        .expect("message metadata serializes as an object")
        .insert("notification".to_string(), json_value(notification)?);
    record_reply(&mut locked.registry, message.reply_to.as_deref(), now);
    let archived = (message.message_id.clone(), message.body.clone());
    locked.admit_message(message);
    super::mailbox_quota::admitted(
        &mut locked.registry,
        &recipient.id,
        &recipient_incarnation,
        alert_percent,
        now,
        &mut outcome,
    );
    store_receipt(
        &mut locked.registry,
        idempotency_key,
        sender_session_id.to_string(),
        sender_incarnation.to_string(),
        operation.to_string(),
        digest,
        outcome.clone(),
        now,
    )?;
    #[cfg(test)]
    BEFORE_PUBLICATION.with(|hook| {
        if let Some(hook) = hook.take() {
            hook();
        }
    });
    locked.save()?;
    drop(locked);
    crate::conversation::archive::mail(context, sender_session_id, &archived.0, None, &archived.1);
    Ok(outcome)
}

#[cfg(test)]
thread_local! {
    pub(in crate::coordination) static AFTER_LABEL_CHECK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
    // Gate after every admission step and before the commit that stamps
    // publication: pauses a real send inside the registry lock so a test can
    // hold publication across a waiter's deadline (sympoies/nils-cli#4863).
    pub(in crate::coordination) static BEFORE_PUBLICATION: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// Same-session resume continuity (`sympoies/nils-cli#2302`).
///
/// The caller holds the registry lock and has just proven `previous_incarnation`
/// is the exact predecessor broker of `session_id` and that its runtime is
/// stopped, and persists this result together with the replacement broker, so
/// no mail can still be admitted for the predecessor afterwards. Only unread,
/// unexpired mail moves, in place: the message ID, sender, timestamps, expiry
/// and category stay unchanged and the revision advances, so a copy can never be
/// handled twice. Read or terminal mail and other session IDs stay with their
/// original incarnation. Mail created before this session record existed
/// belongs to an earlier session that reused the ID and is never carried.
#[allow(clippy::too_many_arguments)]
pub(super) fn carry_unread_after_verified_resume(
    context: &CliContext,
    registry: &mut Registry,
    session_id: &str,
    session_created_at: &str,
    previous_incarnation: &str,
    current_incarnation: &str,
    now: i64,
) -> usize {
    if previous_incarnation == current_incarnation {
        return 0;
    }
    let Ok(session_created) = session_created_at.parse::<jiff::Timestamp>() else {
        return 0;
    };
    let machine = crate::board::machine_identity(None, context);
    let mut carried = 0usize;
    let mut notify = false;
    for message in &mut registry.messages {
        if message.recipient_session_id != session_id
            || message.recipient_incarnation != previous_incarnation
            || message.state != "unread"
            || message.expires_at_epoch <= now
            || persisted_before(message, session_created)
            || super::forwarding::record_resume_transfer(
                message,
                &machine,
                current_incarnation,
                now,
            )
            .is_err()
        {
            continue;
        }
        let original = message
            .resume_carry
            .as_ref()
            .map(|carry| carry.original_recipient_incarnation.clone())
            .unwrap_or_else(|| previous_incarnation.to_string());
        let carry_count = message
            .resume_carry
            .as_ref()
            .map_or(1, |carry| carry.carry_count.saturating_add(1));
        message.resume_carry = Some(ResumeCarry {
            original_recipient_incarnation: original,
            from_incarnation: previous_incarnation.to_string(),
            carry_count,
            carried_at: timestamp(now),
            carried_at_epoch: now,
        });
        message.recipient_incarnation = current_incarnation.to_string();
        message.revision = message.revision.saturating_add(1);
        notify |= !message.notification_suppressed;
        carried = carried.saturating_add(1);
    }
    if notify {
        let _ = super::notification::schedule(registry, session_id, current_incarnation, now);
    }
    carried
}

/// Whether `message` was persisted before the session record was created, so
/// it belongs to an earlier session that reused the ID (a deleted session's
/// stopped broker stays registered).
fn persisted_before(message: &StoredMessage, session_created: jiff::Timestamp) -> bool {
    if message.created_at_epoch_millis > 0 {
        message.created_at_epoch_millis < session_created.as_millisecond()
    } else {
        message.created_at_epoch < session_created.as_second()
    }
}

pub(crate) fn read_body(path: &Path) -> Result<String, CliError> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| body_source_invalid())?;
    let metadata = file.metadata().map_err(|_| body_source_invalid())?;
    if !metadata.is_file() || metadata.len() as usize > BODY_MAX_BYTES {
        return Err(if metadata.len() as usize > BODY_MAX_BYTES {
            CliError::data(
                "mailbox-body-too-large",
                "coordination message body exceeds 16 KiB",
                None,
            )
        } else {
            body_source_invalid()
        });
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.by_ref()
        .take((BODY_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| body_source_invalid())?;
    if bytes.len() > BODY_MAX_BYTES {
        return Err(CliError::data(
            "mailbox-body-too-large",
            "coordination message body exceeds 16 KiB",
            None,
        ));
    }
    let body = String::from_utf8(bytes).map_err(|_| body_invalid())?;
    validate_body(&body)?;
    Ok(body)
}

pub(super) fn validate_body(body: &str) -> Result<(), CliError> {
    if body.len() > BODY_MAX_BYTES {
        return Err(CliError::data(
            "mailbox-body-too-large",
            "coordination message body exceeds 16 KiB",
            None,
        ));
    }
    if body.is_empty()
        || body.contains('\0')
        || body
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(body_invalid());
    }
    Ok(())
}

pub(crate) fn resolve_capability_file(path: Option<&Path>) -> Result<PathBuf, CliError> {
    path.map(PathBuf::from)
        .or_else(|| std::env::var_os(super::CAPABILITY_ENV).map(PathBuf::from))
        .ok_or_else(|| super::capability::refusal("capability-file-missing"))
}

fn body_classification(message: &StoredMessage) -> &'static str {
    if super::service::is_service_principal(&message.sender_session_id)
        || message
            .forwarding
            .as_ref()
            .is_some_and(|p| matches!(p.original_sender, super::remote::Origin::Service(_)))
    {
        "service_message"
    } else {
        "peer_message"
    }
}

pub(super) fn metadata(message: &StoredMessage) -> MessageMetadata {
    MessageMetadata {
        category: message.category.unwrap_or_default(),
        notification_suppressed: message.notification_suppressed,
        forwarding: message.forwarding.clone(),
        resume_carry: message.resume_carry.as_ref().map(|carry| ResumeCarryView {
            carry_count: carry.carry_count,
            carried_at: carry.carried_at.clone(),
            carried_at_epoch: carry.carried_at_epoch,
        }),
        schema_version: message.schema_version.clone(),
        message_id: message.message_id.clone(),
        sender: if let Some(service) = super::service::sender_origin(message) {
            json!({"kind":"service", "machine":service.machine, "service_id":service.service_id, "service_generation":service.service_generation, "authenticated":true})
        } else {
            let remote = super::remote::sender_address(message);
            let mut sender = json!({"session_id":remote.as_ref().map(|s| s.session_id.as_str()).unwrap_or(&message.sender_session_id), "authenticated":true});
            if let Some(remote) = remote {
                sender["machine"] = json!(remote.machine);
                sender["session_incarnation"] = json!(remote.session_incarnation);
            }
            sender
        },
        recipient_session_id: message.recipient_session_id.clone(),
        state: message.state.clone(),
        revision: message.revision,
        reply_to: message.reply_to.clone(),
        reply_by: message.reply_by_epoch.map(timestamp),
        created_at: message.created_at.clone(),
        expires_at: message.expires_at.clone(),
        body_bytes: message.body_bytes,
    }
}

pub(super) fn sender_origin(message: &StoredMessage, machine: &str) -> super::remote::Origin {
    if let Some(service) = super::service::sender_origin(message) {
        super::remote::Origin::Service(service)
    } else {
        super::remote::Origin::Session(super::remote::sender_address(message).unwrap_or_else(
            || super::remote::Address {
                machine: machine.into(),
                session_id: message.sender_session_id.clone(),
                session_incarnation: message.sender_incarnation.clone(),
            },
        ))
    }
}

pub(super) fn message_projection(message: &StoredMessage) -> Value {
    serde_json::to_value(metadata(message)).expect("message metadata")
}

pub(super) fn find_recipient_message_mut<'a>(
    registry: &'a mut Registry,
    session_id: &str,
    incarnation: &str,
    message_id: &str,
) -> Result<&'a mut StoredMessage, CliError> {
    registry
        .messages
        .iter_mut()
        .find(|message| {
            message.message_id == message_id
                && message.recipient_session_id == session_id
                && message.recipient_incarnation == incarnation
        })
        .ok_or_else(message_not_found)
}

/// Optional current message shape: absence means no reply obligation.
pub(super) fn parse_reply_by(value: Option<&str>) -> Result<Option<i64>, CliError> {
    let Some(value) = value else { return Ok(None) };
    let invalid = || {
        CliError::usage(
            "mailbox-reply-by-invalid",
            "--reply-by must be 1 second to 7 days; use integer seconds or s, m, h, d (for example 1h)",
            None,
        )
    };
    let seconds = parse_duration(value).map_err(|_| invalid())?;
    if !(1..=MAX_EXPIRY_SECS as u64).contains(&seconds) {
        return Err(invalid());
    }
    Ok(Some(seconds as i64))
}

/// Call only after authenticating and admitting the correlated reply.
pub(super) fn record_reply(registry: &mut Registry, parent: Option<&str>, now: i64) -> bool {
    let Some(parent) = parent else { return false };
    if let Some(message) = registry
        .messages
        .iter_mut()
        .find(|m| m.message_id == parent)
        && message.reply_by_epoch.is_some()
        && message.reply_sent_at_epoch.is_none()
    {
        message.reply_sent_at_epoch = Some(now);
        return true;
    }
    false
}

pub(crate) fn parse_expiry(value: Option<&str>) -> Result<i64, CliError> {
    let Some(value) = value else {
        return Ok(DEFAULT_EXPIRY_SECS);
    };
    let seconds = parse_duration(value)?;
    if seconds == 0 || seconds > MAX_EXPIRY_SECS as u64 {
        return Err(CliError::usage(
            "mailbox-expiry-invalid",
            "message expiry must be positive and no more than 7 days",
            None,
        ));
    }
    Ok(seconds as i64)
}

pub(super) fn parse_wait(value: &str) -> Result<Duration, CliError> {
    let seconds = parse_duration(value)?;
    if seconds == 0 || seconds > MAX_WAIT_SECS {
        return Err(CliError::usage(
            "wait-timeout",
            "message wait must be between 1 and 60 seconds",
            None,
        ));
    }
    Ok(Duration::from_secs(seconds))
}

fn parse_duration(value: &str) -> Result<u64, CliError> {
    let (number, multiplier) = if let Some(number) = value.strip_suffix('s') {
        (number, 1)
    } else if let Some(number) = value.strip_suffix('m') {
        (number, 60)
    } else if let Some(number) = value.strip_suffix('h') {
        (number, 60 * 60)
    } else if let Some(number) = value.strip_suffix('d') {
        (number, 24 * 60 * 60)
    } else {
        (value, 1)
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|number| number.checked_mul(multiplier))
        .ok_or_else(|| {
            CliError::usage(
                "invalid-duration",
                "duration must be an integer with optional s, m, h, or d suffix",
                None,
            )
        })
}

fn body_source_invalid() -> CliError {
    CliError::data(
        "mailbox-body-source-invalid",
        BODY_SOURCE_INVALID_MESSAGE,
        None,
    )
}

fn body_invalid() -> CliError {
    CliError::data(
        "mailbox-body-invalid",
        "coordination message body is invalid UTF-8 or contains forbidden controls",
        None,
    )
}

pub(super) fn message_not_found() -> CliError {
    CliError::data(
        "message-not-found",
        "coordination message was not found",
        None,
    )
}

pub(super) fn message_expired() -> CliError {
    CliError::data("message-expired", "coordination message has expired", None)
}

pub(super) fn now_epoch_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

pub(super) fn message_revision_conflict() -> CliError {
    CliError::data(
        "message-revision-conflict",
        "message revision fence did not match",
        None,
    )
}

// Both local and federated ingress enforce the same mailbox policy.
pub(super) fn admit_message(
    registry: &mut Registry,
    sender_session_id: &str,
    recipient_id: &str,
    body_bytes: usize,
    keep_message_id: Option<&str>,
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

pub(super) fn counts_toward_quota(message: &StoredMessage, now: i64) -> bool {
    !matches!(
        message.state.as_str(),
        "acknowledged" | "expired" | "deleted"
    ) && message.expires_at_epoch > now
}

pub(super) fn quota_recovery_hint() -> String {
    let name = crate::executable();
    format!(
        "The recipient must read pending messages with {name} message show, then acknowledge handled messages with {name} message ack using the returned revision and an idempotency key; senders/operators cannot acknowledge on the recipient's behalf"
    )
}

pub(super) fn recipient_quota(quota: &str) -> bool {
    matches!(quota, "recipient-messages" | "recipient-bytes")
}

pub(super) fn quota_recovery() -> Value {
    let name = crate::executable();
    json!({
        "actor": "recipient",
        "action": "read_and_ack",
        "inbox_unread": format!("{name} message inbox --session <recipient-session-id> --state unread --limit 100 --format json"),
        "inbox_read": format!("{name} message inbox --session <recipient-session-id> --state read --limit 100 --format json"),
        "show": format!("{name} message show --session <recipient-session-id> --message <message-id> --format json"),
        "ack": format!("{name} message ack --session <recipient-session-id> --message <message-id> --if-revision <returned-revision> --idempotency-key <unique-key> --format json"),
        "guidance": quota_recovery_hint(),
    })
}

/// Observational warning; share admission's existing predicate, never prune mail.
pub(super) fn quota_warning(registry: &Registry, recipient: &str, now: i64) -> Option<Value> {
    let mut count = 0;
    let mut bytes = 0;
    for message in &registry.messages {
        if message.recipient_session_id == recipient && counts_toward_quota(message, now) {
            count += 1;
            bytes += message.body_bytes;
        }
    }
    if count < (MAX_SESSION_MESSAGES * 4).div_ceil(5) && bytes < (MAX_SESSION_BYTES * 4).div_ceil(5)
    {
        return None;
    }
    Some(json!({
        "status": if count >= MAX_SESSION_MESSAGES || bytes >= MAX_SESSION_BYTES { "at-limit" } else { "near-limit" },
        "message_count": count, "message_limit": MAX_SESSION_MESSAGES,
        "byte_count": bytes, "byte_limit": MAX_SESSION_BYTES,
        "recovery": quota_recovery(),
    }))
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
            matches!(message.state.as_str(), "acknowledged" | "expired")
                && Some(message.message_id.as_str()) != keep_message_id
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

/// History-only maintenance. Completion proofs and live claim/operation state
/// remain owned by their existing expiry and recovery consumers.
pub(super) fn maintain_retention(registry: &mut Registry, now: i64) -> bool {
    let mut changed = super::mailbox_quota::prune(registry, now);
    let message_count = registry.messages.len();
    let notification_count = registry.notifications.len();
    let receipt_count = registry.receipts.len();
    for message in &mut registry.messages {
        if !matches!(
            message.state.as_str(),
            "acknowledged" | "expired" | "deleted"
        ) && message.expires_at_epoch <= now
        {
            message.state = "expired".to_string();
            message.revision = message.revision.saturating_add(1);
            message.terminal_at_epoch = Some(now);
            changed = true;
        } else if matches!(
            message.state.as_str(),
            "acknowledged" | "expired" | "deleted"
        ) && message.terminal_at_epoch.is_none()
        {
            message.terminal_at_epoch = Some(now);
            changed = true;
        }
    }
    let removed_messages: std::collections::BTreeSet<_> = registry
        .messages
        .iter()
        .filter(|message| {
            message.terminal_at_epoch.is_some_and(|terminal| {
                let retention = if message.state == "acknowledged" {
                    super::ACKNOWLEDGED_MESSAGE_RETENTION_SECS
                } else {
                    super::TERMINAL_RETENTION_SECS
                };
                terminal <= now.saturating_sub(retention)
            })
        })
        .map(|message| message.message_id.clone())
        .collect();
    registry
        .messages
        .retain(|message| !removed_messages.contains(&message.message_id));
    let retained_notification_targets: std::collections::BTreeSet<_> = registry
        .messages
        .iter()
        .map(|message| {
            (
                message.recipient_session_id.clone(),
                message.recipient_incarnation.clone(),
            )
        })
        .collect();
    registry.notifications.retain(|key, receipt| {
        !removed_messages.contains(key)
            && (super::mailbox_quota::pending(receipt, now)
                || retained_notification_targets.contains(&(
                    receipt.target_session_id.clone(),
                    receipt.target_incarnation.clone(),
                )))
    });
    registry
        .receipts
        .retain(|_, receipt| receipt.expires_at_epoch > now);
    changed |= super::receipt_compaction::compact_finished(registry, now);
    changed |= compact_terminal_records(registry);
    changed
        || registry.messages.len() != message_count
        || registry.notifications.len() != notification_count
        || registry.receipts.len() != receipt_count
}

// Retained terminal bodies are audit history, not live delivery or replay
// authority. Replay receipts keep their original TTL and are never evicted.
const MAX_TERMINAL_MESSAGES: usize = 1024;
const MAX_TERMINAL_BYTES: usize = 4 * 1024 * 1024;

pub(super) fn compact_terminal_records(registry: &mut Registry) -> bool {
    let mut terminal: Vec<_> = registry
        .messages
        .iter()
        .filter(|message| {
            matches!(
                message.state.as_str(),
                "acknowledged" | "expired" | "deleted"
            )
        })
        .map(|message| {
            (
                message.terminal_at_epoch.unwrap_or(0),
                message.message_id.clone(),
                message.body_bytes,
            )
        })
        .collect();
    let mut bytes = terminal.iter().map(|(_, _, bytes)| *bytes).sum::<usize>();
    let mut count = terminal.len();
    terminal.sort();
    let mut evicted = std::collections::BTreeSet::new();
    for (_, id, size) in terminal {
        if count <= MAX_TERMINAL_MESSAGES && bytes <= MAX_TERMINAL_BYTES {
            break;
        }
        count -= 1;
        bytes = bytes.saturating_sub(size);
        evicted.insert(id);
    }
    registry
        .messages
        .retain(|message| !evicted.contains(&message.message_id));
    // Notifications are keyed by recipient rather than by message in v1. Keep
    // any receipt whose exact target still has retained mail.
    let targets: std::collections::BTreeSet<_> = registry
        .messages
        .iter()
        .map(|message| {
            (
                &message.recipient_session_id,
                &message.recipient_incarnation,
            )
        })
        .collect();
    registry.notifications.retain(|_, receipt| {
        targets.contains(&(&receipt.target_session_id, &receipt.target_incarnation))
    });
    !evicted.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_mailbox_name_reaches_recipient_quota_recovery() {
        use pretty_assertions::assert_eq;
        let name = nils_common::session_binary::NAME;
        let recovery = quota_recovery();
        for (key, command) in [
            (
                "inbox_unread",
                "message inbox --session <recipient-session-id> --state unread --limit 100 --format json",
            ),
            (
                "inbox_read",
                "message inbox --session <recipient-session-id> --state read --limit 100 --format json",
            ),
            (
                "show",
                "message show --session <recipient-session-id> --message <message-id> --format json",
            ),
            (
                "ack",
                "message ack --session <recipient-session-id> --message <message-id> --if-revision <returned-revision> --idempotency-key <unique-key> --format json",
            ),
        ] {
            assert_eq!(recovery[key], format!("{name} {command}"));
        }
        let error = super::super::quota_exceeded("quota reached", "recipient-messages", 256, 256)
            .into_inner();
        for text in [recovery["guidance"].as_str().unwrap(), &error.message] {
            assert!(text.contains(&format!("{name} message show")), "{text}");
            assert!(text.contains(&format!("{name} message ack")), "{text}");
        }
    }

    const NOW: i64 = 1_000_000;

    fn quota_message(index: usize, recipient: &str, state: &str, bytes: usize) -> StoredMessage {
        StoredMessage {
            schema_version: MESSAGE_VERSION.to_string(),
            message_id: format!("message-{index}"),
            // Distinct senders and old timestamps keep pair rate limits out of play.
            sender_session_id: format!("sender-{index}"),
            sender_incarnation: "incarnation".to_string(),
            recipient_session_id: recipient.to_string(),
            recipient_incarnation: "incarnation".to_string(),
            state: state.to_string(),
            revision: 0,
            reply_to: None,
            reply_by_epoch: None,
            reply_sent_at_epoch: None,
            reply_depth: 0,
            created_at: String::new(),
            created_at_epoch: NOW - 3_600,
            created_at_epoch_millis: (NOW - 3_600) * 1_000,
            published_at_epoch_millis: None,
            expires_at: String::new(),
            expires_at_epoch: NOW + 3_600,
            terminal_at_epoch: (state == "acknowledged").then_some(NOW - 60 - index as i64),
            remote_created_at_epoch: None,
            forwarded_from_incarnation: None,
            forwarded_at_epoch: None,
            category: None,
            notification_suppressed: false,
            forwarding: None,
            resume_carry: None,
            body_bytes: bytes,
            body: String::new(),
        }
    }

    fn admit(registry: &mut Registry, bytes: usize) -> Result<(), CliError> {
        admit_message(
            registry,
            "new-sender",
            "recipient",
            bytes,
            None,
            NOW,
            NOW * 1_000,
        )
    }

    #[test]
    fn acknowledged_messages_do_not_count_toward_recipient_quota() {
        let mut registry = Registry::default();
        for index in 0..MAX_SESSION_MESSAGES + 10 {
            registry
                .messages
                .push(quota_message(index, "recipient", "acknowledged", 16 * 1024));
        }
        admit(&mut registry, 16 * 1024).expect("acknowledged mail must not block delivery");
    }

    #[test]
    fn quota_warning_operator_projection_names_near_and_full_recovery() {
        use pretty_assertions::assert_eq;
        let temporary = tempfile::TempDir::new().expect("state");
        let context = CliContext {
            state_dir: temporary.path().into(),
            host: None,
        };
        for (count, status) in [(205, "near-limit"), (256, "at-limit")] {
            let mut registry = Registry::default();
            for index in 0..count {
                let mut message = quota_message(index, "recipient", "read", 1);
                message.expires_at_epoch = now_epoch() + 3600;
                registry.messages.push(message);
            }
            let before = serde_json::to_value(&registry.messages).expect("messages");
            let summary =
                super::super::public_summary_from_registry(&context, &registry, "recipient");
            let value = serde_json::to_value(summary).expect("summary");
            let warning = &value["mailbox_quota_warning"];
            assert_eq!(warning["status"], status);
            assert_eq!(warning["message_count"], count);
            assert_eq!(warning["recovery"]["action"], "read_and_ack");
            assert!(!warning.to_string().contains("sender-"));
            assert_eq!(serde_json::to_value(&registry.messages).unwrap(), before);
        }
    }

    #[test]
    fn quota_warning_sender_error_names_recipient_read_and_ack() {
        use pretty_assertions::assert_eq;
        for quota in ["recipient-messages", "recipient-bytes"] {
            let mut registry = Registry::default();
            let count = if quota == "recipient-messages" {
                MAX_SESSION_MESSAGES
            } else {
                1
            };
            for index in 0..count {
                let bytes = if quota == "recipient-bytes" {
                    MAX_SESSION_BYTES
                } else {
                    1
                };
                registry
                    .messages
                    .push(quota_message(index, "recipient", "unread", bytes));
            }
            let before = serde_json::to_value(&registry.messages).unwrap();
            let error = admit(&mut registry, 1).expect_err("full recipient");
            assert_eq!(error.code(), "quota-exceeded");
            assert!(
                error.message().contains("message show"),
                "{}",
                error.message()
            );
            assert!(
                error.message().contains("message ack"),
                "{}",
                error.message()
            );
            assert_eq!(
                error.details().unwrap()["recovery"]["action"],
                "read_and_ack"
            );
            assert_eq!(serde_json::to_value(&registry.messages).unwrap(), before);
        }
    }

    #[test]
    fn quota_warning_thresholds_include_bytes_without_counting_retained_evidence() {
        use pretty_assertions::assert_eq;
        let mut registry = Registry::default();
        for index in 0..300 {
            registry
                .messages
                .push(quota_message(index, "recipient", "acknowledged", 16 * 1024));
        }
        registry.messages.push(quota_message(
            301,
            "recipient",
            "deleted",
            MAX_SESSION_BYTES,
        ));
        let mut expired = quota_message(302, "recipient", "unread", MAX_SESSION_BYTES);
        expired.expires_at_epoch = NOW;
        registry.messages.push(expired);
        let before = serde_json::to_value(&registry.messages).unwrap();
        assert!(quota_warning(&registry, "recipient", NOW).is_none());
        assert_eq!(serde_json::to_value(&registry.messages).unwrap(), before);
        let threshold = (MAX_SESSION_BYTES * 4).div_ceil(5);
        registry
            .messages
            .push(quota_message(303, "recipient", "read", threshold - 1));
        assert!(quota_warning(&registry, "recipient", NOW).is_none());
        registry.messages.last_mut().unwrap().body_bytes = threshold;
        assert_eq!(
            quota_warning(&registry, "recipient", NOW).unwrap()["status"],
            "near-limit"
        );
        registry.messages.last_mut().unwrap().body_bytes = MAX_SESSION_BYTES;
        assert_eq!(
            quota_warning(&registry, "recipient", NOW).unwrap()["status"],
            "at-limit"
        );
        assert!(quota_warning(&registry, "other-recipient", NOW).is_none());
    }

    #[test]
    fn unacknowledged_messages_still_hit_recipient_message_quota() {
        let mut registry = Registry::default();
        for index in 0..MAX_SESSION_MESSAGES {
            let state = if index % 2 == 0 { "unread" } else { "read" };
            registry
                .messages
                .push(quota_message(index, "recipient", state, 1));
        }
        let error = admit(&mut registry, 1).unwrap_err();
        assert_eq!(
            error.details().map(|details| details["quota"].clone()),
            Some(serde_json::json!("recipient-messages"))
        );
    }

    #[test]
    fn unacknowledged_bytes_still_hit_recipient_byte_quota() {
        let mut registry = Registry::default();
        registry
            .messages
            .push(quota_message(0, "recipient", "unread", MAX_SESSION_BYTES));
        registry
            .messages
            .push(quota_message(1, "recipient", "acknowledged", 1));
        let error = admit(&mut registry, 1).unwrap_err();
        assert_eq!(
            error.details().map(|details| details["quota"].clone()),
            Some(serde_json::json!("recipient-bytes"))
        );
    }

    #[test]
    fn maintenance_bounds_retained_terminal_mail_without_evicting_live_mail_or_receipts() {
        use pretty_assertions::assert_eq;
        let mut registry = Registry::default();
        for index in 0..1100 {
            registry
                .messages
                .push(quota_message(index, "recipient", "acknowledged", 8192));
        }
        registry
            .messages
            .push(quota_message(1100, "recipient", "unread", 5));
        registry.receipts.insert(
            "retained-replay".into(),
            super::super::IdempotencyReceipt {
                principal: "sender".into(),
                incarnation: "incarnation".into(),
                operation: "send".into(),
                digest: "fixture".into(),
                outcome: serde_json::json!({"message_id": "message-0"}),
                expires_at_epoch: NOW + 86400,
            },
        );
        let before = registry.messages.len();
        let before_bytes = registry
            .messages
            .iter()
            .map(|m| m.body_bytes)
            .sum::<usize>();
        super::super::clean_expired(&mut registry, NOW);
        eprintln!(
            "fixture terminal_count_before={before} terminal_count_after={} body_bytes_before={before_bytes} body_bytes_after={}",
            registry.messages.len(),
            registry
                .messages
                .iter()
                .map(|m| m.body_bytes)
                .sum::<usize>()
        );
        assert_eq!(registry.receipts.len(), 1);
        assert_eq!(
            registry.receipts["retained-replay"].outcome["message_id"],
            "message-0"
        );
        assert!(
            registry.messages.len() < before,
            "terminal mail must compact before its TTL or the whole-registry cap"
        );
        assert!(registry.messages.len() <= 1025);
        assert!(
            registry
                .messages
                .iter()
                .filter(|m| m.state == "acknowledged")
                .map(|m| m.body_bytes)
                .sum::<usize>()
                <= 4 * 1024 * 1024
        );
        assert_eq!(registry.messages.last().unwrap().message_id, "message-1100");
    }

    #[test]
    fn retained_terminal_messages_are_evicted_before_registry_cap_refuses() {
        let cap = super::super::MAX_REGISTRY_BYTES as usize;
        let mut registry = Registry::default();
        registry
            .messages
            .push(quota_message(0, "other", "acknowledged", cap - 10));
        registry
            .messages
            .push(quota_message(1, "other", "unread", 10));
        admit(&mut registry, 5).expect("terminal bytes must not starve live delivery");
        assert_eq!(registry.messages.len(), 1);
        assert_eq!(registry.messages[0].state, "unread");
    }

    #[test]
    fn eviction_keeps_the_reply_parent() {
        let cap = super::super::MAX_REGISTRY_BYTES as usize;
        let mut registry = Registry::default();
        registry
            .messages
            .push(quota_message(0, "other", "acknowledged", cap - 10));
        registry
            .messages
            .push(quota_message(1, "other", "acknowledged", 10));
        // Make the parent the oldest terminal message so only the guard keeps it.
        registry.messages[0].terminal_at_epoch = Some(0);
        admit_message(
            &mut registry,
            "new-sender",
            "recipient",
            5,
            Some("message-0"),
            NOW,
            NOW * 1_000,
        )
        .expect("evicting the other terminal message is enough");
        assert_eq!(registry.messages.len(), 1);
        assert_eq!(registry.messages[0].message_id, "message-0");
    }

    #[test]
    fn live_messages_alone_over_registry_cap_still_refuse() {
        let cap = super::super::MAX_REGISTRY_BYTES as usize;
        let mut registry = Registry::default();
        registry
            .messages
            .push(quota_message(0, "other", "unread", cap));
        let error = admit(&mut registry, 1).unwrap_err();
        assert_eq!(
            error.details().map(|details| details["quota"].clone()),
            Some(serde_json::json!("registry-message-bytes"))
        );
    }

    #[test]
    fn public_metadata_omits_body_and_incarnations() {
        let message = StoredMessage {
            schema_version: MESSAGE_VERSION.to_string(),
            message_id: "message".to_string(),
            sender_session_id: "sender".to_string(),
            sender_incarnation: "sender-private".to_string(),
            recipient_session_id: "recipient".to_string(),
            recipient_incarnation: "recipient-private".to_string(),
            state: "unread".to_string(),
            revision: 1,
            reply_to: None,
            reply_by_epoch: None,
            reply_sent_at_epoch: None,
            reply_depth: 0,
            created_at: "time".to_string(),
            created_at_epoch: 0,
            created_at_epoch_millis: 0,
            published_at_epoch_millis: None,
            expires_at: "time".to_string(),
            expires_at_epoch: 1,
            terminal_at_epoch: None,
            remote_created_at_epoch: None,
            forwarded_from_incarnation: None,
            forwarded_at_epoch: None,
            category: None,
            notification_suppressed: false,
            forwarding: None,
            resume_carry: None,
            body_bytes: 6,
            body: "canary".to_string(),
        };
        let serialized = serde_json::to_string(&metadata(&message)).expect("serialize");
        assert!(!serialized.contains("canary"));
        assert!(!serialized.contains("sender-private"));
        assert!(!serialized.contains("recipient-private"));
    }

    #[test]
    fn numeric_duration_limits_are_closed() {
        assert_eq!(parse_expiry(None).expect("default"), 86_400);
        assert_eq!(parse_expiry(Some("7d")).expect("maximum"), 604_800);
        assert!(parse_expiry(Some("8d")).is_err());
        assert!(parse_wait("61s").is_err());
    }

    #[test]
    fn coordination_review_reply_digest_does_not_depend_on_retained_parent_metadata() {
        let first = reply_request_digest("sender", "message", "body", 1, None);
        let retry = reply_request_digest("sender", "message", "body", 1, None);
        assert_eq!(first, retry);
        assert_ne!(
            first,
            reply_request_digest("sender", "message", "changed", 1, None)
        );
    }
}
