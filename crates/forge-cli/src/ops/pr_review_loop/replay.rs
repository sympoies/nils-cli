//! Revalidate grants at merge, including grants written before rollback.
//! Session liveness is established by the writer, never by the merger.
use super::*;
use crate::ops::pr_review_handoff::test_integrity::inventory;
use review_state::{
    ReviewStatePayload,
    grant::{comment_id, invalid},
};

pub(super) fn verify<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    view: &pr_review::ReviewLoopStateView,
) -> Result<(), ForgeError> {
    if !view.chain.enrolled() {
        return Ok(());
    }
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.into());
    let mut extensions = 0;
    let mut reviewer = None;
    for row in &view.chain.records {
        if let ReviewStatePayload::ReviewHandoff { handoff } = &row.payload {
            reviewer = Some(handoff.review_author.as_str());
        }
        let (grant, url, marker) = match &row.payload {
            ReviewStatePayload::ReviewLoopAcceptance { acceptance, .. } => (
                acceptance.grant.as_ref(),
                &acceptance.approval_reference,
                review_state::acceptance::approval_marker(&acceptance.proposal_digest),
            ),
            ReviewStatePayload::ReviewLoop { state } if state.extensions.len() > extensions => {
                let entry = &state.extensions[extensions];
                extensions += 1;
                (
                    entry.grant.as_ref(),
                    &entry.approval_reference,
                    extension_approval_marker(
                        &entry.proposal_digest,
                        &entry.budget_field,
                        entry.increment,
                    ),
                )
            }
            _ => continue,
        };
        let grant = grant.ok_or_else(invalid)?;
        let _scope = crate::identity::api_read_scope(&resolved.host, repo)?;
        let approval = read_approval_comment(runner, &resolved, repo, row.pr, comment_id(url)?)?;
        let prior = row
            .previous_digest
            .as_ref()
            .and_then(|d| view.created_at.get(d));
        validate_marker_approval(&approval, prior.map(String::as_str), &marker)?;
        if &approval.url != url {
            return Err(invalid());
        }
        let policy = inventory::policy(runner, &resolved, repo, &grant.policy_commit)?
            .and_then(|p| p.approvers);
        match (policy, grant.selector.as_deref()) {
            (Some(policy), Some(selector))
                if policy.selectors(grant.tier).any(|s| s == selector) =>
            {
                if let Some(login) = selector.strip_prefix("login:")
                    && (!login.eq_ignore_ascii_case(&approval.author)
                        || !authority::independent(
                            runner, &resolved, repo, row.pr, reviewer, login,
                        )?)
                {
                    return Err(invalid());
                }
            }
            (None, None)
                if grant.approver_digest
                    == review_state::sha256_digest(
                        approval.author.to_ascii_lowercase().as_bytes(),
                    ) => {}
            _ => return Err(invalid()),
        }
    }
    Ok(())
}
