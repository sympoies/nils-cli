use super::*;
use base64::Engine;
use sha2::{Digest, Sha256};

fn observe(field: Field, sample: Option<&Sample>, now: i64, max_age: u32) -> Evidence {
    let missing = match sample {
        None => Some(Missing::Absent),
        Some(s) if s.source.is_empty() || s.observed_at > now => Some(Missing::Invalid),
        Some(s) if now.saturating_sub(s.observed_at) > i64::from(max_age) => Some(Missing::Stale),
        Some(s)
            if s.value.is_some_and(|n| match field.unit() {
                Unit::UnixSeconds => n > s.observed_at,
                Unit::Flag => !(0..=1).contains(&n),
                Unit::Percent => !(0..=100).contains(&n),
                _ => n < 0,
            }) =>
        {
            Some(Missing::Invalid)
        }
        Some(s) if s.value.is_none() => Some(s.missing.unwrap_or(Missing::Unknown)),
        Some(s) => s.missing,
    };
    Evidence {
        field,
        unit: field.unit(),
        value: sample.and_then(|s| s.value).filter(|_| missing.is_none()),
        missing,
        source: sample.map(|s| s.source.clone()),
        revision: sample.map(|s| s.revision),
        observed_at: sample.map(|s| s.observed_at),
        retry_at: sample
            .and_then(|s| s.retry_at)
            .filter(|t| *t > now && !matches!(missing, Some(Missing::Stale | Missing::Invalid))),
        exempt: false,
    }
}

fn check(e: &Evidence, rule: Rule, now: i64) -> Option<Reason> {
    let (required, passes) = match rule {
        Rule::AtLeast(n) => (n, e.value.is_some_and(|v| v >= n)),
        Rule::AtMost(n) => (n, e.value.is_some_and(|v| v <= n)),
        Rule::Equals(n) => (n, e.value == Some(n)),
        Rule::IdleFor(seconds) => {
            let cutoff = now.saturating_sub(i64::from(seconds));
            (cutoff, e.value.is_some_and(|v| v <= cutoff))
        }
    };
    if passes {
        return None;
    }
    Some(Reason {
        code: if e.missing.is_some() {
            ReasonCode::Missing
        } else {
            ReasonCode::Blocked
        },
        field: Some(e.field),
        actual: e.value.map(Value::Quantity),
        required: Some(Value::Quantity(required)),
        unit: Some(e.unit),
        source: e.source.clone(),
        observed_at: e.observed_at,
    })
}

fn reason(code: ReasonCode) -> Reason {
    Reason {
        code,
        field: None,
        actual: None,
        required: None,
        unit: None,
        source: None,
        observed_at: None,
    }
}

fn comparison(code: ReasonCode, actual: Value, required: Value) -> Reason {
    Reason {
        actual: Some(actual),
        required: Some(required),
        ..reason(code)
    }
}

