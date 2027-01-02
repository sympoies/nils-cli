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
    fn set_action(&mut self, action: Action) {
        self.facts.action = action.clone();
        self.intent.action = action;
        self.policy.intent = self.intent.clone();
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
    assert_eq!(first.decision_id, c.run(102).decision_id);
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
    c.set_action(Action::Resume {
        conversation_id: "thread".into(),
    });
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
    c.sample(Field::WeeklyQuota).retry_at = Some(130);
    let stale = c.run(116);
    assert_eq!(stale.evidence[0].missing, Some(Missing::Stale));
    assert_eq!(stale.retry_at, None);
    c.sample(Field::WeeklyQuota).observed_at = 117;
    let invalid = c.run(116);
    assert_eq!(invalid.evidence[0].missing, Some(Missing::Invalid));
    assert_eq!(invalid.retry_at, None);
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
    let uncertain = c.run(100);
    assert_eq!(uncertain.outcome, Outcome::Reconcile);
    assert_eq!(uncertain.next, Next::ReadBack);
    c.prior.candidate = Some(uncertain.decision_id.clone());
    assert_eq!(c.run(101).next, Next::ReadBack);
    assert_eq!(c.run(101).decision_id, uncertain.decision_id);
    c.prior.candidate = None;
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

fn assignment_fixture() -> Case {
    let mut c = fixture();
    c.set_action(Action::Assign {
        repository: "owner/project".into(),
        number: 7,
        head: "a".repeat(40),
        generation: 3,
        reviewer: session("reviewer"),
    });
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
    c
}

#[test]
fn assignment_checks_the_observed_head_and_generation_before_eligibility() {
    let mut c = assignment_fixture();
    let eligible = c.run(100);
    assert_eq!(eligible.next, Next::Execute(Step::Assign));
    assert_eq!(
        eligible.expected_versions.sources,
        vec![(Field::AssignmentGeneration, Revision(2))]
    );
    c.sample(Field::AssignmentGeneration).value = Some(2);
    assert_eq!(c.run(100).outcome, Outcome::Denied);
    c.sample(Field::AssignmentGeneration).value = Some(3);
    let Action::Assign { head, .. } = &mut c.facts.action else {
        unreachable!();
    };
    *head = "b".repeat(40);
    assert_mismatch_reported(&c.run(100));
    c.facts
        .samples
        .remove(&(c.intent.target.clone(), Field::AssignmentGeneration));
    assert_mismatch_reported(&c.run(100));
}

#[test]
fn mismatched_policy_intent_reports_observed_and_requested_values() {
    let mut c = assignment_fixture();
    c.policy.intent.reason_code = "other-reason".into();
    assert_mismatch_reported(&c.run(100));
}

fn assert_mismatch_reported(decision: &Decision) {
    assert_eq!(decision.outcome, Outcome::Denied);
    assert_eq!(decision.next, Next::ResolveBlocker);
    let reason = &decision.reasons[0];
    assert!(matches!(reason.code, ReasonCode::Identity));
    assert!(
        matches!(
            (&reason.actual, &reason.required),
            (Some(Value::Digest(actual)), Some(Value::Digest(required))) if actual != required
        ),
        "expected distinct comparison digests, got actual={:?}, required={:?}",
        reason.actual,
        reason.required
    );
}

#[test]
fn assignment_rejects_an_incomplete_reviewer_identity() {
    let mut c = assignment_fixture();
    let mut action = c.intent.action.clone();
    let Action::Assign { reviewer, .. } = &mut action else {
        unreachable!();
    };
    reviewer.incarnation.clear();
    c.set_action(action);
    assert_identity_denied(&c.run(100));
}

#[test]
fn transfer_rejects_an_incomplete_successor_identity() {
    let mut c = fixture();
    c.policy.steps = vec![Stage {
        step: Step::Transfer,
        checks: BTreeMap::from([(Field::Unread, Rule::Equals(0))]),
    }];
    let mut successor = session("successor");
    c.set_action(Action::Transfer {
        successor: successor.clone(),
        work_id: "work".into(),
    });
    assert_eq!(c.run(100).next, Next::Execute(Step::Transfer));
    successor.incarnation.clear();
    c.set_action(Action::Transfer {
        successor,
        work_id: "work".into(),
    });
    assert_identity_denied(&c.run(100));
}

fn assert_identity_denied(decision: &Decision) {
    assert_eq!(decision.outcome, Outcome::Denied);
    assert_eq!(decision.next, Next::ResolveBlocker);
    assert!(matches!(decision.reasons[0].code, ReasonCode::Identity));
}

#[test]
fn reused_request_id_with_changed_action_parameters_conflicts_before_evidence() {
    let mut c = assignment_fixture();
    c.prior.receipt = Some(Receipt {
        actor: c.actor.clone(),
        intent: c.intent.clone(),
        confirmed: vec![],
        uncertain: None,
    });
    let mut action = c.intent.action.clone();
    let Action::Assign { head, .. } = &mut action else {
        unreachable!();
    };
    *head = "b".repeat(40);
    c.set_action(action);
    c.facts.samples.clear();
    let decision = c.run(100);
    assert_eq!(decision.outcome, Outcome::Denied);
    assert!(matches!(
        decision.reasons[0].code,
        ReasonCode::RequestConflict
    ));
    assert!(decision.evidence.is_empty());
}

#[test]
fn known_blocker_precedes_missing_evidence_and_preserves_provenance() {
    let mut c = fixture();
    c.facts
        .samples
        .remove(&(c.intent.target.clone(), Field::Unread));
    let decision = c.run(99);
    assert_eq!(decision.outcome, Outcome::Denied);
    assert!(matches!(decision.reasons[0].code, ReasonCode::Blocked));
    assert!(matches!(decision.reasons[1].code, ReasonCode::Missing));
    assert_eq!(decision.reasons[0].actual, Some(Value::Quantity(50)));
    assert_eq!(decision.reasons[0].required, Some(Value::Quantity(49)));
    let output = serde_json::to_value(decision).unwrap();
    assert_eq!(
        output["evidence"],
        serde_json::json!([
            {
                "field": "Unread", "value": null, "unit": "Messages", "missing": "Absent",
                "source": null, "revision": null, "observed_at": null, "retry_at": null,
                "exempt": false
            },
            {
                "field": "LastProgress", "value": 50, "unit": "UnixSeconds", "missing": null,
                "source": "native", "revision": 2, "observed_at": 95, "retry_at": null,
                "exempt": false
            }
        ])
    );
    assert_eq!(
        output["expected_versions"],
        serde_json::json!({"policy": 3, "sources": [["LastProgress", 2]]})
    );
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

mod handoff {
    use nils_common::lifecycle::*;
    use pretty_assertions::assert_eq;

    fn digest(c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }

    #[test]
    fn ledger_identities_are_digest_only_and_cannot_stand_in_for_session_proofs() {
        for bad in ["session", "sha256:", &digest('x')] {
            assert!(HandoffIdentity::new(bad).is_none());
        }
        let id = HandoffIdentity::new(&digest('1')).unwrap();
        let value = serde_json::to_value(id).unwrap();
        for field in ["machine", "incarnation"] {
            assert_eq!(value.get(field), Some(&serde_json::Value::Null));
            assert_eq!(value[format!("{field}_missing")], "Absent");
        }
    }

    type Plan = Policy<HandoffIdentity, HandoffAction>;

    fn plan(operation: HandoffOperation) -> Plan {
        let coordinator = HandoffIdentity::new(&digest('1')).unwrap();
        let reviewer = HandoffIdentity::new(&digest('2')).unwrap();
        let step = operation.step();
        let actor = if step == Step::Surrender {
            &reviewer
        } else {
            &coordinator
        };
        let intent = Intent {
            action: HandoffAction {
                operation,
                repository: "owner/project".into(),
                number: 7,
                head: "a".repeat(40),
                predecessor: Some(digest('3')),
                coordinator: coordinator.clone(),
                reviewer: reviewer.clone(),
            },
            request_id: digest('4'),
            target: reviewer.clone(),
            mode: Mode::Manual,
            reason_code: "review".into(),
        };
        let fields = [(Field::AssignmentGeneration, 2), (Field::LedgerRevision, 9)];
        Policy {
            actor: actor.clone(),
            intent: intent.clone(),
            revision: Revision(1),
            max_age_seconds: 10,
            exceptions: vec![],
            steps: vec![Stage {
                step,
                checks: fields.map(|(f, n)| (f, Rule::Equals(n))).into(),
            }],
        }
    }

    fn observations(policy: &Plan) -> Facts<HandoffIdentity, HandoffAction> {
        let intent = &policy.intent;
        Facts {
            target: intent.target.clone(),
            action: intent.action.clone(),
            samples: [Field::AssignmentGeneration, Field::LedgerRevision]
                .map(|field| {
                    let value = match policy.steps[0].checks.get(&field) {
                        Some(Rule::Equals(n)) => *n,
                        _ => 1,
                    };
                    (
                        (intent.target.clone(), field),
                        Sample {
                            value: Some(value),
                            source: "ledger".into(),
                            revision: Revision(9),
                            observed_at: 100,
                            missing: None,
                            retry_at: None,
                        },
                    )
                })
                .into(),
        }
    }

    fn outcome(policy: &Plan) -> Outcome {
        decide(
            &policy.intent,
            &policy.actor,
            &observations(policy),
            policy,
            &Prior::default(),
            100,
        )
        .outcome
    }

    #[test]
    fn only_assignment_can_start_an_empty_ledger() {
        for operation in [
            HandoffOperation::Assign,
            HandoffOperation::Surrender,
            HandoffOperation::Recover,
        ] {
            let mut policy = plan(operation);
            policy.intent.action.predecessor = None;
            for rule in policy.steps[0].checks.values_mut() {
                *rule = Rule::Equals(0);
            }
            let expected = if operation == HandoffOperation::Assign {
                Outcome::Eligible
            } else {
                Outcome::Denied
            };
            assert_eq!(outcome(&policy), expected);
            policy.intent.action.predecessor = Some(digest('3'));
            assert_eq!(outcome(&policy), Outcome::Denied);
            policy.steps[0]
                .checks
                .insert(Field::LedgerRevision, Rule::Equals(1));
            assert_eq!(outcome(&policy), expected);
            policy.intent.action.predecessor = None;
            assert_eq!(outcome(&policy), Outcome::Denied);
        }
    }

    #[test]
    fn matching_policy_and_observations_cannot_bypass_handoff_rules() {
        for operation in [
            HandoffOperation::Assign,
            HandoffOperation::Surrender,
            HandoffOperation::Recover,
        ] {
            let original = plan(operation);
            assert_eq!(outcome(&original), Outcome::Eligible);
            let mut policy = original.clone();
            let action = &original.intent.action;
            policy.actor = if operation == HandoffOperation::Surrender {
                action.coordinator.clone()
            } else {
                action.reviewer.clone()
            };
            assert_eq!(outcome(&policy), Outcome::Denied);
            let mut policy = original.clone();
            policy.intent.target = action.coordinator.clone();
            assert_eq!(outcome(&policy), Outcome::Denied);
            let mut policy = original.clone();
            policy.intent.action.coordinator = action.reviewer.clone();
            policy.actor = action.reviewer.clone();
            assert_eq!(outcome(&policy), Outcome::Denied);
            let mut policy = original.clone();
            policy.intent.action.predecessor = Some("malformed".into());
            assert_eq!(outcome(&policy), Outcome::Denied);
            let mut policy = original.clone();
            policy.intent.request_id = "malformed".into();
            assert_eq!(outcome(&policy), Outcome::Denied);
            let mut policy = original.clone();
            policy.exceptions.push(Exception {
                actor: policy.actor.clone(),
                intent: policy.intent.clone(),
                step: operation.step(),
                field: Field::LedgerRevision,
                reason_code: "override".into(),
                expires_at: 101,
                used: false,
            });
            assert_eq!(outcome(&policy), Outcome::Denied);
            for field in [Field::AssignmentGeneration, Field::LedgerRevision] {
                let mut policy = original.clone();
                policy.steps[0].checks.remove(&field);
                assert_eq!(outcome(&policy), Outcome::Denied);
            }
        }
    }

    #[test]
    fn handoff_decisions_bind_operation_event_actor_and_independent_revisions() {
        for (operation, step) in [
            (HandoffOperation::Assign, Step::Assign),
            (HandoffOperation::Surrender, Step::Surrender),
            (HandoffOperation::Recover, Step::Recover),
        ] {
            let mut policy = plan(operation);
            let intent = policy.intent.clone();
            let reviewer = intent.target.clone();
            let actor = policy.actor.clone();
            let mut facts = observations(&policy);
            let mut prior = Prior::default();
            let run = |facts: &_, policy: &_, prior: &_| {
                decide(&intent, &actor, facts, policy, prior, 100)
            };
            let ready = run(&facts, &policy, &prior);
            assert_eq!(ready.next, Next::Execute(step));
            policy.steps[0].step = Step::Launch;
            assert_eq!(run(&facts, &policy, &prior).outcome, Outcome::Denied);
            policy.steps[0].step = step;
            let other = HandoffIdentity::new(&digest('5')).unwrap();
            let wrong_actor = decide(&intent, &other, &facts, &policy, &prior, 100);
            assert_eq!(wrong_actor.outcome, Outcome::Denied);
            for change in [
                "repository",
                "number",
                "head",
                "tip",
                "reviewer",
                "coordinator",
            ] {
                match change {
                    "repository" => facts.action.repository = "other/project".into(),
                    "number" => facts.action.number += 1,
                    "head" => facts.action.head = "b".repeat(40),
                    "tip" => facts.action.predecessor = Some(digest('5')),
                    "reviewer" => facts.action.reviewer = other.clone(),
                    _ => facts.action.coordinator = other.clone(),
                }
                assert_eq!(run(&facts, &policy, &prior).outcome, Outcome::Denied);
                facts.action = intent.action.clone();
            }
            let generation = (reviewer.clone(), Field::AssignmentGeneration);
            facts.samples.get_mut(&generation).unwrap().value = Some(3);
            assert_eq!(run(&facts, &policy, &prior).outcome, Outcome::Denied);
            facts.samples.get_mut(&generation).unwrap().value = Some(2);
            let key = (reviewer.clone(), Field::LedgerRevision);
            facts.samples.get_mut(&key).unwrap().value = None;
            let missing = run(&facts, &policy, &prior);
            assert_eq!(missing.outcome, Outcome::EvidenceNeeded);
            assert_eq!(missing.evidence[1].missing, Some(Missing::Unknown));
            let sample = facts.samples.get_mut(&key).unwrap();
            sample.value = Some(9);
            sample.revision = Revision(10);
            prior.candidate = Some(ready.decision_id);
            assert_eq!(run(&facts, &policy, &prior).outcome, Outcome::Changed);
            facts.samples.get_mut(&key).unwrap().revision = Revision(9);
            policy.revision = Revision(2);
            assert_eq!(run(&facts, &policy, &prior).outcome, Outcome::Changed);
            prior.candidate = None;
            prior.receipt = Some(Receipt {
                actor: actor.clone(),
                intent: intent.clone(),
                confirmed: vec![],
                uncertain: Some(step),
            });
            assert_eq!(run(&facts, &policy, &prior).next, Next::ReadBack);
            let receipt = prior.receipt.as_mut().unwrap();
            receipt.uncertain = None;
            receipt.confirmed = vec![step];
            assert_eq!(run(&facts, &policy, &prior).outcome, Outcome::Complete);
            prior.receipt.as_mut().unwrap().intent.request_id = digest('6');
            assert_eq!(run(&facts, &policy, &prior).outcome, Outcome::Denied);
        }
    }
}
