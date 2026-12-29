//! The immutable marker selects the reviews in scope. Only the current
//! default-branch policy can grant authority or turn enforcement off.
use super::*;
use crate::ops::{pr_review_handoff::test_integrity::inventory, review_risk};
use review_state::tier::RiskTier;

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
) -> Result<Option<(RiskTier, review_risk::approvers::Approvers)>, ForgeError> {
    if !chain.enrolled() {
        return Ok(None);
    }
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.to_string());
    let _scope = crate::identity::api_read_scope(&resolved.host, repo)?;
    let tip = inventory::default_tip(runner, &resolved, repo)?;
    let policy = inventory::policy(runner, &resolved, repo, &tip)?;
    if inventory::default_tip(runner, &resolved, repo)? != tip {
        return Err(review_risk::invalid(
            "repository policy moved during approval verification",
        ));
    }
    let tier = chain
        .last_tier()
        .ok_or_else(inventory::unavailable)?
        .effective;
    Ok(policy
        .and_then(|p| p.approvers)
        .map(|approvers| (tier, approvers)))
}

pub(super) fn authorize<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    chain: &review_state::ReviewStateChain,
    approval: &ApprovalComment,
) -> Result<(), ForgeError> {
    if let Some((tier, approvers)) = current(runner, ctx, repo, chain)?
        && !approvers.permits(tier, &approval.author)
    {
        let tier_name = stats::tier_label(tier);
        let required = role(tier);
        return Err(ForgeError::validation_with_details(
            schema_err(),
            "review_tier_approval_required",
            format!("the {tier_name} review tier requires a configured {required} approver"),
            serde_json::json!({"tier":tier_name,"required_approver":required}),
        ));
    }
    Ok(())
}
