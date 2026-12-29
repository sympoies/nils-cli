//! Digest-bound tier on the immutable marker. Legacy and policy-free appends
//! omit the entire field from both the wire object and the digest preimage.
use super::{ForgeError, ReviewStateChain, ReviewStateRecord, state_conflict};
pub use agent_workflow_primitives::review_risk::RiskTier;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierEvidence {
    pub calculated: RiskTier,
    pub effective: RiskTier,
    pub policy_commit: String,
    pub policy_digest: String,
    pub base: String,
    pub merge_base: String,
    pub production_lines: u64,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raised: Option<TierRaise>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierRaise {
    pub requested: RiskTier,
    pub role: RaiseRole,
    pub actor_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RaiseRole {
    Author,
    Reviewer,
}

impl ReviewStateChain {
    pub fn last_tier(&self) -> Option<&TierEvidence> {
        self.records
            .iter()
            .rev()
            .find_map(|record| record.tier.as_ref())
    }
}

impl ReviewStateRecord {
    pub fn with_tier(mut self, evidence: Option<TierEvidence>) -> Result<Self, ForgeError> {
        self.tier = evidence;
        self.record_digest = self.compute_digest()?;
        Ok(self)
    }
}

/// Extensions, reassignment and a temporary policy removal do not reset the
/// previously recorded floor. A configured observation can only raise it.
pub(crate) fn check_floor(
    chain: &ReviewStateChain,
    record: &ReviewStateRecord,
) -> Result<(), ForgeError> {
    validate_record(chain.last_tier().map(|prior| prior.effective), record).map(|_| ())
}

pub(super) fn validate_record(
    prior: Option<RiskTier>,
    record: &ReviewStateRecord,
) -> Result<Option<RiskTier>, ForgeError> {
    let Some(evidence) = &record.tier else {
        return Ok(prior);
    };
    let valid_hash = |h: &str| {
        h.strip_prefix("sha256:")
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let floor = prior.unwrap_or(RiskTier::None).max(evidence.calculated);
    let expected = evidence
        .raised
        .as_ref()
        .map_or(floor, |raise| raise.requested);
    if [
        record.expected_head.as_str(),
        &evidence.policy_commit,
        &evidence.base,
        &evidence.merge_base,
    ]
    .into_iter()
    .any(|sha| sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()))
        || !valid_hash(&evidence.policy_digest)
        || evidence.effective != expected
        || evidence
            .raised
            .as_ref()
            .is_some_and(|raise| raise.requested <= floor || !valid_hash(&raise.actor_digest))
        || evidence.reason.trim().is_empty()
    {
        return Err(state_conflict(
            "review tier evidence is incomplete or lowers the PR floor",
            None,
        ));
    }
    Ok(Some(expected))
}
