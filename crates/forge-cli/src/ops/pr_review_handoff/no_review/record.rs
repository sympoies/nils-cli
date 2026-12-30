//! The only producer of an authenticated exemption receipt.
use super::super::test_integrity::inventory;
use super::*;
use crate::ops::pr_review::{ReviewStateAppend, pr_review_append::append_with_tier};
use crate::ops::{
    pr_view::PrViewPayload,
    review_state::{ReviewStatePayload, tier::TierEvidence},
};
use std::path::Path;

pub(crate) fn deliver<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    pr: &PrViewPayload,
    explicit: bool,
    holds: &[String],
) -> Result<(), ForgeError> {
    if ctx.provider != crate::provider::Provider::GitHub {
        return Ok(());
    }
    let head = pr.head_sha.as_deref().unwrap_or_default();
    let repo = github_repo_slug_from_url(&pr.url).ok_or_else(inventory::unavailable)?;
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.clone());
    if explicit && head.is_empty() {
        return Err(inventory::unavailable());
    }
    if explicit {
        crate::ops::pr_hold::ensure_clear(runner, &resolved, pr.number, &pr.base, holds)?;
        publish(runner, &resolved, pr, &repo, head)?;
    }
    // Delivery preflight only. The shared merge gate verifies history before
    // either mutation, once the actual merge subject is known.
    required_tip(runner, &resolved, &pr.url, pr.number, head, None)?;
    Ok(())
}

fn publish<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    pr: &PrViewPayload,
    repo: &str,
    head: &str,
) -> Result<(), ForgeError> {
    let view = pr_review::read_review_loop_state_view(runner, ctx, repo, pr.number)?;
    let existing = view.chain.records.first();
    if existing.is_some()
        && (view.chain.records.len() != 1
            || existing
                .and_then(|row| row.tier.as_ref())
                .and_then(|tier| tier.exemption.as_ref())
                .is_none())
    {
        return Err(refuse(
            "review_exception_conflict",
            "an assignment or existing review history requires ordinary review",
        ));
    }
    let owner = inventory::authenticated_owner(runner, ctx, pr.number, &view.viewer_login)?;
    let subject = review_risk::snapshot(runner, ctx, pr.number, head, || {
        super::super::provider_base(runner, ctx, pr.number)
    })?
    .ok_or_else(|| {
        refuse(
            "review_policy_required",
            "no trusted exemption policy is active",
        )
    })?;
    verify_repo(pr, repo)?;
    let reason = proof::proposal(&subject)?;
    proof::reproduce(
        reason,
        &pr.head,
        &subject.base,
        &subject.head,
        Path::new("."),
    )?;
    checks::proof(runner, ctx, pr, &subject, reason)?;
    let evidence = review_risk::excepted(subject, proof::canonical(reason), reason, owner)?;
    if let Some(row) = existing {
        if row.expected_head == head && row.tier.as_ref() == Some(&evidence) {
            return Ok(());
        }
        return Err(refuse(
            "review_exception_moved",
            "a previous exemption is bound to another comparison",
        ));
    }
    let state = review_state::observe_review_loop(None, head, &[])?.state;
    let outcome = format!(
        "Review omitted by the authenticated delivery owner for head `{head}` ({reason:?})."
    );
    let result = append_with_tier(
        runner,
        ctx,
        ReviewStateAppend {
            repository: repo,
            number: pr.number,
            expected_head: head,
            expected_tip: None,
            payload: ReviewStatePayload::ReviewLoop { state },
            visible_outcome: Some(&outcome),
            policy_remote: None,
        },
        Some(evidence),
    )?;
    if result.chain.records.len() != 1 {
        return Err(review_risk::invalid(
            "review history moved during exception publication",
        ));
    }
    Ok(())
}

fn verify_repo(view: &PrViewPayload, repo: &str) -> Result<(), ForgeError> {
    if view
        .head_repository
        .as_deref()
        .is_none_or(|owner| !owner.eq_ignore_ascii_case(repo))
    {
        return Err(refuse(
            "review_exception_fork",
            "delivery exceptions require a same-repository subject",
        ));
    }
    Ok(())
}

pub(super) fn verify<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    subject: &review_risk::RiskSnapshot,
    tier: &TierEvidence,
) -> Result<(), ForgeError> {
    let receipt = tier.exemption.as_ref().ok_or_else(|| {
        refuse(
            "review_exception_missing",
            "a clean observation alone cannot admit no-review",
        )
    })?;
    let pr = crate::ops::pr_view::compute(runner, ctx, number)?;
    verify_repo(&pr, ctx.repo.as_deref().ok_or_else(inventory::unavailable)?)?;
    if pr.head_sha.as_deref() != Some(&subject.head) || proof::proposal(subject)? != receipt.reason
    {
        return Err(refuse(
            "review_exception_moved",
            "the recorded exemption is stale",
        ));
    }
    let author = super::super::provider_pull_field(runner, ctx, number, ".user.login")?;
    if receipt.owner_digest != inventory::authenticated_owner(runner, ctx, number, &author)? {
        return Err(refuse(
            "review_exception_owner_changed",
            "ownership changed after the recorded exception",
        ));
    }
    proof::reproduce(
        receipt.reason,
        &pr.head,
        &subject.base,
        &subject.head,
        Path::new("."),
    )?;
    checks::proof(runner, ctx, &pr, subject, receipt.reason)
}
