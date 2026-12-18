use nils_common::lifecycle::*;
use pretty_assertions::{assert_eq, assert_ne};
use std::collections::BTreeMap;

fn session(id: &str) -> Identity {
    Identity {
        machine: "node".into(),
        session_id: id.into(),
        created_at: 10,
        incarnation: "run".into(),
    }
}

struct Case {
    intent: Intent,
    actor: Identity,
    facts: Facts,
    policy: Policy,
    prior: Prior,
}

impl Case {
    fn run(&self, now: i64) -> Decision {
        decide(
            &self.intent,
            &self.actor,
            &self.facts,
            &self.policy,
            &self.prior,
            now,
        )
    }
    fn sample(&mut self, key: Field) -> &mut Sample {
        self.facts
            .samples
            .get_mut(&(self.intent.target.clone(), key))
            .unwrap()
    }
}

fn fixture() -> Case {
    let actor = session("caller");
    let target = session("target");
    let intent = Intent {
        request_id: "r1".into(),
        action: Action::Close,
        mode: Mode::Manual,
        target: target.clone(),
        reason_code: "finished".into(),
    };
    let samples = [(Field::Unread, 0), (Field::LastProgress, 50)]
        .into_iter()
        .map(|(key, value)| {
            (
                (target.clone(), key),
                Sample {
                    value: Some(value),
                    missing: None,
                    observed_at: 95,
                    source: "native".into(),
                    revision: Revision(2),
                    retry_at: None,
                },
            )
        })
        .collect();
    let facts = Facts {
        action: intent.action.clone(),
        target,
        samples,
    };
    let policy = Policy {
        actor: actor.clone(),
        intent: intent.clone(),
        revision: Revision(3),
        steps: vec![
            Stage {
                step: Step::Delete,
                checks: BTreeMap::from([
                    (Field::Unread, Rule::AtMost(0)),
                    (Field::LastProgress, Rule::IdleFor(50)),
                ]),
            },
            Stage {
                step: Step::Finalize,
                checks: BTreeMap::from([(Field::Removed, Rule::AtLeast(1))]),
            },
        ],
        max_age_seconds: 20,
        exceptions: vec![],
    };
    Case {
        intent,
        actor,
        facts,
        policy,
        prior: Prior::default(),
    }
}

#[test]
fn only_relevant_versions_values_and_time_boundaries_change_the_candidate() {
    let mut c = fixture();
    let first = c.run(100);
    assert_eq!(first.outcome, Outcome::Eligible);
    assert_ne!(first.decision_id, c.run(99).decision_id);
    c.prior.candidate = Some(first.decision_id.clone());
    c.sample(Field::Unread).observed_at = 101;
    let other = c.sample(Field::Unread).clone();
    c.facts.samples.insert(
        (session("other"), Field::Unread),
        Sample {
            value: Some(8),
            ..other
        },
    );
    assert_eq!(first.decision_id, c.run(102).decision_id);
    c.sample(Field::Unread).revision = Revision(3);
    assert_eq!(c.run(102).outcome, Outcome::Changed);
    c.sample(Field::Unread).revision = Revision(2);
    c.sample(Field::Unread).value = Some(1);
    let blocked = c.run(102);
    assert_eq!(blocked.outcome, Outcome::Changed);
    assert_eq!(blocked.reasons[0].actual, Some(Value::Quantity(1)));
    assert_eq!(blocked.reasons[0].required, Some(Value::Quantity(0)));
    c.prior.candidate = None;
    c.sample(Field::LastProgress).value = None;
    assert_eq!(c.run(102).outcome, Outcome::Denied);
    assert_eq!(c.run(123).outcome, Outcome::EvidenceNeeded);
}

