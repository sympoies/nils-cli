//! Planned rotation authenticates both ends again after the final provider reads.
use super::{
    effective_handoff, pr_review, require_canonical_session_uuid, retirement_board, schema,
    session_digest, valid_sha,
};
use crate::backend::BackendRunner;
use crate::cli::PrReviewHandoffTransferArgs;
use crate::error::ForgeError;
use crate::ops::review_state::{
    ReviewStateChain, ReviewStatePayload, ReviewStateRecord, coordinator_transfer::Transfer,
};
use crate::provider::ProviderContext;

pub(crate) fn conflict() -> ForgeError {
    ForgeError::validation(
        schema(),
        "review_state_conflict",
        "the provider head or ledger tip changed; run forge-cli pr review-handoff inspect and verify both selectors before transferring",
        None,
    )
}

fn denied() -> ForgeError {
    ForgeError::validation(
        schema(),
        "review_writer_conflict",
        "only the authenticated current coordinator can transfer an active review to a distinct non-reviewer or manage the transferred handoff",
        Some("run forge-cli pr review-handoff inspect to verify active ownership".into()),
    )
}

fn authenticate_coordinator(expected: &str) -> Result<(), ForgeError> {
    let binding = nils_common::forge_identity::session::installed().map_err(|_| denied())?;
    if session_digest(&binding.session_id)? != expected {
        return Err(denied());
    }
    Ok(())
}

/// Require broker proof for ordinary coordinator actions after a planned
/// rotation, including after subsequent refreshes. Retirement has its own proof.
pub(super) fn authenticate_successor(
    chain: &ReviewStateChain,
    expected: &str,
) -> Result<(), ForgeError> {
    for record in chain.records.iter().rev() {
        match &record.payload {
            ReviewStatePayload::ReviewCoordinatorTransfer { transfer } => {
                if transfer.new_coordinator_digest != expected {
                    return Err(denied());
                }
                return authenticate_coordinator(expected);
            }
            ReviewStatePayload::ReviewHandoff { handoff }
                if handoff.coordinator_transfer.is_some() =>
            {
                break;
            }
            _ => {}
        }
    }
    Ok(())
}

fn unproven() -> ForgeError {
    ForgeError::validation(
        schema(),
        "review_coordinator_unproven",
        "a unique, live successor and a fresh available session board source are required",
        Some("verify the successor and the installed session client before transferring".into()),
    )
}

// Private to this invocation. Neither the machine nor the incarnation is serialized.
pub(crate) struct Proof {
    successor: (String, String),
}

fn active(chain: &ReviewStateChain, transfer: &Transfer) -> Result<(), ForgeError> {
    let owner = effective_handoff(chain).ok_or_else(denied)?;
    if owner.surrendered
        || owner.returned_reason.is_some()
        || owner.coordinator_digest != transfer.old_coordinator_digest
        || owner.coordinator_digest == transfer.new_coordinator_digest
        || owner.reviewer_digest == transfer.new_coordinator_digest
    {
        return Err(denied());
    }
    Ok(())
}

pub(crate) fn recheck(
    chain: &ReviewStateChain,
    transfer: &Transfer,
    proof: Option<&Proof>,
) -> Result<(), ForgeError> {
    let proof = proof.ok_or_else(denied)?;
    active(chain, transfer)?;
    let current = retirement_board::live_incarnation(&transfer.new_coordinator_digest)
        .ok_or_else(unproven)?;
    if current != proof.successor {
        return Err(unproven());
    }
    authenticate_coordinator(&transfer.old_coordinator_digest)
}

pub(super) fn execute<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    head: &str,
    chain: &mut ReviewStateChain,
    args: &PrReviewHandoffTransferArgs,
    dry_run: bool,
) -> Result<(), ForgeError> {
    if !valid_sha(head)
        || head != args.expected_head
        || chain.tip_digest.as_deref() != Some(args.expected_state.as_str())
    {
        return Err(conflict());
    }
    let owner = effective_handoff(chain).ok_or_else(denied)?;
    let selector = &args.to_coordinator_session;
    require_canonical_session_uuid(selector)?;
    if selector.contains('@') {
        return Err(unproven());
    }
    let transfer = Transfer {
        old_coordinator_digest: owner.coordinator_digest,
        new_coordinator_digest: session_digest(selector)?,
    };
    active(chain, &transfer)?;
    authenticate_coordinator(&transfer.old_coordinator_digest)?;
    let successor = retirement_board::live_incarnation(&transfer.new_coordinator_digest)
        .ok_or_else(unproven)?;
    let payload = ReviewStatePayload::ReviewCoordinatorTransfer { transfer };
    if dry_run {
        let record = ReviewStateRecord::new(
            repository,
            args.id,
            head,
            chain.records.len() as u64,
            chain.tip_digest.clone(),
            payload,
        )?
        .with_assignment_generation(Some(owner.assignment_generation))?;
        chain.records.push(record);
    } else {
        *chain = pr_review::pr_review_append::append_transfer(
            runner,
            ctx,
            pr_review::ReviewStateAppend {
                repository,
                number: args.id,
                expected_head: head,
                expected_tip: Some(&args.expected_state),
                payload,
                visible_outcome: None,
                policy_remote: None,
            },
            Proof { successor },
        )?
        .chain;
    }
    Ok(())
}
