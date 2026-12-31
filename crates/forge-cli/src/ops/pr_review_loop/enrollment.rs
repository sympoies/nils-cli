//! Merge-time verification uses the merge caller's provider, independent of
//! every session that produced observations or authorized dispositions.
use super::*;
use crate::ops::{
    pr_review_handoff::{self, test_integrity::inventory},
    review_risk::RiskSnapshot,
};
use agent_workflow_primitives::review_risk::{ChangedPath, TierPolicy};
use jiff::Timestamp;
use review_state::{
    ReviewStatePayload, ReviewStateRecord, grant,
    tier::{RiskTier, TierEvidence},
};
use serde_json::Value;
use std::collections::BTreeMap;

mod history;
use history::History;

pub(crate) fn unavailable() -> ForgeError {
    ForgeError::unavailable_with_details(
        schema_err(),
        "review_enrollment_unverifiable",
        "cannot verify review order and risk from complete provider branch activity, policy and comparison evidence",
        serde_json::json!({
            "retryable": true,
            "next_action": "retry_with_complete_provider_history"
        }),
    )
}

fn mismatch() -> ForgeError {
    ForgeError::validation(
        schema_err(),
        "review_enrollment_mismatch",
        "the review enrollment record does not match the published review policy",
        None,
    )
}

fn wrong_window() -> ForgeError {
    ForgeError::validation(
        schema_err(),
        "review_policy_window_mismatch",
        "the recorded policy or base was not published during the review or approval window",
        None,
    )
}

fn understated() -> ForgeError {
    ForgeError::validation(
        schema_err(),
        "review_tier_understated",
        "the recorded review or approval tier conflicts with the provider classification",
        None,
    )
}

fn created(
    view: &pr_review::ReviewLoopStateView,
    row: &ReviewStateRecord,
) -> Result<Timestamp, ForgeError> {
    view.created_at
        .get(&row.record_digest)
        .and_then(|s| s.parse().ok())
        .ok_or_else(unavailable)
}

/// Local to one merge and its final CAS. The live comparison and F3 approval
/// checks still run again. Reuse only history bound to the same immutable tips.
#[derive(Clone, Default)]
pub(crate) struct Cache(Option<Box<Verified>>);

#[derive(Clone, PartialEq)]
struct Verified {
    branch: String,
    target_ref: Option<String>,
    policy: String,
    base: String,
    ledger: String,
    // Creation times belong to provider comments, outside the marker digest.
    created: BTreeMap<String, String>,
}

impl Cache {
    pub(crate) fn verify<R: BackendRunner>(
        &mut self,
        runner: &R,
        ctx: &ProviderContext,
        repo: &str,
        view: &pr_review::ReviewLoopStateView,
        current: &RiskSnapshot,
    ) -> Result<(), ForgeError> {
        let Some(first) = review_state::tier::first_review(&view.chain.records) else {
            return Ok(());
        };
        let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
        // Different target branches can share a tip but have different histories.
        let target_ref = if view.chain.enrolled() {
            let (base, branch) = pr_review_handoff::provider_base_scope(runner, ctx, first.pr)
                .map_err(|_| unavailable())?;
            if base != current.base {
                return Err(unavailable());
            }
            Some(branch)
        } else {
            None
        };
        let key = Verified {
            target_ref,
            branch: current.default_branch.clone(),
            policy: current.policy_commit.clone(),
            base: current.base.clone(),
            ledger: view.chain.tip_digest.clone().ok_or_else(unavailable)?,
            created: view.created_at.clone(),
        };
        if self.0.as_deref() == Some(&key) {
            return Ok(());
        }
        if let Some(branch) = key.target_ref.as_deref() {
            verify_chain(runner, ctx, repo, view, current, first.pr, branch)?;
        } else {
            let reviewed = created(view, first)?;
            let events = History::read(
                runner,
                ctx,
                repo,
                &current.default_branch,
                &current.policy_commit,
                None,
            )?;
            let activated = events.activation(runner, ctx, repo)?;
            if reviewed == activated {
                return Err(unavailable());
            }
            if reviewed > activated {
                return Err(mismatch());
            }
        }
        let (branch, tip) =
            inventory::default_branch(runner, ctx, repo).map_err(|_| unavailable())?;
        if branch != current.default_branch || tip != current.policy_commit {
            return Err(unavailable());
        }
        self.0 = Some(Box::new(key));
        Ok(())
    }
}

