//! Bind reviewer claims to the authenticated writer and provider comparison.
use super::{BackendRunner, ForgeError, ProviderContext, RiskSnapshot, inventory};
use crate::ops::{
    pr_review_handoff,
    review_state::{
        ReviewStateChain,
        depth::{self, DeletedTest, ReverseCheck, ReviewEvidence, Scope},
        tier::RiskTier,
    },
};
use agent_workflow_primitives::review_risk::{ChangedPath, ReverseRole, TierPolicy};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    scope: Scope,
    head: String,
    base: String,
    reverse_check: Option<Claim>,
    deleted_tests: Option<Vec<DeletedTest>>,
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
        "a high-tier reverse check must name the production files, a regular test file matching the policy, the test and its observed failure",
    )
}

#[derive(Default)]
struct Changes<'a> {
    production: BTreeMap<&'a str, &'a str>,
    deleted: BTreeSet<&'a str>,
    tests: BTreeSet<&'a str>,
    deleted_tests: BTreeSet<&'a str>,
}

impl<'a> Changes<'a> {
    fn new(policy: &TierPolicy, files: &'a [ChangedPath]) -> Self {
        let mut changes = Self::default();
        for file in files {
            let base = file.old_mode.as_deref();
            let head = file.new_mode.as_deref();
            if let Some(old) = &file.previous_path {
                changes.add(policy, old, base, None);
                changes.add(policy, &file.path, None, head);
            } else {
                changes.add(policy, &file.path, base, head);
            }
        }
        changes
    }

    fn add(
        &mut self,
        policy: &TierPolicy,
        path: &'a str,
        base: Option<&'a str>,
        head: Option<&'a str>,
    ) {
        // Both sides determine the role. Evidence uses the surviving mode, or
        // the merge-base mode for a deletion.
        let mut modes = base.into_iter().chain(head);
        match policy.reverse_role(path) {
            ReverseRole::Document if modes.all(|mode| mode == "100644") => {}
            ReverseRole::Test if modes.all(|mode| matches!(mode, "100644" | "100755")) => {
                if head.is_some() {
                    self.tests.insert(path);
                } else {
                    self.deleted_tests.insert(path);
                }
            }
            _ => {
                self.production
                    .insert(path, head.or(base).unwrap_or_default());
                if head.is_none() {
                    self.deleted.insert(path);
                }
            }
        }
    }

    fn exempt(&self) -> bool {
        self.production.is_empty() && self.tests.is_empty()
    }

    fn explains(&self, entries: &[DeletedTest]) -> bool {
        self.exempt()
            && entries.len() == self.deleted_tests.len()
            && entries.iter().all(DeletedTest::valid)
            && entries
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<BTreeSet<_>>()
                == self.deleted_tests
    }

    fn covers(&self, policy: &TierPolicy, proof: &ReverseCheck) -> bool {
        if self.production.contains_key(proof.test_file.as_str())
            || policy.reverse_role(&proof.test_file) != ReverseRole::Test
        {
            return false;
        }
        if self.production.is_empty() {
            return proof.test_only
                && self.tests.contains(proof.test_file.as_str())
                && proof.production_files.len() == 1
                && policy.reverse_role(&proof.production_files[0]) == ReverseRole::Production
                && proof.deleted.is_empty();
        }
        !proof.test_only
            && proof.production_files.iter().all(|path| {
                self.production.contains_key(path.as_str())
                    && self.deleted.contains(path.as_str()) == proof.deleted.contains_key(path)
            })
    }

    fn unsupported(&self) -> bool {
        !self.production.is_empty()
            && self
                .production
                .values()
                .all(|mode| matches!(*mode, "120000" | "160000"))
    }
}

pub(crate) fn covers(policy: &TierPolicy, files: &[ChangedPath], review: &ReviewEvidence) -> bool {
    let changes = Changes::new(policy, files);
    review
        .reverse_check
        .as_ref()
        .is_none_or(|proof| changes.covers(policy, proof))
        && review
            .reverse_exemption
            .as_ref()
            .is_none_or(|entries| changes.explains(entries))
}

const NONREGULAR: &str = "the only production changes are symlinks or gitlinks, which cannot supply regular-file reverse evidence";
const TEST_REQUIRED: &str = "a reverse check requires a readable regular test file at the reviewed head matching the policy";
const REQUIRED: &str = "high review needs an assigned reverse check with a readable regular test file at the reviewed head";

