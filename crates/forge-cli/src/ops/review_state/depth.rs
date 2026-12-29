//! Immutable comparison and reverse-test evidence for enrolled reviews.
use super::{ForgeError, ReviewStatePayload, ReviewStateRecord, state_conflict, tier::RiskTier};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Full,
    RepairDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewEvidence {
    pub scope: Scope,
    pub base: String,
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_check: Option<ReverseCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReverseCheck {
    pub head: String,
    pub test: String,
    pub observed_failure: String,
    pub paths: Vec<String>,
    pub blobs: BTreeMap<String, String>,
    pub reviewer_digest: String,
}

/// Follow only content-neutral rebase links after the last review. Designated
/// publication independently verifies every link against git before admission.
pub(crate) fn comparison(records: &[ReviewStateRecord]) -> Option<(&str, &str)> {
    let i = records
        .iter()
        .rposition(|r| r.tier.as_ref().is_some_and(|t| t.review.is_some()))?;
    let tier = records[i].tier.as_ref()?;
    let mut head = tier.review.as_ref()?.head.as_str();
    let mut base = tier.merge_base.as_str();
    for row in &records[i + 1..] {
        if let ReviewStatePayload::ReviewLoopRebase { rebase, .. } = &row.payload {
            if rebase.from_head != head
                || rebase.old_base != base
                || row.assignment_generation.is_none()
            {
                return None;
            }
            head = &rebase.to_head;
            base = &rebase.new_base;
        }
    }
    Some((head, base))
}

pub(crate) fn valid_scope(
    records: &[ReviewStateRecord],
    scope: Scope,
    base: &str,
    head: &str,
    merge_base: &str,
) -> bool {
    match scope {
        Scope::Full => base == merge_base,
        Scope::RepairDiff => comparison(records).is_some_and(|(prior, prior_base)| {
            // A retry covers the original diff, never head against itself.
            prior_base == merge_base
                && if prior == head {
                    records
                        .iter()
                        .rev()
                        .find_map(|r| r.tier.as_ref()?.review.as_ref())
                        .is_some_and(|last| {
                            last.head == head
                                && last.scope == Scope::RepairDiff
                                && last.base == base
                        })
                } else {
                    prior == base
                }
        }),
    }
}

pub(super) fn validate_record(
    records: &[ReviewStateRecord],
    row: &ReviewStateRecord,
) -> Result<(), ForgeError> {
    let Some(tier) = &row.tier else { return Ok(()) };
    let Some(review) = &tier.review else {
        return Ok(());
    };
    if !tier.review_loop
        || tier.exemption.is_some()
        || !matches!(row.payload, ReviewStatePayload::ReviewLoop { .. })
        || review.head != row.expected_head
        || !valid_scope(
            records,
            review.scope,
            &review.base,
            &review.head,
            &tier.merge_base,
        )
    {
        return Err(state_conflict("invalid review comparison", None));
    }
    if let Some(proof) = &review.reverse_check {
        let owner = records
            .iter()
            .rev()
            .find_map(|record| match &record.payload {
                ReviewStatePayload::ReviewHandoff { handoff } => Some(handoff),
                _ => None,
            });
        if tier.effective != RiskTier::High
            || proof.head != review.head
            || proof.test.trim().is_empty()
            || proof.observed_failure.trim().is_empty()
            || proof.paths.is_empty()
            || proof.paths.len() != proof.blobs.len()
            || proof
                .paths
                .iter()
                .any(|path| !proof.blobs.contains_key(path))
            || owner.is_none_or(|owner| {
                owner.reviewer_digest != proof.reviewer_digest
                    || Some(owner.assignment_generation) != row.assignment_generation
            })
        {
            return Err(state_conflict("invalid reverse check evidence", None));
        }
    }
    Ok(())
}
