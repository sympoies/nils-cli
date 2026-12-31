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
    pub reviewer_digest: String,
    pub scope: Scope,
    pub base: String,
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_check: Option<ReverseCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_exemption: Option<Vec<DeletedTest>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeletedTest {
    pub path: String,
    pub tests: Vec<String>,
    pub reason: DeletionReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletionReason {
    CoveredBy(String),
    BehaviorRemoved,
}

impl DeletedTest {
    pub(crate) fn valid(&self) -> bool {
        !self.path.trim().is_empty()
            && !self.tests.is_empty()
            && self.tests.iter().all(|test| !test.trim().is_empty())
            && !matches!(&self.reason, DeletionReason::CoveredBy(name) if name.trim().is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReverseCheck {
    pub test: String,
    pub observed_failure: String,
    pub production_files: Vec<String>,
    pub test_file: String,
    pub blobs: BTreeMap<String, String>,
    /// Base modes and blobs for paths verified absent at the head.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deleted: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test_only: bool,
}

impl ReverseCheck {
    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        self.production_files
            .iter()
            .map(String::as_str)
            .chain([self.test_file.as_str()])
    }

    pub(crate) fn valid(&self) -> bool {
        !self.test.trim().is_empty()
            && !self.observed_failure.trim().is_empty()
            && !self.production_files.is_empty()
            && self
                .paths()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == self.production_files.len() + 1
            && self.blobs.len() + self.deleted.len() == self.production_files.len() + 1
            && self.blobs.contains_key(&self.test_file)
            && self
                .paths()
                .all(|path| self.blobs.contains_key(path) != self.deleted.contains_key(path))
    }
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
        // Only a review can anchor a narrower comparison. Rebase receipts
        // may carry a pass to admission but are not themselves reviews.
        Scope::RepairDiff => records
            .iter()
            .rev()
            .find_map(|r| {
                let tier = r.tier.as_ref()?;
                Some((tier.review.as_ref()?, tier.merge_base.as_str()))
            })
            .is_some_and(|(last, prior_base)| {
                prior_base == merge_base
                    && if last.head == head {
                        last.scope == Scope::RepairDiff && last.base == base
                    } else {
                        last.head == base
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
    let owner = records.iter().rev().find_map(|r| match &r.payload {
        ReviewStatePayload::ReviewHandoff { handoff } => Some(handoff),
        _ => None,
    });
    if !tier.review_loop
        || tier.effective < RiskTier::Medium
        || tier.exemption.is_some()
        || !matches!(row.payload, ReviewStatePayload::ReviewLoop { .. })
        || super::grant::new_grant(records, &row.payload).is_some()
        || owner.is_none_or(|h| {
            h.reviewer_digest != review.reviewer_digest
                || Some(h.assignment_generation) != row.assignment_generation
                || h.surrendered
                || h.returned_reason.is_some()
        })
        || review.head != row.expected_head
        || !valid_scope(
            records,
            review.scope,
            &review.base,
            &review.head,
            &tier.merge_base,
        )
        || review.reverse_exemption.as_ref().is_some_and(|entries| {
            tier.effective != RiskTier::High
                || review.reverse_check.is_some()
                || !entries.iter().all(DeletedTest::valid)
        })
        || review
            .reverse_check
            .as_ref()
            .is_some_and(|proof| tier.effective != RiskTier::High || !proof.valid())
    {
        return Err(state_conflict(
            "invalid assigned review comparison or reverse check",
            None,
        ));
    }
    Ok(())
}
