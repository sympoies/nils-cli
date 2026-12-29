//! The grant is part of its single-use extension or acceptance receipt.
//! Its approval URL and proposal digest are covered by the same record digest.
use super::acceptance::record_state;
use super::*;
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
}

pub(crate) fn new_grant<'a>(
    chain: &ReviewStateChain,
    payload: &'a ReviewStatePayload,
) -> Option<&'a Grant> {
    match payload {
        ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } => acceptance.grant.as_ref(),
        ReviewStatePayload::ReviewLoop { state } => {
            let previous = latest_review_loop_state(chain)?;
            state
                .extensions
                .get(previous.extensions.len())?
                .grant
                .as_ref()
        }
        _ => None,
    }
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

fn check(prefix: &[ReviewStateRecord], grant: Option<&Grant>, url: &str) -> Result<(), ForgeError> {
    let grant = grant.ok_or_else(invalid)?;
    let id = comment_id(url)?;
    let tier = prefix
        .iter()
        .rev()
        .find_map(|r| r.tier.as_ref())
        .ok_or_else(invalid)?;
    let hex = |s: &str, n| {
        s.len() == n
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    if grant.tier != tier.effective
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
    if grant.session()
        && prefix.iter().rev().find_map(|row| match &row.payload {
            ReviewStatePayload::ReviewHandoff { handoff } => Some(&handoff.reviewer_digest),
            _ => None,
        }) == Some(&grant.approver_digest)
    {
        return Err(invalid());
    }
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
    let first = prefix
        .iter()
        .find(|r| record_state(r).is_some())
        .unwrap_or(record);
    if !first.tier.as_ref().is_some_and(|t| t.review_loop) {
        return Ok(());
    }
    let Some(previous) = prefix.iter().rev().find_map(record_state) else {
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
                    previous,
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
