//! The committed half of resume launch evidence.
//!
//! Every broker move stores a link beside the broker it installs, in the same
//! registry transaction as the move and its mail carry. A release that does not
//! know the field drops it on its next save, so a missing link is a gap in the
//! evidence and never proof of anything.
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{BrokerRecord, Registry, heartbeat_state, registry_read};
use crate::{CliContext, CliError, SessionRecord};

/// One launch of a session. Generations repeat after a restored record, so
/// only the pair identifies a launch.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Position {
    pub(crate) session_incarnation: String,
    pub(crate) runtime_generation: u64,
}

impl Position {
    /// `None` for a record that names no launch.
    pub(crate) fn of(record: &SessionRecord) -> Option<Self> {
        Some(Self {
            session_incarnation: super::incarnation(record).ok()?,
            runtime_generation: record.runtime.as_ref()?.generation,
        })
    }

    fn of_broker(broker: &BrokerRecord) -> Self {
        Self {
            session_incarnation: broker.incarnation.clone(),
            runtime_generation: broker.generation,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Writer {
    Created,
    Resume,
    OwnerRecovery,
}

/// A row this move carried, at the revision the carry gave it. No content.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Carried {
    pub(crate) message_id: String,
    pub(crate) revision: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct BrokerLink {
    /// Distinguishes a recreated session that reused the ID.
    session_created_at: String,
    /// Position in this session's carry history.
    pub(crate) sequence: u64,
    pub(crate) writer: Writer,
    /// The broker this move replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) from: Option<Position>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) carried: Vec<Carried>,
}

/// Link the installed broker to the one it replaced. Call after the carry and
/// before the save that commits both.
pub(super) fn record_move(
    registry: &mut Registry,
    record: &SessionRecord,
    previous: Option<&BrokerRecord>,
    writer: Writer,
) {
    let Some(current) = registry.brokers.get(&record.id) else {
        return;
    };
    let current = current.incarnation.clone();
    let carried = previous.map_or_else(Vec::new, |previous| {
        registry
            .messages
            .iter()
            .filter(|message| {
                message.recipient_session_id == record.id
                    && message.recipient_incarnation == current
                    && message
                        .resume_carry
                        .as_ref()
                        .is_some_and(|carry| carry.from_incarnation == previous.incarnation)
            })
            .map(|message| Carried {
                message_id: message.message_id.clone(),
                revision: message.revision,
            })
            .collect()
    });
    let sequence = previous
        .and_then(|previous| previous.resume_evidence.as_ref())
        .filter(|link| link.session_created_at == record.created_at)
        .map_or(u64::from(writer != Writer::Created), |link| {
            link.sequence.saturating_add(1)
        });
    let link = BrokerLink {
        session_created_at: record.created_at.clone(),
        sequence,
        writer,
        from: previous.map(Position::of_broker),
        carried,
    };
    if let Some(broker) = registry.brokers.get_mut(&record.id) {
        broker.resume_evidence = Some(link);
    }
}

/// Only unreserved links may be dropped for space. The normal registry
/// quota applies if the retained evidence still does not fit.
pub(super) fn drop_links(registry: &mut Registry) -> bool {
    let mut dropped = false;
    for (id, broker) in &mut registry.brokers {
        if !registry.handover.unknown && !registry.handover.brokers.contains(id) {
            dropped |= broker.resume_evidence.take().is_some();
        }
    }
    dropped
}

/// The committed broker of one session.
#[derive(Clone, Debug)]
pub(crate) struct CommittedBroker {
    pub(crate) position: Position,
    /// Stopped with no usable capability.
    pub(crate) revoked: bool,
    /// Absent unless it was written for this creation of the session.
    pub(crate) link: Option<BrokerLink>,
}

/// One committed registry generation, read without the registry lock. Only a
/// holder of the session record lock can move the session's broker, so that
/// caller reads a settled position.
pub(crate) struct Committed(Arc<Registry>);

impl Committed {
    pub(crate) fn read(context: &CliContext) -> Result<Self, CliError> {
        let root = heartbeat_state::observational_root(context)?;
        Ok(Self(
            registry_read::load(&root.join(super::REGISTRY_FILE))?.unwrap_or_default(),
        ))
    }

    pub(crate) fn of(registry: &Registry) -> Self {
        Self(Arc::new(registry.clone()))
    }

    pub(crate) fn broker(&self, record: &SessionRecord) -> Option<CommittedBroker> {
        let broker = self.0.brokers.get(&record.id)?;
        Some(CommittedBroker {
            position: Position::of_broker(broker),
            revoked: broker.state == "stopped" && broker.capability_digest.is_empty(),
            link: broker
                .resume_evidence
                .clone()
                .filter(|link| link.session_created_at == record.created_at),
        })
    }

    /// Whether a carry from one launch to the other ever committed.
    pub(crate) fn carried(&self, session_id: &str, from: &str, to: &str) -> bool {
        self.0.messages.iter().any(|message| {
            message.recipient_session_id == session_id
                && message.recipient_incarnation == to
                && message
                    .resume_carry
                    .as_ref()
                    .is_some_and(|carry| carry.from_incarnation == from)
        })
    }
}

/// The registry half of [`super::owner_recovery`], which needs the calling
/// process to descend from the session's own pane.
#[cfg(test)]
pub(crate) fn move_for_test(
    context: &CliContext,
    registry: &mut Registry,
    record: &SessionRecord,
    current: &str,
) {
    let previous = registry.brokers[&record.id].clone();
    let broker = registry.brokers.get_mut(&record.id).expect("broker");
    broker.incarnation = current.to_string();
    broker.generation = record.runtime.as_ref().expect("runtime").generation;
    broker.runtime_identity = record.extra.get(crate::DELETE_TMUX_IDENTITY_KEY).cloned();
    broker.capability_digest = super::digest_bytes(b"recovered");
    broker.state = "ready".to_string();
    super::mailbox::carry_unread_after_verified_resume(
        context,
        registry,
        &record.id,
        &record.created_at,
        &previous.incarnation,
        current,
        super::now_epoch(),
    );
    record_move(registry, record, Some(&previous), Writer::OwnerRecovery);
}

#[cfg(test)]
pub(crate) fn compact_for_test(registry: &mut Registry) -> bool {
    drop_links(registry)
}
