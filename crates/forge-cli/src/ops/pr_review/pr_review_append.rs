//! Compare-and-swap append logic for the review-state ledger.

use super::{
    ReviewLoopAppendResult, build_issue_comment_call, read_review_state_snapshot, schema_err,
};
use crate::backend::BackendRunner;
use crate::error::ForgeError;
use crate::ops::pr_review_handoff::{latest_handoff_digest, transfer};
use crate::ops::review_state;
use crate::provider::ProviderContext;

mod handoff_persistence;

pub(crate) struct ReviewStateAppend<'a> {
    pub repository: &'a str,
    pub number: u64,
    pub expected_head: &'a str,
    pub expected_tip: Option<&'a str>,
    pub payload: review_state::ReviewStatePayload,
    pub visible_outcome: Option<&'a str>,
    pub policy_remote: Option<&'a str>,
}

pub(crate) fn append_review_state_payload<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    append: ReviewStateAppend<'_>,
) -> Result<ReviewLoopAppendResult, ForgeError> {
    append_with_tier(runner, ctx, append, None)
}

pub(crate) fn append_with_tier<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    append: ReviewStateAppend<'_>,
    evidence: Option<review_state::tier::TierEvidence>,
) -> Result<ReviewLoopAppendResult, ForgeError> {
    append_checked(runner, ctx, append, evidence, None)
}

pub(crate) fn append_transfer<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    append: ReviewStateAppend<'_>,
    proof: transfer::Proof,
) -> Result<ReviewLoopAppendResult, ForgeError> {
    append_checked(runner, ctx, append, None, Some(proof))
}

