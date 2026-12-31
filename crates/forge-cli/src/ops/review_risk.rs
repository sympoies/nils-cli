//! Read-only GitHub review policy and risk snapshot. No admission side effects.
use super::pr_review_handoff::test_integrity::inventory;
pub(crate) mod approvers;
mod assessment;
pub(crate) mod depth;
use crate::{
    backend::BackendRunner,
    error::ForgeError,
    provider::{Provider, ProviderContext},
};
use agent_workflow_primitives::review_risk::{
    CanonicalChange, ChangedPath, Classification, TierPolicy,
};
pub use assessment::assess;
pub(crate) use assessment::{Replay, ensure_current, excepted, replay};

#[derive(Debug)]
pub struct RiskSnapshot {
    pub(crate) default_branch: String,
    pub policy_commit: String,
    pub policy_digest: String,
    pub(crate) review_loop: bool,
    pub head: String,
    pub base: String,
    pub merge_base: String,
    pub files: Vec<ChangedPath>,
    pub(super) policy: TierPolicy,
}

impl RiskSnapshot {
    /// The caller verifies any canonical exception on these exact revisions.
    pub fn classify(
        &self,
        verified: Option<CanonicalChange>,
    ) -> Result<Classification, ForgeError> {
        self.policy.classify(&self.files, verified).map_err(invalid)
    }
}

pub(crate) fn invalid(message: &'static str) -> ForgeError {
    ForgeError::validation(
        nils_common::cli_contract::schema_version_for(crate::cli::BINARY, "error", 1),
        "review_risk_incomplete",
        message,
        None,
    )
}

/// Only a confirmed missing policy at the provider default tip returns None.
/// Callers bind the comparison to the same PR head and base as their ledger.
pub fn inspect<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    base: &str,
) -> Result<Option<RiskSnapshot>, ForgeError> {
    snapshot(runner, ctx, number, head, || Ok(base.to_owned()))
}

pub(super) fn snapshot<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    resolve_base: impl FnOnce() -> Result<String, ForgeError>,
) -> Result<Option<RiskSnapshot>, ForgeError> {
    if ctx.provider != Provider::GitHub {
        return Err(invalid("review risk requires GitHub comparison evidence"));
    }
    let repo = ctx.repo.as_deref().ok_or_else(inventory::unavailable)?;
    let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
    let (branch, tip) = inventory::default_branch(runner, ctx, repo)?;
    let snapshot = if let Some(policy) = inventory::policy(runner, ctx, repo, &tip)? {
        let base = resolve_base()?;
        let (merge_base, files) = inventory::comparison(runner, ctx, number, head, &base)?;
        let snapshot = RiskSnapshot {
            default_branch: branch,
            policy_commit: tip.clone(),
            policy_digest: policy.digest,
            review_loop: policy.approvers.is_some(),
            head: head.into(),
            base,
            merge_base,
            files,
            policy: policy.tiers,
        };
        snapshot.classify(None)?;
        Some(snapshot)
    } else {
        None
    };
    if inventory::default_tip(runner, ctx, repo)? != tip {
        return Err(invalid(
            "repository policy moved during risk classification",
        ));
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests;
