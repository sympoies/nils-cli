//! Shared review admission for delivery, direct merge and queue admission.
use crate::backend::BackendRunner;
use crate::error::ForgeError;
use crate::ops::{pr_comments::github_repo_slug_from_url, pr_review, review_risk, review_state};
use crate::provider::ProviderContext;
use review_state::tier::RiskTier;

use crate::ops::pr_review_loop::enrollment;
pub(crate) use proof::canonical;
mod checks;
mod proof;
mod record;
pub(crate) use record::deliver;

fn refuse(code: &'static str, reason: &'static str) -> ForgeError {
    ForgeError::validation("cli.forge-cli.pr.deliver.v1", code, reason, None)
}

/// The explicit convergence switch only controls native review polling.
/// Carry the checked ledger tip into the existing compare-and-swap guard.
pub(crate) fn required_tip<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    url: &str,
    number: u64,
    head: &str,
    history: Option<&mut enrollment::Cache>,
) -> Result<Option<String>, ForgeError> {
    let repo = github_repo_slug_from_url(url)
        .ok_or_else(|| review_risk::invalid("cannot bind the provider repository"))?;
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.clone());
    let subject = review_risk::snapshot(runner, &resolved, number, head, || {
        super::provider_base(runner, &resolved, number)
    })?;
    let Some(subject) = subject else {
        return Ok(None);
    };
    let ledger = if subject.review_loop
        && let Some(history) = history
    {
        // The strict snapshot counts every comment, including non-ledger rows.
        let ledger = pr_review::read_handoff_state_view(runner, &resolved, &repo, number).map_err(
            |err| {
                if err.kind() == "review_ledger_unavailable" {
                    enrollment::unavailable()
                } else {
                    err
                }
            },
        )?;
        history.verify(runner, &resolved, &repo, &ledger, &subject)?;
        ledger
    } else {
        pr_review::read_review_loop_state_view(runner, &resolved, &repo, number)?
    };
    let (row, tier) = ledger
        .chain
        .records
        .iter()
        .rev()
        .find_map(|row| row.tier.as_ref().map(|tier| (row, tier)))
        .ok_or_else(|| {
            refuse(
                "review_tier_missing",
                "the configured repository requires an observation of this head",
            )
        })?;
    let classified = subject.classify(
        tier.exemption
            .as_ref()
            .and_then(|proof| proof::canonical(proof.reason)),
    )?;
    let exact = row.expected_head == head
        && tier.base == subject.base
        && tier.merge_base == subject.merge_base
        && tier.policy_commit == subject.policy_commit;
    let bound = if tier.exemption.is_some() {
        exact
    } else {
        reviewed_comparison_matches(
            &ledger.chain,
            &row.expected_head,
            &tier.merge_base,
            head,
            &subject.merge_base,
        )
    };
    if !bound
        || tier.policy_digest != subject.policy_digest
        || tier.calculated != classified.tier
        || tier.production_lines != classified.production_lines
    {
        return Err(refuse(
            "review_tier_stale",
            "the recorded tier covers a different head, base or policy",
        ));
    }
    review_risk::depth::admit(runner, &resolved, &ledger.chain, &subject, tier.effective)?;
    if tier.exemption.is_some() {
        if ledger.chain.records.len() != 1 {
            return Err(refuse(
                "review_exception_conflict",
                "an assignment or additional review history prevents no-review admission",
            ));
        }
        record::verify(runner, &resolved, number, &subject, tier)?;
    }
    if tier.effective == RiskTier::Low {
        let state = review_state::latest_review_loop_state(&ledger.chain).ok_or_else(|| {
            refuse(
                "quick_review_missing",
                "an exact-head quick review is required",
            )
        })?;
        let approved = state
            .extensions
            .iter()
            .filter(|extension| extension.budget_field == "max_repair_rounds")
            .try_fold(1u32, |cap, entry| cap.checked_add(entry.increment));
        if Some(state.budget.max_repair_rounds) != approved {
            return Err(refuse(
                "quick_review_budget_invalid",
                "low review permits one repair and approved extensions",
            ));
        }
    }
    ledger
        .chain
        .tip_digest
        .ok_or_else(|| review_risk::invalid("review evidence lacks a durable provider tip"))
        .map(Some)
}

