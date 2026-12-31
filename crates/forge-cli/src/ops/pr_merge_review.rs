//! Explicit merge review opt-out permits an absent observation, while existing
//! durable review state continues through the complete merge gate.

use crate::backend::BackendRunner;
use crate::error::ForgeError;
use crate::ops::pr_review_handoff::test_integrity::Comparison as TestChangeComparison;
use crate::ops::{pr_comments::github_repo_slug_from_url, pr_review, pr_review_loop, review_state};
use crate::provider::ProviderContext;

pub(super) enum MergeReviewGate {
    Observed(
        pr_review_loop::ReviewLoopMergeGate,
        pr_review_loop::enrollment::Cache,
    ),
    Unobserved {
        state_tip_digest: Option<String>,
    },
}

impl MergeReviewGate {
    pub(super) fn into_observation(self) -> Option<pr_review_loop::ReviewLoopMergeGate> {
        match self {
            Self::Observed(gate, _) => Some(gate),
            Self::Unobserved { .. } => None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn ensure_merge_ready<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    pr_url: &str,
    number: u64,
    expected_head: &str,
    require_ledger: bool,
    explicit_convergence: Option<bool>,
    admitted: &mut Option<TestChangeComparison>,
) -> Result<Option<MergeReviewGate>, ForgeError> {
    let mut history = pr_review_loop::enrollment::Cache::default();
    let required_tip = super::pr_review_handoff::no_review::required_tip(
        runner,
        ctx,
        pr_url,
        number,
        expected_head,
        Some(&mut history),
    )?;
    if required_tip.is_none() && explicit_convergence == Some(false) {
        let repository = github_repo_slug_from_url(pr_url).ok_or_else(|| {
            ForgeError::software(
                "cli.forge-cli.pr.merge.v1",
                "unable to derive GitHub owner/repo from pull-request URL",
                Some(format!("url={pr_url}")),
            )
        })?;
        // Validate the complete trusted chain even when no observation exists.
        // Compatibility assignments permit explicit opt-out without a ledger.
        // A strict final-approval assignment gates until its coordinator releases
        // an unavailable publisher; reviewer-only recovery keeps gating.
        let view = pr_review::read_review_loop_state_view(runner, ctx, &repository, number)?;
        if review_state::latest_review_loop_state(&view.chain).is_none()
            && !super::pr_review_handoff::latest(&view.chain).is_some_and(|h| {
                h.approval_policy == crate::cli::ApprovalPolicy::FinalApproval
                    && h.returned_reason.as_deref() != Some("publisher-unavailable")
            })
        {
            return Ok(Some(MergeReviewGate::Unobserved {
                state_tip_digest: view.chain.tip_digest,
            }));
        }
    }
    // Preserve publication, head binding, hard stops, and blocking findings
    // whenever an observation exists; default and explicit-true are unchanged.
    // Explicit opt-out has already observed a ledger here, so a second read
    // cannot downgrade it to optional absence if the observation disappears.
    let require_ledger =
        require_ledger || required_tip.is_some() || explicit_convergence == Some(false);
    let gate = pr_review_loop::ensure_merge_ready(
        runner,
        ctx,
        pr_url,
        number,
        expected_head,
        require_ledger,
        admitted,
    )?;
    check_tip(
        required_tip.as_deref(),
        gate.as_ref().map(|gate| gate.state_tip_digest.as_str()),
    )?;
    Ok(gate.map(|gate| MergeReviewGate::Observed(gate, history)))
}

/// Retain the initial trusted-chain tip even when opt-out permits no observation.
/// `admitted` is the comparison the gate admitted, reused once its subject is
/// confirmed unchanged.
pub(super) fn recheck_merge_ready<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    pr_url: &str,
    number: u64,
    expected_head: &str,
    previous: &MergeReviewGate,
    admitted: &mut Option<TestChangeComparison>,
) -> Result<MergeReviewGate, ForgeError> {
    let mut history = match previous {
        MergeReviewGate::Observed(_, proof) => proof.clone(),
        MergeReviewGate::Unobserved { .. } => Default::default(),
    };
    let required_tip = super::pr_review_handoff::no_review::required_tip(
        runner,
        ctx,
        pr_url,
        number,
        expected_head,
        Some(&mut history),
    )?;
    let previous_tip = match previous {
        MergeReviewGate::Observed(gate, _) => Some(gate.state_tip_digest.as_str()),
        MergeReviewGate::Unobserved { .. } => None,
    };
    check_tip(required_tip.as_deref(), previous_tip)?;
    match previous {
        MergeReviewGate::Observed(gate, _) => pr_review_loop::recheck_merge_ready(
            runner,
            ctx,
            pr_url,
            number,
            expected_head,
            gate,
            admitted,
        )
        .map(|gate| MergeReviewGate::Observed(gate, history)),
        MergeReviewGate::Unobserved { state_tip_digest } => {
            let repository = github_repo_slug_from_url(pr_url).ok_or_else(|| {
                ForgeError::software(
                    "cli.forge-cli.pr.merge.v1",
                    "unable to derive GitHub owner/repo from pull-request URL",
                    Some(format!("url={pr_url}")),
                )
            })?;
            let view = pr_review::read_review_loop_state_view(runner, ctx, &repository, number)?;
            if view.chain.tip_digest != *state_tip_digest
                || review_state::latest_review_loop_state(&view.chain).is_some()
            {
                return Err(ForgeError::validation(
                    "cli.forge-cli.pr.merge.v1",
                    "review_state_conflict",
                    "the review chain changed after merge gates and before provider merge; \
                     re-run the merge to re-read the chain",
                    Some(format!(
                        "expected_tip={state_tip_digest:?}; provider_tip={:?}",
                        view.chain.tip_digest
                    )),
                ));
            }
            Ok(MergeReviewGate::Unobserved {
                state_tip_digest: view.chain.tip_digest,
            })
        }
    }
}

fn check_tip(assessed: Option<&str>, observed: Option<&str>) -> Result<(), ForgeError> {
    if assessed.is_some() && assessed != observed {
        return Err(ForgeError::validation(
            "cli.forge-cli.pr.merge.v1",
            "review_state_conflict",
            "the trusted tier and admitted review state have different tips",
            None,
        ));
    }
    Ok(())
}
