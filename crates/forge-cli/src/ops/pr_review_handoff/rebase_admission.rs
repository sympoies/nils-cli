//! Admission of a designated PASS on a head reached by recorded rebases.
//!
//! A `review-loop-rebase` record is audit evidence, never proof. Admission
//! walks the admitted head's lineage back through every rebase link, across
//! assignment boundaries, and re-runs the rebase verifier from git objects for
//! each link against the base that link's ledger prefix had reviewed. Stored
//! trees, patch-ids and digests are never consulted.
use super::{ReviewHandoff, provider_base_scope, review_state, schema};
use crate::backend::BackendRunner;
use crate::error::ForgeError;
use crate::ops::review_state::rebase::{self, RebaseReceipt};
use crate::ops::review_sync_carry_over::Objects;
use crate::provider::ProviderContext;
use review_state::{ReviewStateChain, ReviewStatePayload, ReviewStateRecord};

/// The rebase links that produced `reviewed_head`, newest first, each with the
/// ledger prefix written before it. Plain state records at the same head keep
/// the walk going; a state record at any other head ends the lineage.
fn lineage<'a>(
    chain: &'a ReviewStateChain,
    reviewed_head: &str,
) -> Vec<(&'a [ReviewStateRecord], &'a RebaseReceipt)> {
    let mut current = reviewed_head;
    let mut links = Vec::new();
    for (index, record) in chain.records.iter().enumerate().rev() {
        let Some(state) = review_state::acceptance::record_state(record) else {
            continue;
        };
        if state.head_sha != current {
            break;
        }
        if let ReviewStatePayload::ReviewLoopRebase { rebase, .. } = &record.payload {
            links.push((&chain.records[..index], rebase));
            current = &rebase.from_head;
        }
    }
    links
}

fn refused(reason: &str, recovery: &str) -> ForgeError {
    ForgeError::validation(
        schema(),
        "awaiting_designated_review",
        "awaiting designated review: the rebase carry is not proven from git objects",
        Some(format!("rebase_carry={reason}; recovery={recovery}")),
    )
}

/// A new review at the same head stays behind the refused rebase link, so the
/// way forward is a new commit observed as a repair round, or a fresh PR.
const NEW_ROUND: &str = "push a new commit, observe it as a repair round and have it reviewed under a refreshed assignment, or open a fresh pull request";

fn fetch_recovery(shas: &[&str]) -> String {
    format!(
        "fetch the reviewed and rebased commits (git fetch origin {}) and retry; for a rebase that changed content, {NEW_ROUND}",
        shas.join(" ")
    )
}

/// Verify every rebase link behind `reviewed_head`. `None` means the lineage
/// has no rebase and the caller keeps the strict assigned-base equality. A
/// verified lineage returns the one provider base scope read it used.
pub(super) fn admit<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    chain: &ReviewStateChain,
    handoff: &ReviewHandoff,
    reviewed_head: &str,
) -> Result<Option<(String, String)>, ForgeError> {
    let links = lineage(chain, reviewed_head);
    let Some((_, newest)) = links.first() else {
        return Ok(None);
    };
    let (target, base_ref) = provider_base_scope(runner, ctx, number)?;
    let retarget = format!("retarget the pull request to its assigned base branch, or {NEW_ROUND}");
    if base_ref != handoff.base_ref {
        return Err(refused("base-ref-changed", &retarget));
    }
    let prefix_chain = |records: &[ReviewStateRecord]| ReviewStateChain {
        records: records.to_vec(),
        tip_digest: records.last().map(|r| r.record_digest.clone()),
        ignored_stale_records: Vec::new(),
    };
    let objects = Objects::open().map_err(|reason| {
        refused(
            reason,
            &fetch_recovery(&[&newest.from_head, &newest.to_head]),
        )
    })?;
    objects
        .verify_on_target(&handoff.base_sha, &target)
        .map_err(|reason| {
            let reason = match reason {
                "base-not-on-target" => "assigned-base-not-on-target",
                other => other,
            };
            refused(reason, &fetch_recovery(&[&handoff.base_sha, &target]))
        })?;
    for (prefix, link) in links {
        let prefix = prefix_chain(prefix);
        let recovery = fetch_recovery(&[&link.from_head, &link.to_head]);
        let unrecorded = |_| refused("base-unrecorded", &recovery);
        if rebase::assigned_base_ref(&prefix).map_err(unrecorded)? != base_ref {
            return Err(refused("base-ref-changed", &retarget));
        }
        objects
            .verify_rebase(
                rebase::reviewed_base(&prefix).map_err(unrecorded)?,
                &target,
                &link.old_base,
                &link.from_head,
                &link.new_base,
                &link.to_head,
            )
            .map_err(|reason| refused(reason, &recovery))?;
    }
    Ok(Some((target, base_ref)))
}
