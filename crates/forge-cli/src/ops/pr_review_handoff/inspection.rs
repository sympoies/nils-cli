//! Read-only publication projection using the check gate's semantic owner.

use super::inspect_reads;
use super::*;

pub(super) fn published<R: BackendRunner + Sync>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    url: &str,
    head: &str,
    chain: &review_state::ReviewStateChain,
    handoff_created_at: Option<&str>,
) -> Result<Option<PublishedApproval>, ForgeError> {
    let author = latest(chain)
        .map(|h| h.review_author.as_str())
        .unwrap_or_default();
    let identity_scope = crate::identity::current_scope();
    let prefetch = |candidates: &[&pr_reviews::NativeReviewSummary]| {
        std::thread::scope(|scope| {
            let handles: Vec<_> = candidates
                .iter()
                .map(|candidate| {
                    let identity_scope = identity_scope.clone();
                    scope.spawn(move || {
                        let _scope = crate::identity::enter_scope(identity_scope);
                        inspect_reads::read_candidate(runner, ctx, number, candidate, author)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("review reader panicked"))
                .collect()
        })
    };
    let admission = admit_published(
        runner,
        ctx,
        number,
        url,
        head,
        chain,
        (handoff_created_at, Some(&prefetch), None),
    )
    .and_then(|admission| {
        admission.require_policy(latest(chain).map(|h| h.approval_policy).unwrap_or_default())?;
        Ok(admission)
    });
    match admission {
        Ok(admission) => Ok(admission.approval),
        // Inspection still exposes ownership while an ordinary admission is
        // pending. Provider and incomplete-snapshot errors remain failures.
        Err(error)
            if matches!(
                error.kind(),
                "awaiting_designated_review"
                    | "designated_final_approval_required"
                    | "test_changes_undeclared"
                    | "test_changes_unconfirmed"
                    | "test_changes_version_mismatch"
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
