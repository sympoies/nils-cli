//! Compare-and-swap append logic for the review-state ledger.

use super::{
    ReviewLoopAppendResult, build_issue_comment_call, read_review_state_snapshot, schema_err,
};
use crate::backend::BackendRunner;
use crate::error::ForgeError;
use crate::ops::{pr_review_handoff::lifecycle, review_state};
use crate::provider::ProviderContext;

mod handoff_persistence;

pub(crate) struct ReviewStateAppend<'a> {
    pub repository: &'a str,
    pub number: u64,
    pub expected_head: &'a str,
    pub expected_tip: Option<&'a str>,
    pub payload: review_state::ReviewStatePayload,
    pub visible_outcome: Option<&'a str>,
    pub handoff_guard: Option<&'a lifecycle::Guard<'a>>,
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
    let ReviewStateAppend {
        repository,
        number,
        expected_head,
        expected_tip,
        payload,
        visible_outcome,
        handoff_guard,
    } = append;
    let before = read_review_state_snapshot(runner, ctx, repository, number)?;
    if before.chain.tip_digest.as_deref() != expected_tip {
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
    if let Some(grant) = review_state::grant::new_grant(&before.chain.records, &payload) {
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
    } else if !matches!(
        payload,
        review_state::ReviewStatePayload::ReviewHandoff { .. }
    ) {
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
    let mut call = build_issue_comment_call(ctx, number, &body);
    if let review_state::ReviewStatePayload::ReviewHandoff { handoff } = &record.payload {
        handoff_guard.ok_or_else(lifecycle::conflict)?.authorize(
            runner,
            ctx,
            &before.chain,
            &before.viewer_login,
            &record,
            handoff,
        )?;
        // A retry or queued job would reuse stale handoff authorization.
        call = call.single_attempt();
    }
    let append_result = runner.run(&call);
    let after = read_review_state_snapshot(runner, ctx, repository, number).map_err(|error| {
        handoff_persistence::verification_error(&record, append_result.is_ok(), error)
    })?;
    if let Some(retained) = after
        .chain
        .records
        .iter()
        .find(|observed| observed.record_digest == record.record_digest)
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
        let handoff_created_at = if let Some(guard) = handoff_guard {
            guard.confirm(&before.chain, retained)?;
            after.record_times().remove(&record.record_digest)
        } else {
            None
        };
        return Ok(ReviewLoopAppendResult {
            handoff_created_at,
            chain: after.chain,
            outcome_posted,
        });
    }
    let acknowledged = append_result.is_ok();
    let error = match append_result {
        Ok(_) => ForgeError::validation(
            schema_err(),
            "review_state_conflict",
            "the review-loop state was not visible after provider write",
            Some(format!("record_digest={}", record.record_digest)),
        ),
        // The snapshot succeeded without the event. Preserve typed POST
        // refusals here, never by classifying a failed snapshot as a refusal.
        Err(error @ ForgeError::BackendError { .. }) => error,
        Err(error) => return Err(error),
    };
    Err(handoff_persistence::verification_error(
        &record,
        acknowledged,
        error,
    ))
}
