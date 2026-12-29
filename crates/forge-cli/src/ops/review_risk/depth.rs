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
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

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
    head: String,
    test: String,
    observed_failure: String,
    paths: Vec<String>,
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
        "expected a high-tier reverse check with the reviewed head, test, observed failure and changed production and test paths",
    )
}

fn blobs<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    snapshot: &RiskSnapshot,
    paths: &[String],
    chain: &ReviewStateChain,
) -> Result<BTreeMap<String, String>, ForgeError> {
    let require_high = snapshot.classify(None)?.tier == RiskTier::High
        || chain.records.iter().any(|r| {
            r.tier
                .as_ref()
                .is_some_and(|t| t.calculated == RiskTier::High)
        });
    if paths.iter().collect::<BTreeSet<_>>().len() != paths.len()
        || !snapshot.policy.covers_reverse_check(paths, require_high)
        || paths.iter().any(|path| {
            !snapshot
                .files
                .iter()
                .any(|f| &f.path == path && f.new_mode.is_some())
        })
    {
        return Err(invalid_proof());
    }
    inventory::reverse_blobs(runner, ctx, &snapshot.head, paths)
}

pub(crate) fn observe<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    chain: &ReviewStateChain,
    snapshot: &RiskSnapshot,
    tier: RiskTier,
    raw: Option<&serde_json::Value>,
) -> Result<ReviewEvidence, ForgeError> {
    let request: Request = match raw {
        None => Request {
            scope: Scope::Full,
            head: snapshot.head.clone(),
            base: snapshot.merge_base.clone(),
            reverse_check: None,
        },
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| scope_error())?,
    };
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
    let reverse_check = if let Some(claim) = request.reverse_check {
        let refused = || {
            fail(
                "review_reverse_writer_required",
                "only the authenticated assigned reviewer may record a reverse check",
            )
        };
        let owner = pr_review_handoff::latest(chain).ok_or_else(refused)?;
        let binding = nils_common::forge_identity::session::current().map_err(|_| refused())?;
        if owner.reviewer_digest != pr_review_handoff::session_digest(&binding.session_id)? {
            return Err(refused());
        }
        pr_review_handoff::ensure_observation(chain, &request.head)?;
        if tier != RiskTier::High
            || claim.head != snapshot.head
            || claim.test.trim().is_empty()
            || claim.observed_failure.trim().is_empty()
        {
            return Err(invalid_proof());
        }
        Some(ReverseCheck {
            blobs: blobs(runner, ctx, snapshot, &claim.paths, chain)?,
            paths: claim.paths,
            test: claim.test,
            head: claim.head,
            observed_failure: claim.observed_failure,
            reviewer_digest: owner.reviewer_digest.clone(),
        })
    } else {
        None
    };
    Ok(ReviewEvidence {
        scope: request.scope,
        base: request.base,
        head: request.head,
        reverse_check,
    })
}

pub(crate) fn admit_reverse_check<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    chain: &ReviewStateChain,
    snapshot: &RiskSnapshot,
    tier: RiskTier,
) -> Result<(), ForgeError> {
    if tier != RiskTier::High {
        return Ok(());
    }
    let proof = chain
        .records
        .iter()
        .rev()
        .find_map(|r| r.tier.as_ref()?.review.as_ref()?.reverse_check.as_ref())
        .ok_or_else(|| {
            fail(
                "review_reverse_check_required",
                "high review needs a recorded reverse check from the assigned reviewer",
            )
        })?;
    if blobs(runner, ctx, snapshot, &proof.paths, chain).is_ok_and(|current| current == proof.blobs)
    {
        Ok(())
    } else {
        Err(fail(
            "review_reverse_check_stale",
            "a reverse check file changed, disappeared or could not be verified. Repeat the check on the current head",
        ))
    }
}
