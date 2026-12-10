//! Git-object evidence for an explicit review-loop rebase transition.
use super::*;
use review_state::rebase::{self, RebaseRequest};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RebaseEnvelope {
    schema_version: String,
    rebase: RebaseRequest,
}

pub(super) fn parse(value: &serde_json::Value) -> Result<RebaseRequest, ForgeError> {
    let envelope: RebaseEnvelope = serde_json::from_value(value.clone())
        .map_err(|_| rebase::invalid("invalid rebase envelope fields", None))?;
    if envelope.schema_version != rebase::INPUT_SCHEMA {
        return Err(rebase::invalid("unsupported rebase input schema", None));
    }
    envelope.rebase.validate()?;
    Ok(envelope.rebase)
}

/// Verify the rebase from the caller's local git objects, then derive the
/// transition. Heads come from the ledger and `--expected-head` (already equal
/// to the provider head); both bases are derived from the ledger's review base
/// and the provider base tip, and the envelope's bases must equal them. The
/// provider must still target the assigned base branch.
pub(super) fn transition<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    chain: &review_state::ReviewStateChain,
    args: &PrReviewLoopObserveArgs,
    request: &RebaseRequest,
) -> Result<review_state::ReviewLoopTransition, ForgeError> {
    if args.body.is_some() || args.body_file.is_some() {
        return Err(rebase::invalid(
            "a rebase is a ledger transition and cannot carry a delivery outcome",
            None,
        ));
    }
    if args.expected_state.is_none()
        || args.expected_state.as_deref() != chain.tip_digest.as_deref()
    {
        return Err(rebase::invalid(
            "rebase requires the explicit current state tip",
            None,
        ));
    }
    let from_head = rebase::source(chain, request)?.head_sha.clone();
    let reviewed_base = rebase::reviewed_base(chain)?;
    let (target, base_ref) =
        super::super::pr_review_handoff::provider_base_scope(runner, ctx, args.id)?;
    if base_ref != rebase::assigned_base_ref(chain)? {
        return Err(rebase::invalid(
            "the pull request no longer targets its assigned base branch",
            Some(
                "rebase_carry=base-ref-changed; recovery=retarget the pull request to its assigned base branch, or start a new review"
                    .to_string(),
            ),
        ));
    }
    let objects = crate::ops::review_sync_carry_over::Objects::open().map_err(rebase::unproven)?;
    let proof = objects
        .verify_rebase(
            reviewed_base,
            &target,
            &request.old_base,
            &from_head,
            &request.new_base,
            &args.expected_head,
        )
        .map_err(rebase::unproven)?;
    rebase::apply(
        chain,
        &args.expected_head,
        args.expected_state.as_deref(),
        request,
        &proof,
    )
}
