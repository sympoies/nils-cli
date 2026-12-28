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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption: Option<ReviewExemption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewExemption {
    pub owner_digest: String,
    pub reason: ExemptionReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExemptionReason {
    ReproducedOutput,
    ReleaseBump,
    DevlogFold,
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
        || evidence.exemption.as_ref().is_some_and(|receipt| {
            let super::ReviewStatePayload::ReviewLoop { state } = &record.payload else {
                return true;
            };
            evidence.effective != RiskTier::None
                || !valid_hash(&receipt.owner_digest)
                || record.generation != 0
                || state.head_sha != record.expected_head
                || state.round != 0
                || !state.extensions.is_empty()
                || !state.findings.is_empty()
                || state.hard_stop.is_some()
        })
        || evidence.reason.trim().is_empty()
    {
        return Err(state_conflict(
            "review tier evidence is incomplete or lowers the PR floor",
            None,
        ));
    }
    Ok(Some(expected))
}

/// Set the allowance on the observation that establishes the tier. Later
/// observations inherit the stored budget including any approved extension.
pub(crate) fn apply_budget(
    chain: &ReviewStateChain,
    tier: Option<&TierEvidence>,
    mut transition: super::ReviewLoopTransition,
) -> Result<super::ReviewLoopTransition, ForgeError> {
    let Some(tier) = tier else {
        return Ok(transition);
    };
    let prior = chain.last_tier().map(|evidence| evidence.effective);
    let budget = &mut transition.state.budget;
    if tier.effective == RiskTier::Low && prior != Some(RiskTier::Low) {
        budget.max_repair_rounds = 1;
    } else if tier.effective > RiskTier::Low && prior == Some(RiskTier::Low) {
        // Escalation restores the ordinary allowance and keeps authorized increments.
        budget.max_repair_rounds = budget
            .max_repair_rounds
            .saturating_sub(1)
            .saturating_add(super::ReviewLoopBudget::default().max_repair_rounds);
    }
    if transition.state.round > budget.max_repair_rounds {
        return Err(super::review_stop(
            "review_round_limit_exceeded",
            "review repair-round budget is exhausted",
            format!(
                "round={}; max_repair_rounds={}",
                transition.state.round, budget.max_repair_rounds
            ),
        ));
    }
    Ok(transition)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::review_state::*;

    #[test]
    fn quick_budget_stops_the_second_repair_and_keeps_an_approved_increment() {
        let evidence = TierEvidence {
            calculated: RiskTier::Low,
            effective: RiskTier::Low,
            policy_commit: "a".repeat(40),
            policy_digest: sha256_digest(b"policy"),
            base: "a".repeat(40),
            merge_base: "a".repeat(40),
            production_lines: 0,
            reason: "docs_or_additive_tests".into(),
            raised: None,
            exemption: None,
        };
        let h = "b".repeat(40);
        let chain = parse_chain(std::iter::empty::<&str>(), "sample/widgets", 5).unwrap();
        let first = apply_budget(
            &chain,
            Some(&evidence),
            observe_review_loop(None, &h, &[]).unwrap(),
        )
        .unwrap();
        assert_eq!(first.state.round, 0);
        let repair = "c".repeat(40);
        let fixed = observe_review_loop(Some(&first.state), &repair, &[])
            .unwrap()
            .state;
        assert_eq!(fixed.round, 1);
        let next = "d".repeat(40);
        let err = observe_review_loop(Some(&fixed), &next, &[]).unwrap_err();
        assert_eq!(err.kind(), "review_round_limit_exceeded");
        let stopped =
            record_review_loop_hard_stop(&fixed, &next, &[], &sha256_digest(b"tip"), &err).unwrap();
        let stop = stopped.hard_stop.as_ref().unwrap();
        let extended = apply_review_loop_extension(
            &stopped,
            stop.proposal_digest.clone(),
            "https://github.com/sample/widgets/pull/5#issuecomment-19".into(),
            &stop.code,
            &stop.budget_field,
            1,
        )
        .unwrap();
        let mut chain = chain;
        chain.records.push(
            ReviewStateRecord::new(
                "sample/widgets",
                5,
                &h,
                0,
                None,
                ReviewStatePayload::ReviewLoop { state: first.state },
            )
            .unwrap()
            .with_tier(Some(evidence.clone()))
            .unwrap(),
        );
        let last = observe_review_loop(Some(&extended), &next, &[]).unwrap();
        assert_eq!(
            apply_budget(&chain, Some(&evidence), last.clone())
                .unwrap()
                .state
                .budget
                .max_repair_rounds,
            2
        );
        let high = TierEvidence {
            calculated: RiskTier::High,
            effective: RiskTier::High,
            ..evidence
        };
        assert_eq!(
            apply_budget(&chain, Some(&high), last)
                .unwrap()
                .state
                .budget
                .max_repair_rounds,
            ReviewLoopBudget::default().max_repair_rounds + 1
        );
    }
}