#[test]
fn quota_absence_is_null_and_only_an_observed_reset_allows_retry() {
    let mut c = fixture();
    c.intent.action = Action::Resume {
        conversation_id: "thread".into(),
    };
    c.policy.intent = c.intent.clone();
    c.facts.action = c.intent.action.clone();
    c.policy.steps = vec![Stage {
        step: Step::Resume,
        checks: BTreeMap::from([(Field::WeeklyQuota, Rule::AtLeast(1))]),
    }];
    let unknown = c.run(100);
    assert_eq!(unknown.outcome, Outcome::EvidenceNeeded);
    assert_eq!(unknown.retry_at, None);
    assert_eq!(unknown.evidence[0].value, None);
    assert_eq!(unknown.evidence[0].missing, Some(Missing::Absent));
    let mut quota = c.sample(Field::Unread).clone();
    quota.value = None;
    quota.missing = Some(Missing::RateLimited);
    quota.retry_at = Some(110);
    c.facts
        .samples
        .insert((c.intent.target.clone(), Field::WeeklyQuota), quota);
    assert_eq!(c.run(100).retry_at, Some(110));
    assert_eq!(c.run(110).retry_at, None);
}

#[test]
fn replay_is_bound_to_identity_parameters_and_the_first_unconfirmed_step() {
    let mut c = fixture();
    c.prior.receipt = Some(Receipt {
        actor: c.actor.clone(),
        intent: c.intent.clone(),
        confirmed: vec![],
        uncertain: Some(Step::Delete),
    });
    assert_eq!(c.run(100).outcome, Outcome::Reconcile);
    c.intent.reason_code = "changed".into();
    assert_eq!(c.run(100).outcome, Outcome::Denied);
    c.intent.reason_code = "finished".into();
    let receipt = c.prior.receipt.as_mut().unwrap();
    receipt.uncertain = None;
    receipt.confirmed.push(Step::Delete);
    let next = c.run(100);
    assert_eq!(next.step, Some(Step::Finalize));
    assert_eq!(next.outcome, Outcome::EvidenceNeeded);
    c.prior
        .receipt
        .as_mut()
        .unwrap()
        .confirmed
        .push(Step::Finalize);
    assert_eq!(c.run(100).outcome, Outcome::Complete);
    c.facts.target.incarnation = "replacement".into();
    assert_eq!(c.run(100).outcome, Outcome::Denied);
}

fn with_unread_exception() -> Case {
    let mut c = fixture();
    c.policy.exceptions.push(Exception {
        actor: c.actor.clone(),
        intent: c.intent.clone(),
        step: Step::Delete,
        field: Field::Unread,
        expires_at: 105,
        reason_code: "approved".into(),
        used: false,
    });
    c
}

#[test]
fn exception_requires_the_same_actor_request_step_and_field() {
    let mut c = with_unread_exception();
    c.sample(Field::Unread).value = Some(4);
    let grant = c.policy.exceptions[0].clone();
    let mut other = c.intent.clone();
    other.request_id = "r2".into();
    for mismatch in [
        Exception {
            actor: session("different"),
            ..grant.clone()
        },
        Exception {
            intent: other,
            ..grant.clone()
        },
        Exception {
            step: Step::Finalize,
            ..grant.clone()
        },
        Exception {
            field: Field::LastProgress,
            ..grant
        },
    ] {
        c.policy.exceptions[0] = mismatch;
        assert_eq!(
            c.run(100).outcome,
            Outcome::Denied,
            "{:?}",
            c.policy.exceptions[0]
        );
    }
}

#[test]
fn exception_requires_fresh_evidence_and_a_reason() {
    let mut c = with_unread_exception();
    let unread = c.sample(Field::Unread);
    unread.value = None;
    unread.missing = Some(Missing::Offline);
    let offline = c.run(100);
    assert_eq!(offline.outcome, Outcome::EvidenceNeeded);
    assert!(!offline.evidence.iter().any(|e| e.exempt));

    let unread = c.sample(Field::Unread);
    unread.missing = None;
    unread.value = Some(4);
    unread.observed_at = 79;
    let stale = c.run(100);
    assert_eq!(stale.outcome, Outcome::EvidenceNeeded);
    assert!(!stale.evidence.iter().any(|e| e.exempt));

    c.sample(Field::Unread).observed_at = 95;
    c.policy.exceptions[0].reason_code.clear();
    let unexplained = c.run(100);
    assert_eq!(unexplained.outcome, Outcome::Denied);
    assert!(!unexplained.evidence.iter().any(|e| e.exempt));
}

