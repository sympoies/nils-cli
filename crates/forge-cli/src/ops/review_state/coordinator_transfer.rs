//! Planned rotation changes only the coordinator of an existing assignment.
use super::{ReviewStateChain, ReviewStatePayload, ReviewStateRecord, state_conflict};
use crate::error::ForgeError;
use crate::ops::pr_review_handoff::ReviewHandoff;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub old_coordinator_digest: String,
    pub new_coordinator_digest: String,
}

impl Transfer {
    pub(super) fn validate(
        &self,
        active: Option<&ReviewHandoff>,
        record: &ReviewStateRecord,
    ) -> Result<(), ForgeError> {
        let invalid = || state_conflict("invalid live coordinator transfer", None);
        let owner = active.ok_or_else(invalid)?;
        let valid_digest = |value: &str| {
            value.strip_prefix("sha256:").is_some_and(|hex| {
                hex.len() == 64
                    && hex
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        };
        if owner.surrendered
            || owner.returned_reason.is_some()
            || self.old_coordinator_digest != owner.coordinator_digest
            || self.new_coordinator_digest == owner.coordinator_digest
            || self.new_coordinator_digest == owner.reviewer_digest
            || !valid_digest(&self.old_coordinator_digest)
            || !valid_digest(&self.new_coordinator_digest)
            || record.assignment_generation != Some(owner.assignment_generation)
            || record.tier.is_some()
            || record.expected_head.len() != 40
            || !record.expected_head.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        Ok(())
    }
}

// Never change a digest-covered record. Later handoffs already carry the
// effective coordinator and start a new projection from that assignment.
pub(crate) fn effective_handoff(chain: &ReviewStateChain) -> Option<ReviewHandoff> {
    let mut coordinator = None;
    for row in chain.records.iter().rev() {
        match &row.payload {
            ReviewStatePayload::ReviewCoordinatorTransfer { transfer } if coordinator.is_none() => {
                coordinator = Some(&transfer.new_coordinator_digest)
            }
            ReviewStatePayload::ReviewHandoff { handoff } => {
                let mut owner = handoff.clone();
                if let Some(digest) = coordinator {
                    owner.coordinator_digest.clone_from(digest);
                }
                return Some(owner);
            }
            _ => {}
        }
    }
    None
}