fn reviewed_comparison_matches(
    chain: &review_state::ReviewStateChain,
    reviewed_head: &str,
    reviewed_merge_base: &str,
    head: &str,
    merge_base: &str,
) -> bool {
    if reviewed_head == head {
        return reviewed_merge_base == merge_base;
    }
    // The ordinary merge gate independently re-verifies the carried review.
    super::recorded_carry_over(chain, head).is_some_and(|carry| {
        carry.reviewed_head == reviewed_head && carry.base_commit == merge_base
    })
}

pub(crate) fn require_configured<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
) -> Result<(), ForgeError> {
    use super::test_integrity::inventory;
    if ctx.provider != crate::provider::Provider::GitHub {
        return Err(refuse(
            "review_policy_required",
            "--no-review requires a GitHub policy and verified head",
        ));
    }
    let repo = ctx.repo.as_deref().ok_or_else(inventory::unavailable)?;
    if !is_active(runner, ctx, repo)? {
        return Err(refuse(
            "review_policy_required",
            "--no-review requires an explicit trusted repository allowlist",
        ));
    }
    Ok(())
}

pub(crate) fn is_active<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
) -> Result<bool, ForgeError> {
    use super::test_integrity::inventory;
    let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
    let tip = inventory::default_tip(runner, ctx, repo)?;
    let active = inventory::policy(runner, ctx, repo, &tip)?.is_some();
    if inventory::default_tip(runner, ctx, repo)? != tip {
        return Err(inventory::unavailable());
    }
    Ok(active)
}

/// A former no-review genesis must not be mistaken for a reviewed clean
/// observation after activation is rolled back.
pub(crate) fn check_retained<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    chain: &review_state::ReviewStateChain,
) -> Result<(), ForgeError> {
    if chain.last_tier().is_some_and(|row| row.exemption.is_some())
        && !is_active(runner, ctx, repo)?
    {
        return Err(refuse(
            "review_policy_required",
            "the trusted default no longer permits the recorded exemption",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::review_sync_carry_over::SyncCarryOver;
    use review_state::{ReviewStatePayload, ReviewStateRecord, parse_chain};

    #[test]
    fn a_changed_head_can_only_reuse_the_recorded_review_at_its_sync_base() {
        let old = "1".repeat(40);
        let head = "2".repeat(40);
        let old_base = "3".repeat(40);
        let merge_base = "4".repeat(40);
        let mut chain = parse_chain(std::iter::empty(), "sample/widgets", 7).unwrap();
        assert!(!reviewed_comparison_matches(
            &chain,
            &old,
            &old_base,
            &head,
            &merge_base
        ));
        chain.records.push(
            ReviewStateRecord::new(
                "sample/widgets",
                7,
                &head,
                0,
                None,
                ReviewStatePayload::ReviewSyncCarryOver {
                    carry_over: SyncCarryOver {
                        review_url: "https://github.com/sample/widgets/pull/7#pullrequestreview-8"
                            .into(),
                        reviewed_head: old.clone(),
                        head: head.clone(),
                        base_commit: merge_base.clone(),
                        merge_tree: "5".repeat(40),
                    },
                },
            )
            .unwrap(),
        );
        assert!(reviewed_comparison_matches(
            &chain,
            &old,
            &old_base,
            &head,
            &merge_base
        ));
        assert!(!reviewed_comparison_matches(
            &chain, &old, &old_base, &head, &old_base
        ));
        assert!(!reviewed_comparison_matches(
            &chain,
            &"6".repeat(40),
            &old_base,
            &head,
            &merge_base
        ));
    }
}