fn append_checked<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    append: ReviewStateAppend<'_>,
    evidence: Option<review_state::tier::TierEvidence>,
    proof: Option<transfer::Proof>,
) -> Result<ReviewLoopAppendResult, ForgeError> {
    let ReviewStateAppend {
        repository,
        number,
        expected_head,
        expected_tip,
        payload,
        visible_outcome,
        policy_remote,
    } = append;
    let snapshot = || {
        if proof.is_some() {
            super::state_reader::read_review_state_after(
                runner, ctx, repository, number, None, true,
            )
        } else {
            read_review_state_snapshot(runner, ctx, repository, number)
        }
    };
    let before = snapshot()?;
    if before.chain.tip_digest.as_deref() != expected_tip {
        if proof.is_some() {
            return Err(transfer::conflict());
        }
        return Err(ForgeError::validation(
            schema_err(),
            "review_state_conflict",
            "the review-state tip changed before append",
            Some(format!(
                "expected_tip={}; provider_tip={}",
                expected_tip.unwrap_or("<genesis>"),
                before.chain.tip_digest.as_deref().unwrap_or("<genesis>")
            )),
        ));
    }
    if let Some(receipt) = evidence.as_ref().and_then(|tier| tier.exemption.as_ref())
        && (before.viewer_login.is_empty()
            || review_state::sha256_digest(before.viewer_login.to_ascii_lowercase().as_bytes())
                != receipt.owner_digest)
    {
        return Err(super::super::review_risk::invalid(
            "the delivery actor changed before publishing the exemption",
        ));
    }
    if let review_state::ReviewStatePayload::ReviewCoordinatorTransfer { transfer } = &payload {
        let current = super::super::pr_view::compute(runner, ctx, number)?;
        if current.head_sha.as_deref() != Some(expected_head) {
            return Err(transfer::conflict());
        }
        transfer::recheck(&before.chain, transfer, proof.as_ref())?;
    } else if let review_state::ReviewStatePayload::ReviewHandoff { handoff } = &payload {
        // Assignment and recovery bind a new interval to the provider scope;
        // surrender deliberately retains the old scope for recovery.
        if !handoff.surrendered {
            let current = super::super::pr_view::compute(runner, ctx, number)?;
            if current.head_sha.as_deref() != Some(expected_head) {
                return Err(ForgeError::validation(
                    schema_err(),
                    "review_state_conflict",
                    "provider head changed before review handoff",
                    None,
                ));
            }
            if super::super::pr_review_handoff::provider_base(runner, ctx, number)?
                != handoff.base_sha
            {
                return Err(ForgeError::validation(
                    schema_err(),
                    "review_scope_changed",
                    "provider base changed before review handoff",
                    None,
                ));
            }
        }
        // Remote scope reads can outlive the supervisor's runtime incarnation.
        // Check ownership after them, immediately before constructing the append.
        super::super::pr_review_handoff::ensure_handoff_append(
            &before.chain,
            handoff,
            ctx,
            policy_remote.unwrap_or("origin"),
        )?;
    } else if let Some(grant) = review_state::grant::new_grant(&before.chain.records, &payload) {
        super::super::pr_review_handoff::ensure_grant_writer(
            &before.chain,
            Some(grant),
            expected_head,
            visible_outcome.is_some(),
        )?;
        let mut resolved = ctx.clone();
        resolved.repo = Some(repository.into());
        let _scope = crate::identity::api_read_scope(&ctx.host, repository)?;
        if grant.session()
            && review_state::grant::reassigned_tip(&before.chain.records).is_some()
            && super::super::pr_review_handoff::provider_pull_field(
                runner,
                &resolved,
                number,
                ".head.sha",
            )? != expected_head
        {
            return Err(super::super::review_risk::invalid(
                "stopped head moved before approval",
            ));
        }
        if super::super::pr_review_handoff::test_integrity::inventory::default_tip(
            runner, &resolved, repository,
        )? != grant.policy_commit
        {
            return Err(super::super::review_risk::invalid(
                "approval policy moved before append",
            ));
        }
    } else {
        super::super::pr_review_handoff::ensure_payload_writer(&before.chain, &payload)?;
    }
    let assignment_generation = match &payload {
        review_state::ReviewStatePayload::ReviewHandoff { handoff } => {
            Some(handoff.assignment_generation)
        }
        _ => {
            super::super::pr_review_handoff::latest(&before.chain).map(|h| h.assignment_generation)
        }
    };
    if let Some(tier) = &evidence {
        super::super::review_risk::ensure_current(
            runner,
            ctx,
            repository,
            number,
            expected_head,
            tier,
        )?;
    }
    let record = review_state::ReviewStateRecord::new(
        repository,
        number,
        expected_head,
        before.chain.records.len() as u64,
        before.chain.tip_digest.clone(),
        payload,
    )?
    .with_assignment_generation(assignment_generation)?
    .with_tier(evidence)?;
    super::super::review_state::tier::check_floor(&before.chain, &record)?;
    review_state::grant::validate_record(&before.chain.records, &record)?;
    let marker = record.marker()?;
    let body = review_state::render_state_comment_body(&record, visible_outcome)?;
    let append_result = runner.run(&build_issue_comment_call(ctx, number, &body));
    let acknowledged = append_result.is_ok();
    let verification_error = |error| {
        handoff_persistence::verification_error(
            &record,
            latest_handoff_digest(&before.chain),
            acknowledged,
            error,
        )
    };
    let after = snapshot().map_err(verification_error)?;
    if after
        .chain
        .records
        .iter()
        .any(|observed| observed.record_digest == record.record_digest)
    {
        // The record is durable. When an outcome shares the comment, confirm the
        // outcome itself is visible too: another session may have made the
        // record durable without publishing this outcome.
        let outcome_posted = match visible_outcome {
            None => false,
            Some(outcome) => {
                let posted = after.trusted_comments.iter().any(|comment| {
                    review_state::comment_carries_outcome(&comment.body, &marker, outcome)
                });
                if !posted {
                    return Err(ForgeError::validation(
                        schema_err(),
                        "review_outcome_not_posted",
                        "the review-loop record is durable but its delivery outcome is not visible after provider write",
                        Some(format!(
                            "record_digest={}; recovery=inspect the pull request and post the outcome separately, or rerun the identical observe against the new tip",
                            record.record_digest
                        )),
                    ));
                }
                true
            }
        };
        return Ok(ReviewLoopAppendResult {
            chain: after.chain,
            outcome_posted,
        });
    }
    let error = match append_result {
        Ok(_) => ForgeError::validation(
            schema_err(),
            "review_state_conflict",
            "the review-loop state was not visible after provider write",
            Some(format!("record_digest={}", record.record_digest)),
        ),
        Err(error) => error,
    };
    Err(verification_error(error))
}