#[test]
fn passing_check_does_not_use_an_exception_or_depend_on_its_expiry() {
    let mut c = with_unread_exception();
    let before = c.run(100);
    assert_eq!(before.outcome, Outcome::Eligible);
    assert!(!before.evidence.iter().any(|e| e.exempt));
    c.prior.candidate = Some(before.decision_id.clone());
    assert_eq!(c.run(105).outcome, Outcome::Eligible);
    c.policy.exceptions.clear();
    assert_eq!(c.run(105).decision_id, before.decision_id);
}

#[test]
fn invalid_plan_requires_correction_instead_of_fresh_evidence() {
    let mut c = fixture();
    c.policy.steps[0]
        .checks
        .insert(Field::Unread, Rule::IdleFor(10));
    let decision = c.run(100);
    assert_eq!(decision.outcome, Outcome::Denied);
    assert_eq!(decision.next, Next::ResolveBlocker);
    assert!(matches!(decision.reasons[0].code, ReasonCode::InvalidPlan));
}

#[test]
fn exemption_is_scoped_expires_and_cannot_hide_another_blocker() {
    let mut c = with_unread_exception();
    c.sample(Field::Unread).value = Some(4);
    assert!(
        c.run(100)
            .evidence
            .iter()
            .any(|e| e.field == Field::Unread && e.exempt)
    );
    assert_eq!(c.run(100).outcome, Outcome::Eligible);
    assert_eq!(c.run(105).outcome, Outcome::Denied);
    assert_eq!(c.run(99).outcome, Outcome::Denied);
    c.policy.exceptions[0].used = true;
    assert_eq!(c.run(100).outcome, Outcome::Denied);
}

#[test]
fn assignment_checks_the_observed_head_and_generation_before_eligibility() {
    let mut c = fixture();
    c.intent.action = Action::Assign {
        repository: "owner/project".into(),
        number: 7,
        head: "a".repeat(40),
        generation: 3,
        reviewer: session("reviewer"),
    };
    c.policy.intent = c.intent.clone();
    c.policy.steps = vec![Stage {
        step: Step::Assign,
        checks: BTreeMap::from([(Field::AssignmentGeneration, Rule::Equals(3))]),
    }];
    let mut generation = c.sample(Field::Unread).clone();
    generation.value = Some(3);
    c.facts.samples.insert(
        (c.intent.target.clone(), Field::AssignmentGeneration),
        generation,
    );
    c.facts.action = c.intent.action.clone();
    let eligible = c.run(100);
    assert_eq!(eligible.next, Next::Execute(Step::Assign));
    assert_eq!(
        eligible.expected_versions.sources,
        vec![(Field::AssignmentGeneration, Revision(2))]
    );
    c.sample(Field::AssignmentGeneration).value = Some(2);
    assert_eq!(c.run(100).outcome, Outcome::Denied);
    c.sample(Field::AssignmentGeneration).value = Some(3);
    if let Action::Assign { head, .. } = &mut c.facts.action {
        *head = "b".repeat(40);
    }
    assert_eq!(c.run(100).outcome, Outcome::Denied);
}

#[test]
fn out_of_order_receipts_cannot_skip_deletion() {
    let mut c = fixture();
    c.prior.receipt = Some(Receipt {
        actor: c.actor.clone(),
        intent: c.intent.clone(),
        confirmed: vec![Step::Finalize],
        uncertain: None,
    });
    assert_eq!(c.run(100).next, Next::ReadBack);
}
