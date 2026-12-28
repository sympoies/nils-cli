//! Exemptions need an exact SHA and all-success required set. A neutral or
//! skipped result can be acceptable to a normal merge but proves no output.
use super::*;
use crate::cli::PrChecksArgs;
use crate::ops::pr_checks::github_gate::{MergeChecks, snapshot_for_merge};
use crate::ops::pr_view::PrViewPayload;
use review_state::tier::ExemptionReason;

pub(super) fn proof<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    view: &PrViewPayload,
    subject: &review_risk::RiskSnapshot,
    reason: ExemptionReason,
) -> Result<(), ForgeError> {
    let checks = snapshot_for_merge(
        runner,
        ctx,
        &PrChecksArgs {
            strict: false,
            id: view.number.to_string(),
            required_only: true,
        },
        MergeChecks {
            names: &[],
            sha: Some(&subject.head),
            base: &view.base,
        },
    )?;
    let mut required = checks.checks.iter().filter(|item| item.required).peekable();
    if required.peek().is_none()
        || required.any(|item| {
            item.state != "success"
                || item
                    .conclusion
                    .as_deref()
                    .is_none_or(|raw| !raw.eq_ignore_ascii_case("success"))
        })
    {
        return Err(blocked_checks());
    }
    if reason == ExemptionReason::ReproducedOutput {
        let reproduced = subject.policy.generated_check.as_ref().is_some_and(|name| {
            checks
                .checks
                .iter()
                .any(|item| item.required && &item.name == name)
        });
        if !reproduced {
            return Err(refuse(
                "generated_output_unverified",
                "the configured CI reproduction check must be required and pass on the exact head",
            ));
        }
    }
    Ok(())
}

fn blocked_checks() -> ForgeError {
    refuse(
        "review_exception_checks_required",
        "an exemption requires at least one required check and every required result must be successful on this head",
    )
}