enum StageError<'a, I, A> {
    ActorMismatch,
    TargetMismatch,
    IncompleteIdentity,
    RequestConflict(&'a Receipt<I, A>),
    PolicyIntentMismatch,
    ActionMismatch,
    InvalidPlan,
    Uncertain(&'a Receipt<I, A>),
}

fn incomplete(identity: &Identity) -> bool {
    identity.session_id.is_empty() || identity.machine.is_empty() || identity.incarnation.is_empty()
}

/// Each identity domain validates its own principals before receipt processing.
pub trait DecisionAction<I>: Eq + Serialize {
    fn valid(&self, actor: &I, target: &I, policy: &Policy<I, Self>) -> bool
    where
        Self: Sized;
    fn identity(id: &I) -> Value;
}

impl DecisionAction<Identity> for Action {
    fn valid(&self, actor: &Identity, target: &Identity, _: &Policy) -> bool {
        let secondary = match self {
            Action::Assign { reviewer, .. } => Some(reviewer),
            Action::Transfer { successor, .. } => Some(successor),
            _ => None,
        };
        !incomplete(actor) && !incomplete(target) && !secondary.is_some_and(incomplete)
    }

    fn identity(id: &Identity) -> Value {
        Value::Identity(id.clone())
    }
}

fn stage<'policy, 'prior, I: Eq, A: DecisionAction<I>>(
    intent: &Intent<I, A>,
    actor: &I,
    facts: &Facts<I, A>,
    policy: &'policy Policy<I, A>,
    prior: &'prior Prior<I, A>,
) -> Result<Option<&'policy Stage>, StageError<'prior, I, A>> {
    if actor != &policy.actor {
        return Err(StageError::ActorMismatch);
    }
    if facts.target != intent.target {
        return Err(StageError::TargetMismatch);
    }
    if intent.request_id.is_empty() || !intent.action.valid(actor, &intent.target, policy) {
        return Err(StageError::IncompleteIdentity);
    }
    if let Some(receipt) = &prior.receipt
        && (&receipt.actor != actor || &receipt.intent != intent)
    {
        return Err(StageError::RequestConflict(receipt));
    }
    if policy.intent != *intent {
        return Err(StageError::PolicyIntentMismatch);
    }
    if facts.action != intent.action {
        return Err(StageError::ActionMismatch);
    }
    if policy.steps.is_empty()
        || policy.steps.iter().any(|s| {
            s.checks.is_empty()
                || s.checks.iter().any(|(field, rule)| {
                    matches!(rule, Rule::IdleFor(_)) && field.unit() != Unit::UnixSeconds
                })
        })
    {
        return Err(StageError::InvalidPlan);
    }
    let Some(receipt) = &prior.receipt else {
        return Ok(policy.steps.first());
    };
    if receipt.uncertain.is_some()
        || !policy
            .steps
            .iter()
            .map(|s| s.step)
            .take(receipt.confirmed.len())
            .eq(receipt.confirmed.iter().copied())
    {
        return Err(StageError::Uncertain(receipt));
    }
    Ok(policy.steps.get(receipt.confirmed.len()))
}

fn evaluate<'a, I: Clone + Ord, A: Eq>(
    d: &mut Decision<I>,
    stage: &Stage,
    facts: &Facts<I, A>,
    policy: &'a Policy<I, A>,
    as_of: i64,
) -> Vec<&'a Exception<I, A>> {
    let mut applied = Vec::new();
    d.step = Some(stage.step);
    for (&field, &rule) in &stage.checks {
        let mut e = observe(
            field,
            facts.samples.get(&(facts.target.clone(), field)),
            as_of,
            policy.max_age_seconds,
        );
        let failure = check(&e, rule, as_of);
        if failure.is_some()
            && e.missing.is_none()
            && let Some(grant) = policy.exceptions.iter().find(|x| {
                x.actor == policy.actor
                    && x.intent == policy.intent
                    && x.step == stage.step
                    && x.field == field
                    && !x.used
                    && !x.reason_code.is_empty()
                    && x.expires_at > as_of
            })
        {
            e.exempt = true;
            applied.push(grant);
        }
        if let Some(revision) = e.revision {
            d.expected_versions.sources.push((field, revision));
        }
        if let Some(r) = failure
            && !e.exempt
        {
            if e.missing.is_none() {
                d.outcome = Outcome::Denied;
            } else if d.outcome != Outcome::Denied {
                d.outcome = Outcome::EvidenceNeeded;
            }
            d.retry_at = d.retry_at.max(e.retry_at);
            d.reasons.push(r);
        }
        d.evidence.push(e);
    }
    d.reasons.sort_by_key(|r| r.actual.is_none());
    applied
}

fn digest(input: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(input).expect("typed decision inputs serialize");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(bytes))
}

