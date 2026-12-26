//! Write guards for the authored fields of one `pr review` publication.

use super::PreparedReviewThreadSpec;
use crate::cli::PrReviewArgs;
use crate::error::ForgeError;
use crate::provider::ProviderContext;
use crate::validations::{language_check, private_terms};

/// Check the review body and every thread body together, before the first
/// provider call. A metadata-only breadcrumb has no authored prose for the
/// language check, but it does publish the caller's lens names.
pub(super) fn check_review(
    ctx: &ProviderContext,
    args: &PrReviewArgs,
    body: &str,
    threads: &[PreparedReviewThreadSpec],
    dry_run: bool,
) -> Result<Option<String>, ForgeError> {
    let mut fields = vec![("review body".to_string(), body)];
    for (index, thread) in threads.iter().enumerate() {
        fields.push((format!("thread {} body", index + 1), thread.body.as_str()));
    }
    let mut fields: Vec<(&str, &str)> = fields.iter().map(|(n, t)| (n.as_str(), *t)).collect();
    let lenses = args.lenses.join("\n");
    fields.push(("lens", &lenses));
    private_terms::check_write(ctx, &fields, &args.private_terms, "pr review", !dry_run)?;
    fields.pop();
    if args.metadata_only {
        fields.remove(0);
    }
    language_check::check_write(
        ctx.repo.as_deref(),
        &fields,
        args.language.allow_language_mismatch.as_deref(),
        "pr review",
        !dry_run,
    )
}
