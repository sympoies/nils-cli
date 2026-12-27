//! Cross-machine half of the stopped-source transfer (`sympoies/nils-cli#3968`).
//!
//! The operator command only queues, because it has no relay credential. The
//! daemon proves the source stopped again before each POST, and the command
//! marks a source message only after a persisted receipt.
use std::path::Path;

use super::*;

/// The envelope for mail moved from a stopped session (`sympoies/salon#1462`).
pub(super) const ENVELOPE: &str = "agent-session.remote-transfer.v1";
/// Marks a journal entry as a transfer. A session's idempotency key cannot
/// hold a space, so no send collides with it.
const KEY_PREFIX: &str = "transfer ";

pub(super) fn is_transfer(item: &Retained) -> bool {
    matches!(item.sender, Origin::Session(_)) && item.idempotency_key.starts_with(KEY_PREFIX)
}

/// The schema a received envelope has to carry. A transfer always has a
/// session sender and provenance, and never a recipient label expectation.
pub(super) fn expected_schema(envelope: &Envelope<Origin>) -> &str {
    if envelope.schema_version == ENVELOPE
        && matches!(envelope.from, Origin::Session(_))
        && envelope.forwarding.is_some()
        && envelope.expect_label.is_none()
    {
        return ENVELOPE;
    }
    envelope_version(
        &envelope.from,
        envelope.category.is_some() || envelope.forwarding.is_some(),
        envelope.expect_label.is_some(),
    )
}

/// Why the daemon must not POST this transfer now. The caller records it like
/// a relay refusal, so nothing is sent for a source that may be running.
pub(super) fn send_refusal(
    context: &CliContext,
    tmux_bin: &Path,
    envelope: &Envelope<Origin>,
) -> Option<CliError> {
    if envelope.schema_version != ENVELOPE {
        return None;
    }
    prove_source(context, tmux_bin, envelope).err()
}

fn prove_source(
    context: &CliContext,
    tmux_bin: &Path,
    envelope: &Envelope<Origin>,
) -> Result<(), CliError> {
    let (Origin::Session(from), Some(hop)) = (
        &envelope.from,
        envelope
            .forwarding
            .as_ref()
            .and_then(|provenance| provenance.hops.last()),
    ) else {
        return Err(invalid());
    };
    // An unreadable or unproven state is retried; only proof refuses.
    let retry = || {
        CliError::runtime(
            "coordination-unavailable",
            "the transfer source cannot be proven stopped yet",
            None,
        )
    };
    let gone = || {
        CliError::data(
            "message-not-found",
            "the transfer source no longer holds the message",
            None,
        )
    };
    // Dropped on return: no guard spans the relay POST.
    let _lock =
        crate::acquire_session_record_lock(context, &from.session_id).map_err(|_| retry())?;
    let record =
        crate::load_session_record(context, &from.session_id).map_err(|error| {
            match error.code() {
                "session-not-found" => gone(),
                _ => retry(),
            }
        })?;
    crate::delete_recovery::stopped::verify_stopped_runtime(
        context,
        &record,
        &from.session_incarnation,
        tmux_bin,
    )
    .map_err(|error| match error.code() {
        "session-incarnation-conflict" | "session-state-mismatch" => CliError::data(
            "transfer-source-not-stopped",
            "the transfer source is running or was replaced",
            None,
        ),
        _ => retry(),
    })?;
    let now = now_epoch();
    super::super::lock_registry_observational(context)
        .map_err(|_| retry())?
        .registry
        .messages
        .iter()
        .any(|message| {
            message.message_id == hop.source_message_id
                && message.recipient_session_id == from.session_id
                && message.recipient_incarnation == from.session_incarnation
                && message.state == "unread"
                && message.expires_at_epoch > now
        })
        .then_some(())
        .ok_or_else(gone)
}

/// What the journal knows about one source message and one destination.
pub(in crate::coordination) enum Held {
    /// Nothing is held or pending. `refused` is the last definitive refusal.
    Nowhere {
        refused: Option<(String, Option<String>)>,
    },
    Queued {
        message_id: String,
    },
    /// The destination may hold it. Only a transfer envelope can be replayed.
    Unknown {
        message_id: String,
        reason: Option<String>,
        replayable: bool,
    },
    Delivered {
        message_id: String,
        persisted_at_epoch: i64,
        notification_suppressed: bool,
        forwarded: bool,
    },
    /// A transfer to another destination holds or may hold a copy.
    Elsewhere,
}

/// A new transfer envelope's content, taken from the unread source message.
pub(in crate::coordination) struct Draft {
    pub source_message_id: String,
    pub message_id: String,
    pub body: String,
    pub category: Option<crate::cli::MessageCategory>,
    pub expires_at_epoch: i64,
    pub forwarding: super::super::forwarding::Provenance,
}

/// The journal, locked for one transfer pass. Lock the registry first.
pub(in crate::coordination) struct Ledger(LockedJournal);

impl Ledger {
    pub(in crate::coordination) fn open(context: &CliContext) -> Result<Self, CliError> {
        lock_journal(context).map(Self)
    }

