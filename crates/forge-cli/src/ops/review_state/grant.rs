//! The grant is part of its single-use extension or acceptance receipt.
//! Its approval URL and proposal digest are covered by the same record digest.
use super::acceptance::record_state;
use super::*;
use std::borrow::Cow;
use tier::RiskTier;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub tier: RiskTier,
    pub policy_commit: String,
    /// Absent only when this enrolled PR used ordinary rules during rollback.
    pub selector: Option<String>,
    pub approver_digest: String,
}

impl Grant {
    pub(crate) fn session(&self) -> bool {
        self.selector
            .as_deref()
            .is_some_and(|s| s.starts_with("role:") || s.starts_with("sha256:"))
    }

    pub(crate) fn check_reviewer(&self, prefix: &[ReviewStateRecord]) -> Result<(), ForgeError> {
        if self
            .selector
            .as_deref()
            .is_some_and(|s| reviewer_conflict(prefix, s, &self.approver_digest))
        {
            return Err(state_conflict(REVIEWER_REFUSAL, None));
        }
        Ok(())
    }
}

pub(crate) fn new_grant<'a>(
    prefix: &[ReviewStateRecord],
    payload: &'a ReviewStatePayload,
) -> Option<&'a Grant> {
    match payload {
        ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } => acceptance.grant.as_ref(),
        ReviewStatePayload::ReviewLoop { state } => {
            let previous = prefix.iter().rev().find_map(record_state)?;
            state
                .extensions
                .get(previous.extensions.len())?
                .grant
                .as_ref()
        }
        _ => None,
    }
}

/// Only the row adding a grant is a disposition. Later observations
/// retain earlier extension receipts without becoming grants themselves.
pub(crate) fn last_reviewer_record(prefix: &[ReviewStateRecord]) -> Option<&ReviewStateRecord> {
    prefix.iter().enumerate().rev().find_map(|(i, row)| {
        record_state(row)?;
        new_grant(&prefix[..i], &row.payload)
            .is_none()
            .then_some(row)
    })
}

/// Unobserved assignments do not replace the reviewer responsible for the stop.
fn inherited_review(prefix: &[ReviewStateRecord]) -> Option<&ReviewStateRecord> {
    let tip = prefix.last()?;
    prefix
        .iter()
        .rev()
        .find_map(record_state)?
        .hard_stop
        .as_ref()?;
    let review = last_reviewer_record(prefix)?;
    (tip.assignment_generation != review.assignment_generation
        && tier::first_review(prefix)?.tier.as_ref()?.review_loop)
        .then_some(review)
}

/// The latest handoff changes the approval subject even on the same head.
pub(crate) fn reassigned_tip(prefix: &[ReviewStateRecord]) -> Option<&str> {
    inherited_review(prefix)?;
    Some(&prefix.last()?.record_digest)
}

pub(crate) fn extension_state<'a>(
    prefix: &[ReviewStateRecord],
    mut state: Cow<'a, ReviewLoopState>,
) -> Result<Cow<'a, ReviewLoopState>, ForgeError> {
    if state
        .hard_stop
        .as_ref()
        .is_some_and(|s| !s.extension_applied)
        && let Some(tip) = reassigned_tip(prefix)
        && let Some(stop) = &mut state.to_mut().hard_stop
    {
        stop.proposal_digest =
            extension_proposal_digest(tip, &stop.code, &stop.budget_field, stop.increment)?;
    }
    Ok(state)
}

pub(crate) const REVIEWER_REFUSAL: &str = "An assigned reviewer cannot approve on this PR. Ask another approver or the maintainer to approve.";

/// Compare only assignments preceding this grant. Surrender, recovery and
/// reassignment never erase a reviewer's earlier participation.
pub(crate) fn reviewer_conflict(
    prefix: &[ReviewStateRecord],
    selector: &str,
    digest: &str,
) -> bool {
    let login = selector.strip_prefix("login:");
    prefix.iter().any(|row| {
        let ReviewStatePayload::ReviewHandoff { handoff } = &row.payload else {
            return false;
        };
        match login {
            Some(login) => handoff.review_author.eq_ignore_ascii_case(login),
            None => handoff.reviewer_digest == digest,
        }
    })
}

pub(crate) fn invalid() -> ForgeError {
    state_conflict(
        "missing, inconsistent or reused review approval grant",
        None,
    )
}

pub(crate) fn comment_id(url: &str) -> Result<u64, ForgeError> {
    url.rsplit_once("#issuecomment-")
        .and_then(|(_, id)| id.parse().ok())
        .filter(|id| *id > 0)
        .ok_or_else(invalid)
}

