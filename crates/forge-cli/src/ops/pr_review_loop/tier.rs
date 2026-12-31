//! Bind a provider classification and any requested increase to an observation.
use super::*;
use review_state::tier::{RaiseRole, RiskTier, TierEvidence, TierRaise};

pub(super) fn observation<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    view: &pr_review::ReviewLoopStateView,
    args: &PrReviewLoopObserveArgs,
    input: Option<&ObservationInput>,
) -> Result<Option<TierEvidence>, ForgeError> {
    // Acceptance verifies prior grants after its read-only retry check.
    if !input.is_some_and(ObservationInput::is_acceptance) {
        super::replay::verify(runner, ctx, repo, view)?;
    }
    let is_receipt = input.is_some_and(ObservationInput::is_receipt);
    if is_receipt && args.raise_tier.is_some() {
        return Err(crate::ops::review_risk::invalid(
            "raise the tier in an ordinary observation",
        ));
    }
    let mut resolved = ctx.clone();
    resolved.repo = Some(repo.to_string());
    let requested = args
        .raise_tier
        .as_deref()
        .map(|value| {
            let request = match value {
                "low" => RiskTier::Low,
                "medium" => RiskTier::Medium,
                "high" => RiskTier::High,
                _ => return Err(crate::ops::review_risk::invalid("invalid tier raise")),
            };
            let login = &view.viewer_login;
            let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
            let author = super::super::pr_review_handoff::provider_pull_field(
                runner,
                &resolved,
                args.id,
                ".user.login",
            )?;
            let role = if login.trim().is_empty() || author.trim().is_empty() {
                return Err(crate::ops::review_risk::invalid(
                    "the tier raise lacks an authenticated author or reviewer",
                ));
            } else if login.eq_ignore_ascii_case(&author) {
                RaiseRole::Author
            } else if let Some(handoff) = super::super::pr_review_handoff::latest(&view.chain)
                && !handoff.surrendered
                && handoff.review_author.eq_ignore_ascii_case(login)
            {
                super::super::pr_review_handoff::ensure_observation(
                    &view.chain,
                    &args.expected_head,
                )?;
                RaiseRole::Reviewer
            } else {
                return Err(crate::ops::review_risk::invalid(
                    "a tier increase requires the PR author or active designated reviewer",
                ));
            };
            Ok(TierRaise {
                requested: request,
                role,
                actor_digest: review_state::sha256_digest(login.to_ascii_lowercase().as_bytes()),
            })
        })
        .transpose()?;
    // Preserve receipt replay state. An enrolled replacement also records
    // its own comparison so the new stop cannot use the old approval tier.
    let Some((mut evidence, snapshot)) = crate::ops::review_risk::assess(
        runner,
        &resolved,
        args.id,
        &args.expected_head,
        view.chain.last_tier(),
        requested,
    )?
    else {
        return Ok(None);
    };
    let previous = review_state::latest_review_loop_state(&view.chain);
    evidence.review_loop &=
        view.chain.enrolled() || review_state::tier::first_review(&view.chain.records).is_none();
    if evidence.review_loop
        && let Some(input) = input
    {
        input.check_evidence(previous)?;
        if !is_receipt
            && evidence.effective >= RiskTier::Medium
            && let Some(raw) = input.review.as_ref()
        {
            evidence.review = Some(crate::ops::review_risk::depth::observe(
                runner,
                &resolved,
                &view.chain,
                &snapshot,
                evidence.effective,
                raw,
            )?);
        }
    }
    if is_receipt
        && !(view.chain.enrolled() && input.is_some_and(ObservationInput::is_supersession))
        && view
            .chain
            .last_tier()
            .is_none_or(|tier| tier.effective != evidence.effective)
    {
        return Ok(None);
    }
    Ok(Some(evidence))
}

pub(super) fn changed(
    chain: &review_state::ReviewStateChain,
    tier: Option<&TierEvidence>,
    head: &str,
) -> bool {
    let Some(evidence) = tier else {
        return false;
    };
    let last = chain.records.iter().rev().find(|row| row.tier.is_some());
    let Some(row) = last else {
        return true;
    };
    let mut previous = row.tier.clone().expect("selected a tier record");
    // The original actor stays on the first immutable raise. A retry has
    // no new escalation to write on an otherwise identical observation.
    previous.raised = None;
    row.expected_head != head || &previous != evidence
}

pub(super) fn render(evidence: &TierEvidence) {
    println!(
        "review tier={} calculated={} policy={} production_lines={} reason={}",
        super::stats::tier_label(evidence.effective),
        super::stats::tier_label(evidence.calculated),
        evidence.policy_commit,
        evidence.production_lines,
        evidence.reason
    );
}

pub(super) fn durable_hard_stop_error(
    error: &ForgeError,
    stop: &review_state::ReviewLoopHardStop,
    tier: Option<(review_state::tier::RiskTier, u32)>,
    stopped_tip: Option<&str>,
) -> ForgeError {
    let message = match tier {
        Some((tier, limit)) => format!(
            "{} (tier={}, repair limit={limit}, required approver={})",
            error.message(),
            stats::tier_label(tier),
            authority::role(tier)
        ),
        None => error.message().to_string(),
    };
    let code = match error.kind() {
        "review_round_limit_exceeded" => "review_round_limit_exceeded",
        "review_no_progress" => "review_no_progress",
        "review_finding_reopened" => "review_finding_reopened",
        _ => "review_state_conflict",
    };
    ForgeError::validation(
        schema_err(),
        code,
        message,
        Some(format!(
            "{}; stopped_state={}; attempted_head={}; observation_digest={}; proposal_digest={}; budget_field={}; increment={}; approval_marker={}",
            error.detail().unwrap_or(""),
            stopped_tip.unwrap_or("<missing>"),
            stop.attempted_head_sha,
            stop.observation_digest,
            stop.proposal_digest,
            stop.budget_field,
            stop.increment,
            extension_approval_marker(&stop.proposal_digest, &stop.budget_field, stop.increment)
        )),
    )
}
