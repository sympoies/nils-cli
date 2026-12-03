//! Bounded review read-ahead for handoff inspection.
use super::*;

/// Speculative reads are limited to a single small window and consumed in order.
pub(super) const WINDOW: usize = 4;
pub(super) type Prefetch<'a> =
    dyn Fn(&[&pr_reviews::NativeReviewSummary]) -> Vec<Result<(String, bool), ForgeError>> + 'a;

pub(super) fn read_candidate<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    r: &pr_reviews::NativeReviewSummary,
    author: &str,
) -> Result<(String, bool), ForgeError> {
    let body = if r.summary_truncated
        || r.author_type.as_deref() == Some("Bot")
        || (r.state == "COMMENTED" && r.summary.trim().is_empty())
    {
        read_complete_report(runner, ctx, number, r, author)?
    } else {
        r.summary.clone()
    };
    let replies = r.state == "COMMENTED"
        && body.trim().is_empty()
        && native_review_contains_only_replies(runner, ctx, number, r)?;
    Ok((body, replies))
}