struct Evidence<'a, R> {
    runner: &'a R,
    ctx: &'a ProviderContext,
    repo: &'a str,
    current: &'a RiskSnapshot,
    policies: BTreeMap<String, Option<inventory::RepositoryPolicy>>,
    comparisons: BTreeMap<(String, String), (String, Vec<ChangedPath>)>,
}

impl<R: BackendRunner> Evidence<'_, R> {
    fn load(&mut self, commit: &str) -> Result<Option<&inventory::RepositoryPolicy>, ForgeError> {
        let entry = match self.policies.entry(commit.to_owned()) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => e.insert(
                inventory::policy(self.runner, self.ctx, self.repo, commit)
                    .map_err(|_| unavailable())?,
            ),
        };
        Ok(entry.as_ref())
    }

    fn verify_omission<'a>(
        &mut self,
        tips: impl Iterator<Item = &'a str>,
    ) -> Result<(), ForgeError> {
        let mut found = false;
        for commit in tips {
            found = true;
            if commit != self.current.policy_commit && self.load(commit)?.is_none() {
                return Ok(());
            }
        }
        Err(if found { understated() } else { unavailable() })
    }

    fn classify(
        &mut self,
        commit: &str,
        base: &str,
        head: &str,
        tier: Option<&TierEvidence>,
    ) -> Result<Option<RiskTier>, ForgeError> {
        let (policy, digest): (&TierPolicy, &str) = if commit == self.current.policy_commit {
            (&self.current.policy, &self.current.policy_digest)
        } else {
            self.load(commit)?;
            let policy = &self.policies[commit];
            let Some(policy) = policy else {
                return Ok(None);
            };
            (&policy.tiers, &policy.digest)
        };
        let (merge_base, files) = if head == self.current.head && base == self.current.base {
            (&self.current.merge_base, &self.current.files)
        } else {
            let entry = self.comparisons.entry((base.to_owned(), head.to_owned()));
            let pair = match entry {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => e.insert(
                    inventory::historical(self.runner, self.ctx, self.repo, base, head)
                        .map_err(|_| unavailable())?,
                ),
            };
            (&pair.0, &pair.1)
        };
        if tier.is_some_and(|t| &t.merge_base != merge_base || t.policy_digest != digest) {
            return Err(wrong_window());
        }
        if let Some(reverse) = tier.and_then(|t| t.review.as_ref()?.reverse_check.as_ref())
            && !crate::ops::review_risk::depth::covers(policy, files, reverse)
        {
            return Err(crate::ops::review_risk::depth::stale());
        }
        let proof = tier
            .and_then(|t| t.exemption.as_ref())
            .and_then(|e| pr_review_handoff::no_review::canonical(e.reason));
        Ok(Some(
            policy
                .classify(files, proof)
                .map_err(|_| unavailable())?
                .tier,
        ))
    }
}

