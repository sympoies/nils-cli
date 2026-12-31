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
    snapshot: &RiskSnapshot,
    prior: Option<&TierEvidence>,
    mut requested: Option<TierRaise>,
) -> Result<TierEvidence, ForgeError> {
    let result = snapshot.classify(None)?;
    let floor = prior.map_or(result.tier, |t| t.effective.max(result.tier));
    let effective = requested
        .as_ref()
        .map_or(floor, |request| request.requested);
    if requested.is_some() && effective <= floor {
        if !prior.is_some_and(|old| {
            old.raised == requested
                && old.effective == floor
                && old.calculated == result.tier
                && old.policy_commit == snapshot.policy_commit
                && old.base == snapshot.base
                && old.merge_base == snapshot.merge_base
        }) {
            return Err(invalid(
                "requested tier must exceed the current effective tier",
            ));
        }
        requested = None;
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
        policy_commit: snapshot.policy_commit.clone(),
        policy_digest: snapshot.policy_digest.clone(),
        base: snapshot.base.clone(),
        merge_base: snapshot.merge_base.clone(),
        production_lines: result.production_lines,
        reason: reason.into(),
        raised: requested,
        exemption: None,
        review: None,
        review_loop: snapshot.review_loop,
    })
}

pub fn assess<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    prior: Option<&TierEvidence>,
    requested: Option<TierRaise>,
) -> Result<Option<(TierEvidence, RiskSnapshot)>, ForgeError> {
    let snapshot = snapshot(runner, ctx, number, head, || {
        pr_review_handoff::provider_base(runner, ctx, number)
    })?;
    match snapshot {
        Some(snapshot) => Ok(Some((evidence(&snapshot, prior, requested)?, snapshot))),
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
        review: None,
        review_loop: false,
        exemption: Some(crate::ops::review_state::tier::ReviewExemption {
            owner_digest,
            reason,
        }),
    })
}

/// Bind the observation to a fresh read after the provider tip comparison.
pub(crate) fn ensure_current<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    number: u64,
    head: &str,
    tier: &TierEvidence,
) -> Result<(), ForgeError> {
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.to_string());
    let _scope = crate::identity::api_read_scope(&resolved.host, repo)?;
    if inventory::default_tip(runner, &resolved, repo)? != tier.policy_commit
        || pr_review_handoff::provider_base(runner, &resolved, number)? != tier.base
        || pr_review_handoff::provider_pull_field(runner, &resolved, number, ".head.sha")? != head
    {
        return Err(invalid("review head, base or policy moved before append"));
    }
    Ok(())
}

/// Offline activation is forbidden. Replay may use this explicit measurement
/// rubric for older comparisons lacking any repository tier record.
const SAMPLE: &str = r#"
docs = ["docs/**", "*.md", "crates/*/*.md", "crates/*/docs/**"]
tests = ["tests/**", "crates/*/tests/**", "crates/*/src/tests/**", "crates/*/src/**/tests/**", "crates/*/src/**/tests.rs", "crates/*/src/**/*_test.rs", "crates/*/src/**/*_tests.rs", "crates/*/src/*_tests.rs"]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::review_state::tier::RaiseRole;
    use agent_workflow_primitives::review_risk::ChangedPath;

    fn docs() -> RiskSnapshot {
        RiskSnapshot {
            default_branch: "main".into(),
            policy_commit: "a".repeat(40),
            policy_digest: sha256_digest(SAMPLE.as_bytes()),
            head: "b".repeat(40),
            base: "c".repeat(40),
            merge_base: "d".repeat(40),
            files: vec![ChangedPath {
                path: "docs/contract.md".into(),
                previous_path: None,
                additions: 1,
                deletions: 0,
                old_mode: None,
                new_mode: Some("100644".into()),
            }],
            review_loop: false,
            policy: TierPolicy::parse(SAMPLE).unwrap(),
        }
    }

    #[test]
    fn raises_survive_reclassification_and_only_an_identical_retry_can_repeat_a_raise() {
        let raise = TierRaise {
            requested: RiskTier::Medium,
            role: RaiseRole::Author,
            actor_digest: sha256_digest(b"author"),
        };
        let raised = evidence(&docs(), None, Some(raise.clone())).unwrap();
        assert_eq!(raised.calculated, RiskTier::Low);
        assert_eq!(raised.effective, RiskTier::Medium);
        let retry = evidence(&docs(), Some(&raised), Some(raise.clone())).unwrap();
        assert!(retry.raised.is_none());
        assert_eq!(retry.effective, RiskTier::Medium);
        let mut rebase = docs();
        rebase.base = "e".repeat(40);
        assert!(evidence(&rebase, Some(&raised), Some(raise.clone())).is_err());
        let mut repair = docs();
        repair.head = "f".repeat(40);
        let retained = evidence(&repair, Some(&raised), None).unwrap();
        assert_eq!(retained.effective, RiskTier::Medium);
        let lower = TierRaise {
            requested: RiskTier::Low,
            ..raise
        };
        assert!(evidence(&docs(), Some(&retained), Some(lower)).is_err());
    }
}