    /// Look up both transfers and ordinary forwards of the source message: a
    /// copy the source forwarded to the destination must not be sent again.
    pub(in crate::coordination) fn held(
        &self,
        from: &Address,
        to: &Address,
        source_message_id: &str,
    ) -> Held {
        let journal = &self.0.registry;
        // The session, not the whole address: the daemon's machine name may
        // differ from the one this command would derive, and a resume keeps the
        // message id under a new incarnation.
        let items: Vec<Retained> = journal
            .remote_outbox
            .iter()
            .map(Outbox::identity)
            .chain(journal.retained.iter().cloned())
            .filter(|item| {
                matches!(&item.sender, Origin::Session(sender)
                    if sender.session_id == from.session_id)
                    && item
                        .forwarding
                        .as_ref()
                        .and_then(|provenance| provenance.hops.last())
                        .is_some_and(|hop| hop.source_message_id == source_message_id)
            })
            .collect();
        let here = |state: &str| {
            items
                .iter()
                .rfind(|item| &item.recipient == to && item.state == state)
        };
        if let Some(item) = here("delivered") {
            return Held::Delivered {
                message_id: item.message_id.clone(),
                persisted_at_epoch: item.persisted_at_epoch.unwrap_or_else(now_epoch),
                notification_suppressed: item.notification_suppressed.unwrap_or(false),
                forwarded: !is_transfer(item),
            };
        }
        if let Some(item) = here("queued") {
            return Held::Queued {
                message_id: item.message_id.clone(),
            };
        }
        if items.iter().any(|item| {
            &item.recipient != to
                && is_transfer(item)
                && matches!(
                    item.state.as_str(),
                    "queued" | "delivery-unknown" | "delivered"
                )
        }) {
            return Held::Elsewhere;
        }
        if let Some(item) = here("delivery-unknown") {
            return Held::Unknown {
                message_id: item.message_id.clone(),
                reason: item.reason.clone(),
                // The source check refuses an envelope from before a resume.
                replayable: is_transfer(item)
                    && matches!(&item.sender, Origin::Session(sender)
                        if sender.session_incarnation == from.session_incarnation),
            };
        }
        Held::Nowhere {
            refused: here("rejected").map(|item| (item.message_id.clone(), item.reason.clone())),
        }
    }

    pub(in crate::coordination) fn send(
        &mut self,
        registry: &mut super::super::LockedRegistry,
        from: &Address,
        to: &Address,
        draft: Draft,
        now: i64,
    ) -> Result<(), CliError> {
        let envelope = Envelope {
            schema_version: ENVELOPE.into(),
            message_id: draft.message_id,
            from: Origin::Session(from.clone()),
            to: to.clone(),
            body_sha256: digest_bytes(draft.body.as_bytes()),
            body: draft.body,
            created_at_epoch: now,
            expires_at_epoch: draft.expires_at_epoch,
            reply_to: None,
            reply_by_epoch: None,
            reply_depth: 0,
            category: draft.category,
            forwarding: Some(draft.forwarding),
            expect_label: None,
        };
        let key = format!("{KEY_PREFIX}{}", draft.source_message_id);
        self.queue(registry, envelope, key, 0, now)
    }

    /// Queue an unconfirmed envelope again, byte for byte, so that the
    /// destination recognizes a copy it already holds. The attempt count stays,
    /// so a later refusal cannot claim nondelivery.
    pub(in crate::coordination) fn resend(
        &mut self,
        registry: &mut super::super::LockedRegistry,
        message_id: &str,
        body: String,
        now: i64,
    ) -> Result<(), CliError> {
        // Every save compacts an unconfirmed session entry out of the outbox.
        let position = self
            .0
            .registry
            .retained
            .iter()
            .position(|item| item.message_id == message_id)
            .ok_or_else(journal_error)?;
        let prior = self.0.registry.retained[position].clone();
        let envelope = Envelope {
            schema_version: ENVELOPE.into(),
            message_id: prior.message_id.clone(),
            from: prior.sender.clone(),
            to: prior.recipient.clone(),
            body_sha256: digest_bytes(body.as_bytes()),
            body,
            created_at_epoch: prior.created_at_epoch.ok_or_else(journal_error)?,
            expires_at_epoch: prior.expires_at_epoch,
            reply_to: None,
            reply_by_epoch: None,
            reply_depth: 0,
            category: prior.category,
            forwarding: prior.forwarding.clone(),
            expect_label: None,
        };
        self.0.registry.retained.remove(position);
        self.queue(
            registry,
            envelope,
            prior.idempotency_key.clone(),
            prior.attempts,
            now,
        )
        .inspect_err(|_| self.0.registry.retained.push(prior))
    }

    fn queue(
        &mut self,
        registry: &mut super::super::LockedRegistry,
        envelope: Envelope<Origin>,
        idempotency_key: String,
        attempts: u64,
        now: i64,
    ) -> Result<(), CliError> {
        reply_obligation::recover(registry, &self.0.registry)?;
        self.0.registry.compact(now);
        let host = envelope.from.projection()["machine"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.0.registry.check_room(&host, &envelope.to.machine)?;
        let request_digest = digest_bytes(&serde_json::to_vec(&envelope).map_err(|_| invalid())?);
        let item = Outbox {
            clears_reply_obligation: false,
            envelope,
            request_digest,
            idempotency_key,
            state: "queued".into(),
            attempts,
            next_attempt_epoch: now,
            last_attempt_at_epoch: None,
            state_changed_at_epoch: Some(now),
            receipt: None,
            reason: None,
            refusal_details: None,
        };
        let bytes = self.0.push_bounded(item, &host)?;
        self.0.write(&bytes)
    }
}