/// A fresh comparison can raise the authority for a grant before the
/// reviewer records the next observation. Retain that floor across rollback.
pub(crate) fn approval_floor(records: &[ReviewStateRecord]) -> Option<RiskTier> {
    records
        .iter()
        .filter_map(|row| {
            let grant = match &row.payload {
                ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } => {
                    acceptance.grant.as_ref()
                }
                ReviewStatePayload::ReviewLoop { state } => {
                    state.extensions.last().and_then(|e| e.grant.as_ref())
                }
                _ => None,
            };
            row.tier
                .as_ref()
                .map(|t| t.effective)
                .max(grant.map(|g| g.tier))
        })
        .max()
}

fn check(prefix: &[ReviewStateRecord], grant: Option<&Grant>, url: &str) -> Result<(), ForgeError> {
    let grant = grant.ok_or_else(invalid)?;
    let id = comment_id(url)?;
    let tier = approval_floor(prefix).ok_or_else(invalid)?;
    let hex = |s: &str, n| {
        s.len() == n
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    if grant.tier < tier
        || !hex(&grant.policy_commit, 40)
        || !grant
            .approver_digest
            .strip_prefix("sha256:")
            .is_some_and(|s| hex(s, 64))
        || grant.selector.as_deref().is_some_and(|s| {
            if let Some(login) = s.strip_prefix("login:") {
                login.is_empty()
                    || sha256_digest(login.to_ascii_lowercase().as_bytes()) != grant.approver_digest
            } else if let Some(role) = s.strip_prefix("role:") {
                role.trim().is_empty()
            } else {
                s != grant.approver_digest
            }
        })
    {
        return Err(invalid());
    }
    grant.check_reviewer(prefix)?;
    for row in prefix {
        if let ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } = &row.payload
            && acceptance.request.approval_comment == Some(id)
        {
            return Err(invalid());
        }
    }
    if let Some(previous) = prefix.iter().rev().find_map(record_state)
        && previous
            .extensions
            .iter()
            .any(|e| comment_id(&e.approval_reference).ok() == Some(id))
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_record(
    prefix: &[ReviewStateRecord],
    record: &ReviewStateRecord,
) -> Result<(), ForgeError> {
    let Some(state) = record_state(record) else {
        return Ok(());
    };
    let prior = tier::first_review(prefix);
    let first = prior.unwrap_or(record);
    if !first.tier.as_ref().is_some_and(|t| t.review_loop) {
        return Ok(());
    }
    let Some(previous) = prior.and_then(|_| prefix.iter().rev().find_map(record_state)) else {
        let tier = first.tier.as_ref().ok_or_else(invalid)?;
        let expected = ReviewLoopBudget {
            max_repair_rounds: tier::repair_limit(tier),
            ..Default::default()
        };
        return if state.extensions.is_empty() && state.budget == expected {
            Ok(())
        } else {
            Err(invalid())
        };
    };
    let Some(extra) = state
        .extensions
        .strip_prefix(previous.extensions.as_slice())
    else {
        return Err(invalid());
    };
    if let ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } = &record.payload {
        check(
            prefix,
            acceptance.grant.as_ref(),
            &acceptance.approval_reference,
        )?;
    }
    match extra {
        [] => {
            let mut budget = previous.budget.clone();
            if let Some(tier) = &record.tier
                && matches!(record.payload, ReviewStatePayload::ReviewLoop { .. })
            {
                budget.max_repair_rounds = tier::enrolled_limit(previous, tier);
            }
            if state.budget != budget {
                return Err(invalid());
            }
        }
        [entry] if matches!(record.payload, ReviewStatePayload::ReviewLoop { .. }) => {
            check(prefix, entry.grant.as_ref(), &entry.approval_reference)?;
            let mut expected = if let Some(stop) = &previous.hard_stop {
                apply_review_loop_extension(
                    extension_state(prefix, Cow::Borrowed(previous))?.as_ref(),
                    entry.proposal_digest.clone(),
                    entry.approval_reference.clone(),
                    &stop.code,
                    &entry.budget_field,
                    entry.increment,
                )?
            } else {
                let proposal = super::super::pr_review_loop::ceiling_proposal(
                    previous,
                    record.previous_digest.as_deref().ok_or_else(invalid)?,
                )?
                .ok_or_else(invalid)?;
                if entry.increment != proposal.increment
                    || entry.budget_field != proposal.budget_field
                    || entry.proposal_digest != proposal.proposal_digest
                {
                    return Err(invalid());
                }
                let mut expected = previous.clone();
                expected.budget.max_no_progress_rounds = expected
                    .budget
                    .max_no_progress_rounds
                    .checked_add(1)
                    .ok_or_else(invalid)?;
                expected.extensions.push(entry.clone());
                expected
            };
            expected.extensions.last_mut().ok_or_else(invalid)?.grant = entry.grant.clone();
            if &expected != state {
                return Err(invalid());
            }
        }
        _ => return Err(invalid()),
    }
    Ok(())
}
