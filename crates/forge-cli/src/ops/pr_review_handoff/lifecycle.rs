//! Bind the authenticated write to the full candidate record. Ledger digests
//! identify participants only. Native ownership and retirement checks still
//! run after remote reads, immediately before the POST.
use super::*;
use nils_common::lifecycle::{
    Facts, Field, HandoffAction, HandoffIdentity, HandoffOperation, Intent, Mode, Next, Outcome,
    Policy, Prior, Receipt, Revision, Rule, Sample, Stage, decide,
};
use review_state::{ReviewStateChain, ReviewStatePayload, ReviewStateRecord};

pub(crate) fn conflict() -> ForgeError {
    fail(
        "review_state_conflict",
        "review handoff evidence differs from the requested operation",
    )
}

pub(super) fn target(
    ctx: &ProviderContext,
    view: &pr_view::PrViewPayload,
    repository: &str,
    number: u64,
) -> Result<(), ForgeError> {
    let host = crate::provider::parse_host(&view.url).ok_or_else(conflict)?;
    if !crate::provider::authorities_equal(ctx.provider, &ctx.host, &host)
        || ctx
            .repo
            .as_deref()
            .is_some_and(|repo| !repo.eq_ignore_ascii_case(repository))
        || view.number != number
        || !view.url.ends_with(&format!("/pull/{number}"))
        || !crate::ops::pr_comments::github_repo_slug_from_url(&view.url)
            .is_some_and(|repo| repo.eq_ignore_ascii_case(repository))
    {
        return Err(conflict());
    }
    Ok(())
}

fn identity(digest: &str) -> Result<HandoffIdentity, ForgeError> {
    HandoffIdentity::new(digest).ok_or_else(conflict)
}

fn action(record: &ReviewStateRecord) -> Result<HandoffAction, ForgeError> {
    let ReviewStatePayload::ReviewHandoff { handoff } = &record.payload else {
        return Err(conflict());
    };
    Ok(HandoffAction {
        operation: if handoff.surrendered {
            HandoffOperation::Surrender
        } else if handoff.returned_reason.is_some() {
            HandoffOperation::Recover
        } else {
            HandoffOperation::Assign
        },
        repository: record.repository.clone(),
        number: record.pr,
        head: record.expected_head.clone(),
        predecessor: record.previous_digest.clone(),
        coordinator: identity(&handoff.coordinator_digest)?,
        reviewer: identity(&handoff.reviewer_digest)?,
    })
}

fn versions(chain: &ReviewStateChain) -> Result<[(Field, i64); 2], ForgeError> {
    let generation = latest(chain).map_or(0, |h| h.assignment_generation);
    Ok([
        (
            Field::AssignmentGeneration,
            generation.try_into().map_err(|_| conflict())?,
        ),
        (
            Field::LedgerRevision,
            chain.records.len().try_into().map_err(|_| conflict())?,
        ),
    ])
}

pub(crate) struct Guard<'a> {
    policy: Policy<HandoffIdentity, HandoffAction>,
    candidate: String,
    viewer: &'a str,
    base_ref: &'a str,
    remote: &'a str,
}

impl<'a> Guard<'a> {
    pub(super) fn prepare(
        chain: &ReviewStateChain,
        record: &ReviewStateRecord,
        viewer: &'a str,
        base_ref: &'a str,
        remote: &'a str,
    ) -> Result<Self, ForgeError> {
        let action = action(record)?;
        let step = action.operation.step();
        let intent = Intent {
            request_id: record.record_digest.clone(),
            mode: Mode::Manual,
            target: action.reviewer.clone(),
            action,
            reason_code: "review-handoff".into(),
        };
        let policy = Policy {
            actor: identity(&actor_digest()?)?,
            intent,
            revision: Revision(1),
            max_age_seconds: 0,
            steps: vec![Stage {
                step,
                checks: versions(chain)?.map(|(f, n)| (f, Rule::Equals(n))).into(),
            }],
            exceptions: vec![],
        };
        let mut guard = Self {
            policy,
            candidate: String::new(),
            viewer,
            base_ref,
            remote,
        };
        guard.candidate = guard.evaluate(chain, record, Prior::default(), Outcome::Eligible)?;
        Ok(guard)
    }

    fn evaluate(
        &self,
        chain: &ReviewStateChain,
        record: &ReviewStateRecord,
        prior: Prior<HandoffIdentity, HandoffAction>,
        expected: Outcome,
    ) -> Result<String, ForgeError> {
        let intent = &self.policy.intent;
        if record.record_digest != intent.request_id || record.previous_digest != chain.tip_digest {
            return Err(conflict());
        }
        let now = jiff::Timestamp::now().as_second();
        let observed = action(record)?;
        let target = observed.reviewer.clone();
        let facts = Facts {
            action: observed,
            samples: versions(chain)?
                .map(|(field, value)| {
                    (
                        (target.clone(), field),
                        Sample {
                            value: Some(value),
                            observed_at: now,
                            source: "review-state".into(),
                            revision: Revision(chain.records.len() as u64),
                            missing: None,
                            retry_at: None,
                        },
                    )
                })
                .into(),
            target,
        };
        let actor = identity(&actor_digest()?)?;
        let decision = decide(intent, &actor, &facts, &self.policy, &prior, now);
        if decision.outcome != expected
            || (expected == Outcome::Eligible
                && decision.next != Next::Execute(intent.action.operation.step()))
        {
            return Err(conflict());
        }
        Ok(decision.decision_id)
    }

