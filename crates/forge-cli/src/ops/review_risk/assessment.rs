//! A classification covers one verified comparison. The previous maximum
//! belongs to the entire PR, including earlier handoff generations.
use super::*;
use crate::ops::{
    pr_review_handoff,
    review_state::{
        sha256_digest,
        tier::{RiskTier, TierEvidence, TierRaise},
    },
};

fn evidence(
    snapshot: RiskSnapshot,
    prior: Option<&TierEvidence>,
    requested: Option<TierRaise>,
) -> Result<TierEvidence, ForgeError> {
    let result = snapshot.classify(None)?;
    let floor = prior.map_or(result.tier, |t| t.effective.max(result.tier));
    let effective = requested
        .as_ref()
        .map_or(floor, |request| request.requested);
    if requested.is_some() && effective <= floor {
        if prior.is_some_and(|old| {
            old.raised == requested
                && old.effective == floor
                && old.calculated == result.tier
                && old.policy_commit == snapshot.policy_commit
                && old.base == snapshot.base
                && old.merge_base == snapshot.merge_base
        }) {
            return evidence(snapshot, prior, None);
        }
        return Err(invalid(
            "requested tier must exceed the current effective tier",
        ));
    }
    let reason = match result.tier {
        RiskTier::High => "protected_path",
        RiskTier::Medium => "ordinary_change",
        RiskTier::Low => "docs_or_additive_tests",
        RiskTier::None => "reproduced_output",
    };
    Ok(TierEvidence {
        calculated: result.tier,
        effective,
        policy_commit: snapshot.policy_commit,
        policy_digest: snapshot.policy_digest,
        base: snapshot.base,
        merge_base: snapshot.merge_base,
        production_lines: result.production_lines,
        reason: reason.into(),
        raised: requested,
        exemption: None,
    })
}

pub fn assess<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    prior: Option<&TierEvidence>,
    requested: Option<TierRaise>,
) -> Result<Option<TierEvidence>, ForgeError> {
    let snapshot = snapshot(runner, ctx, number, head, || {
        pr_review_handoff::provider_base(runner, ctx, number)
    })?;
    match snapshot {
        Some(snapshot) => evidence(snapshot, prior, requested).map(Some),
        None if requested.is_some() => {
            Err(invalid("raising a tier requires a configured repository"))
        }
        None => Ok(None),
    }
}

pub(crate) fn excepted(
    snapshot: RiskSnapshot,
    proof: Option<CanonicalChange>,
    reason: crate::ops::review_state::tier::ExemptionReason,
    owner_digest: String,
) -> Result<TierEvidence, ForgeError> {
    let verdict = snapshot.classify(proof)?;
    if verdict.tier != RiskTier::None {
        return Err(invalid("review exception does not cover the comparison"));
    }
    Ok(TierEvidence {
        calculated: verdict.tier,
        effective: verdict.tier,
        policy_commit: snapshot.policy_commit,
        policy_digest: snapshot.policy_digest,
        base: snapshot.base,
        merge_base: snapshot.merge_base,
        production_lines: verdict.production_lines,
        reason: "verified_no_review".into(),
        raised: None,
        exemption: Some(crate::ops::review_state::tier::ReviewExemption {
            owner_digest,
            reason,
        }),
    })
}

/// Offline activation is forbidden. Replay may use this explicit measurement
/// rubric for older comparisons lacking any repository tier record.
const SAMPLE: &str = r#"
docs = ["docs/**", "*.md", "crates/*/*.md", "crates/*/docs/**"]
tests = ["tests/**", "crates/*/tests/**"]
medium = ["crates/*/src/**", "completions/**", "wrappers/**"]
generated = []
devlog_fold = ["docs/devlog/**"]
release_bump = ["Cargo.toml", "Cargo.lock", "crates/*/Cargo.toml", "THIRD_PARTY_LICENSES.md", "THIRD_PARTY_NOTICES.md"]
"#;

#[derive(Debug, serde::Serialize)]
pub(crate) struct Replay {
    pub tier: RiskTier,
    rubric_digest: String,
    base: String,
    merge_base: String,
    production_lines: u64,
}

pub(crate) fn replay<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
) -> Result<Replay, ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(inventory::unavailable)?;
    let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
    let base = pr_review_handoff::provider_base(runner, ctx, number)?;
    let (merge_base, files) = inventory::comparison(runner, ctx, number, head, &base)?;
    let result = TierPolicy::parse(SAMPLE)
        .map_err(invalid)?
        .classify(&files, None)
        .map_err(invalid)?;
    Ok(Replay {
        tier: result.tier,
        rubric_digest: sha256_digest(SAMPLE.as_bytes()),
        base,
        merge_base,
        production_lines: result.production_lines,
    })
}
