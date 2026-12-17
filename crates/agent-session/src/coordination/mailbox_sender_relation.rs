//! Descriptive sender lineage and recipient guidance; never an admission decision.
use std::collections::BTreeSet;

use nils_common::mailbox_notice::{
    DISPATCHER_GUIDANCE, PROMPT_PATH_PREFIX, PROMPT_PATH_SUFFIX, VERIFY_GUIDANCE,
};
use serde::Serialize;

use super::mailbox::StoredMessage;
use crate::lineage::Ancestor;
use crate::{CliContext, SessionRecord};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Relation {
    Parent,
    Ancestor,
    Peer,
}

impl Relation {
    fn label(self) -> &'static str {
        match self {
            Self::Parent => "parent",
            Self::Ancestor => "ancestor",
            Self::Peer => "peer",
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct View {
    sender_relation: Relation,
    guidance: String,
}

/// Read one bounded chain per projection, without remote I/O or prefix matching.
#[derive(Default)]
pub(super) struct SenderRelations {
    machine: String,
    ancestors: Vec<Ancestor>,
    prompt_file: Option<String>,
}

impl SenderRelations {
    pub(super) fn new(context: &CliContext, recipient: &SessionRecord) -> Self {
        let mut result = Self {
            prompt_file: recipient.prompt_file.clone(),
            ..Self::default()
        };
        let Some(lineage) = recipient.lineage.as_ref() else {
            return result;
        };
        if lineage.machine.is_empty() {
            return result;
        }
        result.machine = lineage.machine.clone();
        result.ancestors = crate::lineage::ancestors(context, recipient);
        result
    }

    /// A local sender is an ancestor when its id names an ancestor whose
    /// local record matched by creation time. A remote sender carries no
    /// creation time, so its claimed `(machine, id)` is matched against an
    /// ancestor that is not local, as a descriptive hint only.
    fn relation(&self, message: &StoredMessage) -> Relation {
        let remote = super::remote::sender_address(message);
        // Ingress machine names are claimed; real local senders are not remote-encoded.
        if remote
            .as_ref()
            .is_some_and(|address| address.machine == self.machine)
        {
            return Relation::Peer;
        }
        let position = self.ancestors.iter().position(|ancestor| {
            let reference = &ancestor.reference;
            match &remote {
                None => ancestor.local && reference.session_id == message.sender_session_id,
                Some(address) => {
                    !ancestor.local
                        && reference.machine == address.machine
                        && reference.session_id == address.session_id
                }
            }
        });
        match position {
            Some(0) => Relation::Parent,
            Some(_) => Relation::Ancestor,
            None => Relation::Peer,
        }
    }

    pub(super) fn view(&self, message: &StoredMessage) -> View {
        let sender_relation = self.relation(message);
        View {
            sender_relation,
            guidance: self.guidance(sender_relation != Relation::Peer),
        }
    }

    pub(super) fn inbox_view(&self, message: &StoredMessage) -> View {
        let sender_relation = self.relation(message);
        View {
            sender_relation,
            guidance: if sender_relation == Relation::Peer {
                String::new()
            } else {
                self.dispatcher_guidance()
            },
        }
    }

    pub(super) fn notice_guidance(&self, messages: &[&StoredMessage]) -> String {
        let mut relations: BTreeSet<_> = messages.iter().map(|m| self.relation(m)).collect();
        if relations.is_empty() {
            relations.insert(Relation::Peer);
        }
        let labels = relations
            .iter()
            .map(|r| format!("sender_relation={}", r.label()))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "{labels}\n{}",
            self.guidance(relations.iter().any(|r| *r != Relation::Peer))
        )
    }

    fn guidance(&self, dispatching: bool) -> String {
        let mut guidance = VERIFY_GUIDANCE.to_string();
        if dispatching {
            guidance.push('\n');
            guidance.push_str(&self.dispatcher_guidance());
        }
        guidance
    }

    fn dispatcher_guidance(&self) -> String {
        let mut guidance = DISPATCHER_GUIDANCE.to_string();
        if let Some(path) = &self.prompt_file {
            guidance.push_str(&format!("{PROMPT_PATH_PREFIX}{path}{PROMPT_PATH_SUFFIX}"));
        }
        guidance.push('.');
        guidance
    }
}

pub(super) fn inbox_guidance() -> String {
    format!(
        "Mailbox reminder dates bound the newest queued message. If you already read the inbox after that time, nothing new is waiting.\n{VERIFY_GUIDANCE}\nTo find new mail, run {} message inbox --state unread. Keep any explicit --session and authentication options. Repeat with --cursor and the same filters while next_cursor is present. Use message show to read listed messages. Full guidance is read from the inbox.",
        crate::executable()
    )
}
