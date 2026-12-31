//! Digest-bound tier on the immutable marker. Legacy and policy-free appends
//! omit the entire field from both the wire object and the digest preimage.
use super::{ForgeError, ReviewStateChain, ReviewStateRecord, state_conflict};
use super::{ReviewLoopBudget, ReviewLoopState, ReviewLoopTransition, latest_review_loop_state};
pub use agent_workflow_primitives::review_risk::RiskTier;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<super::depth::ReviewEvidence>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_loop: bool,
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

pub(crate) fn first_review(records: &[ReviewStateRecord]) -> Option<&ReviewStateRecord> {
    records.iter().find(|row| {
        super::acceptance::record_state(row).is_some()
            && !row.tier.as_ref().is_some_and(|t| t.exemption.is_some())
    })
}

impl ReviewStateChain {
    /// Only the first review enrolls a PR. Assignment and extension records
    /// cannot opt an existing review in or erase an earlier enrollment.
    pub(crate) fn enrolled(&self) -> bool {
        first_review(&self.records)
            .and_then(|r| r.tier.as_ref())
            .is_some_and(|t| t.review_loop)
    }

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

/// Resolve the cap before either the round check or a durable stop uses it.
pub(crate) fn observation_previous<'a>(
    chain: &'a ReviewStateChain,
    tier: Option<&TierEvidence>,
) -> Option<Cow<'a, ReviewLoopState>> {
    if tier.is_some_and(|t| t.review_loop) && first_review(&chain.records).is_none() {
        // A retained exemption is a delivery receipt, not round zero.
        return None;
    }
    let previous = latest_review_loop_state(chain)?;
    let Some(tier) = tier else {
        return Some(Cow::Borrowed(previous));
    };
    let prior = chain.last_tier().map(|evidence| evidence.effective);
    let max = if tier.review_loop || (chain.enrolled() && tier.effective > RiskTier::Low) {
        enrolled_limit(previous, tier)
    } else if tier.effective == RiskTier::Low && prior != Some(RiskTier::Low) {
        previous
            .extensions
            .iter()
            .filter(|entry| entry.budget_field == "max_repair_rounds")
            .fold(1u32, |cap, entry| cap.saturating_add(entry.increment))
    } else if tier.effective > RiskTier::Low && prior == Some(RiskTier::Low) {
        previous
            .budget
            .max_repair_rounds
            .saturating_sub(1)
            .saturating_add(ReviewLoopBudget::default().max_repair_rounds)
    } else {
        previous.budget.max_repair_rounds
    };
    if max == previous.budget.max_repair_rounds {
        return Some(Cow::Borrowed(previous));
    }
    let mut previous = previous.clone();
    previous.budget.max_repair_rounds = max;
    Some(Cow::Owned(previous))
}

pub(super) fn enrolled_limit(previous: &ReviewLoopState, tier: &TierEvidence) -> u32 {
    let extended = previous
        .extensions
        .iter()
        .filter(|entry| entry.budget_field == "max_repair_rounds")
        .fold(repair_limit(tier), |cap, entry| {
            cap.saturating_add(entry.increment)
        });
    previous.budget.max_repair_rounds.max(extended)
}

pub(super) fn repair_limit(tier: &TierEvidence) -> u32 {
    match tier.effective {
        RiskTier::Low => 1,
        RiskTier::None | RiskTier::Medium if tier.review_loop => 1,
        RiskTier::High if tier.review_loop => 2,
        _ => ReviewLoopBudget::default().max_repair_rounds,
    }
}