/// Evaluate the first outstanding step against a caller-supplied UTC instant.
///
/// Session identities require a machine, session ID and incarnation. Handoff
/// identities represent persisted digests and require separate native authentication.
/// The actor, target and action must agree with the caller's authoritative
/// policy and facts. Action and intent mismatches report opaque
/// comparison digests.
///
/// Receipts confirm an ordered prefix after authoritative readback. An uncertain
/// or inconsistent receipt requires reconciliation. Equivalent fresh observations
/// preserve the candidate ID, which adapters revalidate before a conditional write.
pub fn decide<I: Clone + Ord + Serialize, A: DecisionAction<I>>(
    intent: &Intent<I, A>,
    actor: &I,
    facts: &Facts<I, A>,
    policy: &Policy<I, A>,
    prior: &Prior<I, A>,
    as_of: i64,
) -> Decision<I> {
    let mut d = Decision {
        actor: actor.clone(),
        target: facts.target.clone(),
        decision_id: String::new(),
        outcome: Outcome::Eligible,
        step: None,
        reasons: vec![],
        evidence: vec![],
        expected_versions: Versions {
            policy: policy.revision,
            sources: vec![],
        },
        next: Next::Done,
        retry_at: None,
    };
    let current = stage(intent, actor, facts, policy, prior);
    let evaluated = matches!(current, Ok(Some(_)));
    let mut applied = Vec::new();
    match current {
        Ok(Some(s)) => applied = evaluate(&mut d, s, facts, policy, as_of),
        Ok(None) => d.outcome = Outcome::Complete,
        Err(error) => {
            d.outcome = Outcome::Denied;
            let failure = match error {
                StageError::ActorMismatch => comparison(
                    ReasonCode::Identity,
                    A::identity(actor),
                    A::identity(&policy.actor),
                ),
                StageError::TargetMismatch => comparison(
                    ReasonCode::Identity,
                    A::identity(&facts.target),
                    A::identity(&intent.target),
                ),
                StageError::IncompleteIdentity => reason(ReasonCode::Identity),
                StageError::RequestConflict(receipt) => comparison(
                    ReasonCode::RequestConflict,
                    Value::Digest(digest(&(actor, intent))),
                    Value::Digest(digest(&(&receipt.actor, &receipt.intent))),
                ),
                StageError::PolicyIntentMismatch => comparison(
                    ReasonCode::Identity,
                    Value::Digest(digest(&policy.intent)),
                    Value::Digest(digest(intent)),
                ),
                StageError::ActionMismatch => comparison(
                    ReasonCode::Identity,
                    Value::Digest(digest(&facts.action)),
                    Value::Digest(digest(&intent.action)),
                ),
                StageError::InvalidPlan => reason(ReasonCode::InvalidPlan),
                StageError::Uncertain(receipt) => {
                    d.outcome = Outcome::Reconcile;
                    d.step = receipt.uncertain;
                    comparison(
                        ReasonCode::Uncertain,
                        Value::Steps(receipt.confirmed.clone()),
                        Value::Steps(
                            policy
                                .steps
                                .iter()
                                .map(|s| s.step)
                                .take(receipt.confirmed.len() + 1)
                                .collect(),
                        ),
                    )
                }
            };
            d.reasons.push(failure);
        }
    }
    // Keep individual threshold crossings even when another blocker still wins.
    let values: Vec<_> = d
        .evidence
        .iter()
        .map(|e| {
            (
                e.field, e.value, e.missing, &e.source, e.revision, e.retry_at, e.exempt,
            )
        })
        .collect();
    let blockers: Vec<_> = d.reasons.iter().map(|r| (&r.code, r.field)).collect();
    d.decision_id = digest(&(
        intent,
        actor,
        &facts.target,
        policy.revision,
        policy.max_age_seconds,
        &policy.steps,
        applied,
        &prior.receipt,
        values,
        blockers,
        d.step,
        d.outcome,
    ));
    if evaluated
        && prior
            .candidate
            .as_ref()
            .is_some_and(|id| id != &d.decision_id)
    {
        d.outcome = Outcome::Changed;
        let mut changed = reason(ReasonCode::CandidateChanged);
        changed.actual = Some(Value::Digest(d.decision_id.clone()));
        changed.required = prior.candidate.clone().map(Value::Digest);
        d.reasons.push(changed);
    }
    d.next = match d.outcome {
        Outcome::Eligible => Next::Execute(d.step.expect("eligible stage")),
        Outcome::Complete => Next::Done,
        Outcome::Denied => Next::ResolveBlocker,
        Outcome::Changed => Next::Recompute,
        Outcome::EvidenceNeeded => Next::RefreshEvidence,
        Outcome::Reconcile => Next::ReadBack,
    };
    d
}