fn verify_chain<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    view: &pr_review::ReviewLoopStateView,
    current: &RiskSnapshot,
    number: u64,
    branch: &str,
) -> Result<(), ForgeError> {
    let mut start: Timestamp =
        pr_review_handoff::provider_pull_field(runner, ctx, number, ".created_at")
            .map_err(|_| unavailable())?
            .parse()
            .map_err(|_| unavailable())?;
    let published = History::read(
        runner,
        ctx,
        repo,
        &current.default_branch,
        &current.policy_commit,
        Some(start),
    )?;
    let target = if branch == current.default_branch {
        if current.base != current.policy_commit {
            return Err(unavailable());
        }
        None
    } else {
        Some(History::read(
            runner,
            ctx,
            repo,
            branch,
            &current.base,
            Some(start),
        )?)
    };
    let mut evidence = Evidence {
        runner,
        ctx,
        repo,
        current,
        policies: BTreeMap::new(),
        comparisons: BTreeMap::new(),
    };
    let mut rebase_floor = RiskTier::None;
    let mut observed = RiskTier::None;
    for (index, row) in view.chain.records.iter().enumerate() {
        let end = created(view, row)?;
        if start > end {
            return Err(unavailable());
        }
        let disposition = grant::new_grant(&view.chain.records[..index], &row.payload);
        let observation = disposition.is_none()
            && matches!(
                row.payload,
                ReviewStatePayload::ReviewLoop { .. }
                    | ReviewStatePayload::ReviewLoopSupersession { .. }
            )
            && !row
                .tier
                .as_ref()
                .is_some_and(|tier| tier.exemption.is_some());
        if let Some(tier) = &row.tier {
            if !published
                .tips(start, end)
                .any(|tip| tip == tier.policy_commit)
                || !target
                    .as_ref()
                    .map_or(tier.base == tier.policy_commit, |history| {
                        history.tips(start, end).any(|tip| tip == tier.base)
                    })
            {
                return Err(wrong_window());
            }
            let calculated = evidence.classify(
                &tier.policy_commit,
                &tier.base,
                &row.expected_head,
                Some(tier),
            )?;
            // The ledger parser already checks the previous floor and any raise.
            if calculated != Some(tier.calculated) || tier.effective < tier.calculated {
                return Err(understated());
            }
            if observation {
                let enabled = if tier.policy_commit == current.policy_commit {
                    current.review_loop
                } else {
                    evidence
                        .load(&tier.policy_commit)?
                        .ok_or_else(understated)?
                        .approvers
                        .is_some()
                };
                if tier.review_loop != enabled {
                    return Err(mismatch());
                }
                observed = tier.effective;
            }
        } else if observation {
            evidence.verify_omission(published.tips(start, end))?;
        } else if let ReviewStatePayload::ReviewLoopRebase { rebase, .. } = &row.payload {
            // A rebase can change the comparison without recording a tier.
            // No policy SHA is bound in that case. Cover every possible policy.
            let bases = target.as_ref().unwrap_or(&published);
            if !bases.tips(start, end).any(|tip| tip == rebase.new_base) {
                return Err(if target.is_some() {
                    wrong_window()
                } else {
                    unavailable()
                });
            }
            let mut found = false;
            for tip in published.possible_tips(start, end) {
                // On the default branch the proven base also pins the policy.
                if target.is_none() && tip != rebase.new_base {
                    continue;
                }
                found = true;
                if let Some(risk) =
                    evidence.classify(tip, &rebase.new_base, &row.expected_head, None)?
                {
                    rebase_floor = rebase_floor.max(risk);
                }
            }
            if !found {
                return Err(unavailable());
            }
        }
        if let Some(g) = disposition {
            if g.tier < rebase_floor {
                return Err(understated());
            }
            let url = match &row.payload {
                ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } => {
                    &acceptance.approval_reference
                }
                ReviewStatePayload::ReviewLoop { state } => {
                    &state
                        .extensions
                        .last()
                        .ok_or_else(unavailable)?
                        .approval_reference
                }
                _ => return Err(grant::invalid()),
            };
            let approval =
                read_approval_comment(runner, ctx, repo, number, grant::comment_id(url)?)
                    .map_err(|_| unavailable())?;
            let approved = approval.created_at.parse().map_err(|_| unavailable())?;
            if approved <= start || approved > end {
                return Err(unavailable());
            }
            if !published
                .tips(approved, end)
                .any(|tip| tip == g.policy_commit)
            {
                return Err(wrong_window());
            }
            // A grant stores no base. For a non-default target, every possible
            // base must support the grant, even if the target moved mid-write.
            let bases = match &target {
                None => vec![g.policy_commit.as_str()],
                Some(history) => history.possible_tips(approved, end).collect(),
            };
            if bases.is_empty() {
                return Err(unavailable());
            }
            for base in bases {
                if evidence
                    .classify(&g.policy_commit, base, &row.expected_head, None)?
                    .is_some_and(|tier| tier > g.tier)
                {
                    return Err(understated());
                }
            }
        }
        start = end;
    }
    if observed < rebase_floor {
        return Err(ForgeError::validation(
            schema_err(),
            "review_tier_observation_required",
            "record a new observation on the current head covering the rebased tier",
            Some(format!("use --raise-tier {rebase_floor:?} if needed").to_lowercase()),
        ));
    }
    Ok(())
}