pub(crate) fn observation_genesis(
    mut transition: ReviewLoopTransition,
    tier: Option<&TierEvidence>,
) -> ReviewLoopTransition {
    if let Some(tier) = tier {
        transition.state.budget.max_repair_rounds = repair_limit(tier);
    }
    transition
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::review_state::*;
    use pretty_assertions::assert_eq;

    fn evidence(tier: RiskTier) -> TierEvidence {
        TierEvidence {
            calculated: tier,
            effective: tier,
            policy_commit: "a".repeat(40),
            policy_digest: sha256_digest(b"policy"),
            base: "a".repeat(40),
            merge_base: "a".repeat(40),
            production_lines: 0,
            reason: "classified".into(),
            raised: None,
            exemption: None,
            review: None,
            review_loop: false,
        }
    }

    fn remember(chain: &mut ReviewStateChain, state: ReviewLoopState, tier: Option<TierEvidence>) {
        let expected_head = state.head_sha.clone();
        let row = ReviewStateRecord::new(
            "sample/widgets",
            5,
            expected_head,
            chain.records.len() as u64,
            chain.tip_digest.clone(),
            ReviewStatePayload::ReviewLoop { state },
        )
        .unwrap()
        .with_tier(tier)
        .unwrap();
        chain.tip_digest = Some(row.record_digest.clone());
        chain.records.push(row);
    }

    fn observe_configured(
        chain: &ReviewStateChain,
        head: &str,
        tier: &TierEvidence,
    ) -> Result<ReviewLoopTransition, ForgeError> {
        let previous = observation_previous(chain, Some(tier));
        observe_review_loop(previous.as_deref(), head, &[])
            .map(|transition| observation_genesis(transition, previous.is_none().then_some(tier)))
    }

    #[test]
    fn a_high_second_repair_uses_the_ordinary_allowance_immediately() {
        let mut chain = parse_chain(std::iter::empty::<&str>(), "sample/widgets", 5).unwrap();
        let low = evidence(RiskTier::Low);
        let high = evidence(RiskTier::High);
        for head in ["1".repeat(40), "2".repeat(40)] {
            let state = observe_configured(&chain, &head, &low).unwrap().state;
            remember(&mut chain, state, Some(low.clone()));
        }
        let second = observe_configured(&chain, &"3".repeat(40), &high);
        assert_eq!(
            second
                .map(|result| (result.state.round, result.state.budget.max_repair_rounds))
                .map_err(|error| error.kind().to_string()),
            Ok((2, ReviewLoopBudget::default().max_repair_rounds))
        );
    }

    #[test]
    fn an_untiered_second_round_transitions_to_low_with_an_extendable_stop() {
        let mut chain = parse_chain(std::iter::empty::<&str>(), "sample/widgets", 5).unwrap();
        let low = evidence(RiskTier::Low);
        let head = "3".repeat(40);
        for revision in ["1".repeat(40), "2".repeat(40), head.clone()] {
            let state = observe_review_loop(latest_review_loop_state(&chain), &revision, &[])
                .unwrap()
                .state;
            remember(&mut chain, state, None);
        }
        let error = observe_configured(&chain, &head, &low).unwrap_err();
        assert_eq!(error.kind(), "review_round_limit_exceeded");
        let stopped = record_review_loop_hard_stop(
            &observation_previous(&chain, Some(&low)).unwrap(),
            &head,
            &[],
            chain.tip_digest.as_deref().unwrap(),
            &error,
        )
        .unwrap();
        assert_eq!(stopped.budget.max_repair_rounds, 1);
        assert_eq!(stopped.round, 2);
        let stop = stopped.hard_stop.as_ref().unwrap().clone();
        remember(&mut chain, stopped.clone(), Some(low.clone()));
        let extended = apply_review_loop_extension(
            &stopped,
            stop.proposal_digest,
            "https://github.com/sample/widgets/pull/5#issuecomment-19".into(),
            &stop.code,
            &stop.budget_field,
            1,
        )
        .unwrap();
        remember(&mut chain, extended, None);
        let resumed = observe_configured(&chain, &head, &low).unwrap();
        assert_eq!(resumed.state.budget.max_repair_rounds, 2);
        assert_eq!(resumed.state.round, 2);
        assert!(resumed.state.hard_stop.is_none());
        assert!(resumed.changed);
    }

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
            review: None,
            review_loop: false,
        };
        let h = "b".repeat(40);
        let chain = parse_chain(std::iter::empty::<&str>(), "sample/widgets", 5).unwrap();
        let first = observe_configured(&chain, &h, &evidence).unwrap();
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
        remember(&mut chain, extended, None);
        assert_eq!(
            observe_configured(&chain, &next, &evidence)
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
            observe_configured(&chain, &next, &high)
                .unwrap()
                .state
                .budget
                .max_repair_rounds,
            ReviewLoopBudget::default().max_repair_rounds + 1
        );
    }
}