fn base_blobs<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    base: &str,
    changes: &Changes<'_>,
    paths: &[String],
) -> Result<BTreeMap<String, String>, ForgeError> {
    let mut removed = paths
        .iter()
        .map(String::as_str)
        .filter(|path| changes.deleted.contains(path))
        .peekable();
    if removed.peek().is_none() {
        return Ok(BTreeMap::new());
    }
    inventory::reverse_blobs(runner, ctx, base, removed, std::iter::empty())
}

fn head_blobs<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    head: &str,
    proof: &ReverseCheck,
) -> Result<BTreeMap<String, String>, ForgeError> {
    inventory::reverse_blobs(
        runner,
        ctx,
        head,
        proof
            .paths()
            .filter(|path| !proof.deleted.contains_key(*path)),
        proof.deleted.keys().map(String::as_str),
    )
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
    let changes = Changes::new(&snapshot.policy, &snapshot.files);
    let reverse_exemption = if tier == RiskTier::High && changes.exempt() {
        let entries = request.deleted_tests.unwrap_or_default();
        if request.reverse_check.is_some() || !changes.explains(&entries) {
            return Err(fail(
                "review_reverse_check_invalid",
                "omit the reverse check and explain exactly each deleted test file in deleted_tests, including test names and coverage or behavior removal",
            ));
        }
        Some(entries)
    } else {
        if request.deleted_tests.is_some() {
            return Err(invalid_proof());
        }
        None
    };
    let reverse_check = if let Some(claim) = request.reverse_check {
        if tier != RiskTier::High {
            return Err(invalid_proof());
        }
        if changes.unsupported() {
            return Err(fail("review_reverse_check_invalid", NONREGULAR));
        }
        let deleted = base_blobs(
            runner,
            ctx,
            &snapshot.merge_base,
            &changes,
            &claim.production_files,
        )
        .map_err(|_| invalid_proof())?;
        let mut proof = ReverseCheck {
            production_files: claim.production_files,
            test_file: claim.test_file,
            test: claim.test,
            observed_failure: claim.observed_failure,
            blobs: Default::default(),
            deleted,
            test_only: changes.production.is_empty(),
        };
        if snapshot.policy.reverse_role(&proof.test_file) != ReverseRole::Test {
            return Err(fail("review_reverse_check_invalid", TEST_REQUIRED));
        }
        if !changes.covers(&snapshot.policy, &proof) {
            return Err(invalid_proof());
        }
        proof.blobs = head_blobs(runner, ctx, &snapshot.head, &proof)
            .map_err(|_| fail("review_reverse_check_invalid",
                "could not verify the production files and a readable regular test file at the reviewed head"))?;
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
        reverse_exemption,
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
    let latest = chain
        .records
        .iter()
        .rev()
        .find(|r| r.tier.as_ref().is_some_and(|t| t.review.is_some()));
    if tier == RiskTier::High {
        let changes = Changes::new(&snapshot.policy, &snapshot.files);
        let exemption = latest.and_then(|row| {
            row.tier
                .as_ref()?
                .review
                .as_ref()?
                .reverse_exemption
                .as_deref()
        });
        if let Some(entries) = exemption {
            if !changes.explains(entries) {
                return Err(stale());
            }
        } else {
            verify_reverse(runner, ctx, chain, snapshot, &changes)?;
        }
    }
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

fn verify_reverse<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    chain: &ReviewStateChain,
    snapshot: &RiskSnapshot,
    changes: &Changes<'_>,
) -> Result<(), ForgeError> {
    let (index, base, proof) = chain
        .records
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, row)| {
            let tier = row.tier.as_ref()?;
            let proof = tier.review.as_ref()?.reverse_check.as_ref()?;
            Some((i, &tier.merge_base, proof))
        })
        .ok_or_else(|| {
            let reason = if changes.unsupported() {
                NONREGULAR
            } else {
                REQUIRED
            };
            fail("review_reverse_check_required", reason)
        })?;
    if !changes.covers(&snapshot.policy, proof) {
        return Err(stale());
    }
    if !proof.deleted.is_empty()
        && !inventory::reverse_blobs(
            runner,
            ctx,
            base,
            proof.deleted.keys().map(String::as_str),
            std::iter::empty(),
        )
        .is_ok_and(|actual| actual == proof.deleted)
    {
        return Err(stale());
    }
    // A writer can substitute its provider. Re-read the original revision
    // and every later head through the merge provider, including at final admission.
    let mut seen = BTreeSet::new();
    for head in chain.records[index..]
        .iter()
        .map(|row| row.expected_head.as_str())
        .chain([snapshot.head.as_str()])
    {
        if seen.insert(head)
            && !head_blobs(runner, ctx, head, proof).is_ok_and(|actual| actual == proof.blobs)
        {
            return Err(stale());
        }
    }
    Ok(())
}
