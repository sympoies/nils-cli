//! Bind reviewer claims to the authenticated writer and provider comparison.
use super::{BackendRunner, ForgeError, ProviderContext, RiskSnapshot, inventory};
use crate::ops::{
    pr_review_handoff,
    review_state::{
        ReviewStateChain,
        depth::{self, ReverseCheck, ReviewEvidence, Scope},
        tier::RiskTier,
    },
};
use agent_workflow_primitives::review_risk::{ChangedPath, TierPolicy};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    scope: Scope,
    head: String,
    base: String,
    reverse_check: Option<Claim>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    test: String,
    observed_failure: String,
    production_files: Vec<String>,
    test_file: String,
}

fn fail(code: &'static str, reason: &'static str) -> ForgeError {
    ForgeError::validation("cli.forge-cli.error.v1", code, reason, None)
}

fn scope_error() -> ForgeError {
    fail(
        "review_scope_invalid",
        "review the full merge-base comparison first or specify the previous reviewed head and current repair head",
    )
}

fn invalid_proof() -> ForgeError {
    fail(
        "review_reverse_check_invalid",
        "expected a high-tier reverse check naming the undone production files, test file, test and observed failure",
    )
}

pub(crate) fn covers(policy: &TierPolicy, files: &[ChangedPath], proof: &ReverseCheck) -> bool {
    policy.covers_reverse_check(&proof.production_files, &proof.test_file)
        && proof.production_files.iter().all(|path| {
            files
                .iter()
                .any(|file| file.path == *path && file.new_mode.is_some())
        })
}

pub(crate) fn observe<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    chain: &ReviewStateChain,
    snapshot: &RiskSnapshot,
    tier: RiskTier,
    raw: &serde_json::Value,
) -> Result<ReviewEvidence, ForgeError> {
    let request: Request = serde_json::from_value(raw.clone()).map_err(|_| scope_error())?;
    if request.head != snapshot.head
        || !depth::valid_scope(
            &chain.records,
            request.scope,
            &request.base,
            &request.head,
            &snapshot.merge_base,
        )
    {
        return Err(scope_error());
    }
    let refused = || {
        fail(
            "review_writer_required",
            "only the authenticated assigned reviewer can attest review depth",
        )
    };
    let owner = pr_review_handoff::latest(chain).ok_or_else(refused)?;
    let binding = nils_common::forge_identity::session::installed().map_err(|_| refused())?;
    if owner.reviewer_digest != pr_review_handoff::session_digest(&binding.session_id)? {
        return Err(refused());
    }
    pr_review_handoff::ensure_observation(chain, &request.head)?;
    let reverse_check = if let Some(claim) = request.reverse_check {
        let mut proof = ReverseCheck {
            production_files: claim.production_files,
            test_file: claim.test_file,
            test: claim.test,
            observed_failure: claim.observed_failure,
            blobs: Default::default(),
        };
        if tier != RiskTier::High || !covers(&snapshot.policy, &snapshot.files, &proof) {
            return Err(invalid_proof());
        }
        let blobs = inventory::reverse_blobs(runner, ctx, &snapshot.head, proof.paths())
            .map_err(|_| invalid_proof())?;
        proof.blobs = blobs;
        if !proof.valid() {
            return Err(invalid_proof());
        }
        Some(proof)
    } else {
        None
    };
    Ok(ReviewEvidence {
        reviewer_digest: owner.reviewer_digest.clone(),
        scope: request.scope,
        base: request.base,
        head: request.head,
        reverse_check,
    })
}

pub(crate) fn stale() -> ForgeError {
    fail(
        "review_reverse_check_stale",
        "a reverse check file changed, disappeared or could not be verified. Repeat the check on the current head",
    )
}

pub(crate) fn admit<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    chain: &ReviewStateChain,
    snapshot: &RiskSnapshot,
    tier: RiskTier,
) -> Result<(), ForgeError> {
    if !snapshot.review_loop || !chain.enrolled() || tier < RiskTier::Medium {
        return Ok(());
    }
    if tier == RiskTier::High {
        let (index, proof) = chain
            .records
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, r)| Some((i, r.tier.as_ref()?.review.as_ref()?.reverse_check.as_ref()?)))
            .ok_or_else(|| {
                fail(
                    "review_reverse_check_required",
                    "high review needs a recorded reverse check from the assigned reviewer",
                )
            })?;
        // A writer can substitute its provider. Re-read the original revision
        // as well as subsequent heads, including the live admission comparison.
        let mut seen = std::collections::BTreeSet::new();
        for head in chain.records[index..]
            .iter()
            .map(|row| row.expected_head.as_str())
            .chain([snapshot.head.as_str()])
        {
            if seen.insert(head)
                && !inventory::reverse_blobs(runner, ctx, head, proof.paths())
                    .is_ok_and(|actual| actual == proof.blobs)
            {
                return Err(stale());
            }
        }
    }
    let latest = chain
        .records
        .iter()
        .rev()
        .find(|r| r.tier.as_ref().is_some_and(|t| t.review.is_some()));
    if latest.is_none_or(|row| {
        row.assignment_generation
            != pr_review_handoff::latest(chain).map(|h| h.assignment_generation)
    }) || depth::comparison(&chain.records) != Some((&snapshot.head, &snapshot.merge_base))
    {
        return Err(fail(
            "review_scope_required",
            "the assigned reviewer must record the full comparison or its repair diff for this head",
        ));
    }
    Ok(())
}