    pub(crate) fn authorize<R: BackendRunner>(
        &self,
        runner: &R,
        ctx: &ProviderContext,
        chain: &ReviewStateChain,
        viewer: &str,
        record: &ReviewStateRecord,
        handoff: &ReviewHandoff,
    ) -> Result<(), ForgeError> {
        let current = pr_view::compute(runner, ctx, record.pr)?;
        target(ctx, &current, &record.repository, record.pr)?;
        if !viewer.eq_ignore_ascii_case(self.viewer)
            || current.head_sha.as_deref() != Some(&record.expected_head)
        {
            return Err(conflict());
        }
        let same_scope = match self.policy.intent.action.operation {
            HandoffOperation::Surrender => true,
            HandoffOperation::Assign => {
                provider_pull_field(runner, ctx, record.pr, r#".base.sha + " " + .base.ref"#)?
                    == format!("{} {}", handoff.base_sha, self.base_ref)
            }
            HandoffOperation::Recover => {
                current.base == self.base_ref
                    && provider_base(runner, ctx, record.pr)? == handoff.base_sha
            }
        };
        if !same_scope {
            return Err(fail(
                "review_scope_changed",
                "provider base changed before review handoff",
            ));
        }
        ensure_handoff_append(chain, handoff, ctx, self.remote)?;
        self.evaluate(
            chain,
            record,
            Prior {
                candidate: Some(self.candidate.clone()),
                receipt: None,
            },
            Outcome::Eligible,
        )?;
        Ok(())
    }

    pub(crate) fn confirm(
        &self,
        chain: &ReviewStateChain,
        retained: &ReviewStateRecord,
    ) -> Result<(), ForgeError> {
        let intent = &self.policy.intent;
        let receipt = Receipt {
            actor: self.policy.actor.clone(),
            intent: intent.clone(),
            confirmed: vec![intent.action.operation.step()],
            uncertain: None,
        };
        self.evaluate(
            chain,
            retained,
            Prior {
                candidate: None,
                receipt: Some(receipt),
            },
            Outcome::Complete,
        )?;
        Ok(())
    }
}

/// Only the most recent ownership event can be replayed. Rebuild the original
/// command against its actual predecessor so that normal writer checks apply.
/// Later observations remain part of the result, never part of the candidate.
pub(super) struct Replay {
    pub event: ReviewStateRecord,
    pub tip: Option<String>,
}

pub(super) fn replay(
    chain: &mut ReviewStateChain,
    command: &PrReviewHandoffCommand,
) -> Option<Replay> {
    let expected = match command {
        PrReviewHandoffCommand::Assign(a) => &a.expected_state,
        PrReviewHandoffCommand::Surrender(a) => &a.expected_state,
        PrReviewHandoffCommand::Recover(a) => &a.expected_state,
        _ => return None,
    };
    let index = chain
        .records
        .iter()
        .rposition(|r| matches!(r.payload, ReviewStatePayload::ReviewHandoff { .. }))?;
    let event = &chain.records[index];
    let ReviewStatePayload::ReviewHandoff { handoff } = &event.payload else {
        return None;
    };
    let same_operation = match command {
        PrReviewHandoffCommand::Assign(_) => {
            !handoff.surrendered && handoff.returned_reason.is_none()
        }
        PrReviewHandoffCommand::Surrender(_) => handoff.surrendered,
        PrReviewHandoffCommand::Recover(a) => {
            handoff.returned_reason.as_deref() == Some(a.reason.as_str())
        }
        _ => false,
    };
    if !same_operation || event.previous_digest.as_deref().unwrap_or("none") != expected {
        return None;
    }
    let tip = std::mem::replace(&mut chain.tip_digest, event.previous_digest.clone());
    chain.records.truncate(index + 1);
    Some(Replay {
        event: chain.records.pop()?,
        tip,
    })
}

pub(super) fn attested_at(replay: Option<&Replay>) -> Option<String> {
    let ReviewStatePayload::ReviewHandoff { handoff } = &replay?.event.payload else {
        return None;
    };
    let evidence = handoff
        .coordinator_transfer
        .as_ref()?
        .retirement_evidence
        .as_ref()?;
    (evidence.session_status == BOARD_ROW_AGED_OUT).then(|| evidence.last_activity_at.clone())
}
