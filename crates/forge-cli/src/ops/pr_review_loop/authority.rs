//! The immutable marker selects the reviews in scope. Only the current
//! default-branch policy can grant authority or turn enforcement off.
use super::*;
use crate::ops::{
    pr_review_handoff::{self, test_integrity::inventory},
    review_risk,
};
use review_state::{
    grant::{self, Grant},
    tier::RiskTier,
};

pub(super) fn role(tier: RiskTier) -> &'static str {
    if tier == RiskTier::High {
        "maintainer"
    } else {
        "lead"
    }
}

pub(super) fn current<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    chain: &review_state::ReviewStateChain,
    head: &str,
) -> Result<Option<(RiskTier, review_risk::approvers::Approvers)>, ForgeError> {
    Ok(policy(runner, ctx, repo, chain, head)?.and_then(|p| p.approvers.map(|a| (p.tier, a))))
}

struct Policy {
    tier: RiskTier,
    commit: String,
    approvers: Option<review_risk::approvers::Approvers>,
}

fn policy<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    chain: &review_state::ReviewStateChain,
    head: &str,
) -> Result<Option<Policy>, ForgeError> {
    if !chain.enrolled() {
        return Ok(None);
    }
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.to_string());
    let _scope = crate::identity::api_read_scope(&resolved.host, repo)?;
    let tip = inventory::default_tip(runner, &resolved, repo)?;
    let policy = inventory::policy(runner, &resolved, repo, &tip)?;
    let mut tier =
        review_state::grant::approval_floor(&chain.records).ok_or_else(inventory::unavailable)?;
    if let Some(policy) = &policy {
        let number = chain.records[0].pr;
        let base = pr_review_handoff::provider_base(runner, &resolved, number)?;
        let (_, files) = inventory::comparison(runner, &resolved, number, head, &base)?;
        let current = policy
            .tiers
            .classify(&files, None)
            .map_err(review_risk::invalid)?;
        tier = tier.max(current.tier);
    }
    if inventory::default_tip(runner, &resolved, repo)? != tip {
        return Err(review_risk::invalid(
            "repository policy moved during approval verification",
        ));
    }
    Ok(Some(Policy {
        tier,
        commit: tip,
        approvers: policy.and_then(|p| p.approvers),
    }))
}

/// PR authorship comes from the provider. Assignment history comes from the ledger.
pub(super) fn independent_of_author<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    number: u64,
    login: &str,
) -> Result<bool, ForgeError> {
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.into());
    let _scope = crate::identity::api_read_scope(&resolved.host, repo)?;
    let author = pr_review_handoff::provider_pull_field(runner, &resolved, number, ".user.login")?;
    Ok(!author.trim().is_empty() && author != "null" && !author.eq_ignore_ascii_case(login))
}

pub(super) fn authorize<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    chain: &review_state::ReviewStateChain,
    head: &str,
    approval: &ApprovalComment,
) -> Result<Option<Grant>, ForgeError> {
    let Some(Policy {
        tier,
        commit,
        approvers,
    }) = policy(runner, ctx, repo, chain, head)?
    else {
        return Ok(None);
    };
    let (selector, approver_digest) = if let Some(approvers) = approvers {
        let login =
            approvers.selectors(tier).any(|s| {
                s.strip_prefix("login:")
                    .is_some_and(|l| l.eq_ignore_ascii_case(&approval.author))
            }) && independent_of_author(runner, ctx, repo, chain.records[0].pr, &approval.author)?;
        let mut conflict = None;
        let Some((selector, digest)) = approvers.actor(
            tier,
            login.then_some(approval.author.as_str()),
            |selector, digest| {
                if grant::reviewer_conflict(&chain.records, selector, digest) {
                    conflict = Some(if selector.starts_with("login:") {
                        "review_tier_approval_required"
                    } else {
                        "review_writer_conflict"
                    });
                    return false;
                }
                true
            },
        ) else {
            let tier_name = stats::tier_label(tier);
            let required = role(tier);
            return Err(ForgeError::validation_with_details(
                schema_err(),
                conflict.unwrap_or("review_tier_approval_required"),
                if conflict.is_some() {
                    grant::REVIEWER_REFUSAL.to_string()
                } else {
                    format!("the {tier_name} review tier requires a configured {required} approver")
                },
                serde_json::json!({"tier":tier_name,"required_approver":required}),
            ));
        };
        (Some(selector), digest)
    } else {
        // An already enrolled PR may be extended during rollback. Retain the
        // commit proving that ordinary association rules applied at this time.
        (
            None,
            review_state::sha256_digest(approval.author.to_ascii_lowercase().as_bytes()),
        )
    };
    Ok(Some(Grant {
        tier,
        policy_commit: commit,
        selector,
        approver_digest,
    }))
}
