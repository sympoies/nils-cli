//! Observe and prepare repeat the native gates on the same locked launch.
use super::*;
use crate::coordination::handover::{Identity, participant::*};
use pretty_assertions::assert_eq;

const H: &str = "01940000-0000-7000-8000-000000000001";
const K: &str = "01940000-0000-7000-8000-000000000002";
const E: &str = "01940000-0000-7000-8000-000000000003";

fn endpoint(source: bool) -> Fixture {
    let f = Fixture::new();
    f.resume().unwrap();
    if source {
        f.exit();
    }
    let mut record = f.record();
    record.role = Some("domain-coordinator".into());
    record.lineage =
        Some(crate::lineage::LineageSeed::root(&machine(&f), "operator", "cli").finalize());
    write_session_record(&f.context, &record).unwrap();
    f
}

fn machine(f: &Fixture) -> String {
    crate::board::machine_identity(None, &f.context)
}

fn operation(f: &Fixture, source: bool) -> Operation {
    let local = Identity {
        machine: machine(f),
        session_id: ID.into(),
        session_created_at: f.record().created_at,
        session_incarnation: f.record_position().0,
    };
    let peer = Identity {
        machine: "peer".into(),
        session_id: "other".into(),
        ..local.clone()
    };
    let caller = Identity {
        machine: "origin".into(),
        session_id: "caller".into(),
        ..peer.clone()
    };
    let (source, destination) = if source { (local, peer) } else { (peer, local) };
    Operation {
        owner: "principal".into(),
        handover_id: H.into(),
        request_id: K.into(),
        effect_id: E.into(),
        caller,
        source,
        destination,
        digest: "a".repeat(64),
        child: None,
        row: None,
    }
}

fn host(f: &Fixture) -> Participant<'_> {
    Participant::fixture(&f.context, &f.tmux, machine(f))
}

fn code<T>(result: Result<T, CliError>) -> Option<String> {
    result.err().map(|e| e.code().to_string())
}

#[test]
fn handover_checks_both_roots_at_both_steps() {
    for source in [true, false] {
        let f = endpoint(source);
        let op = operation(&f, source);
        let p = host(&f);
        let before = f.record();
        let registry = f.registry();
        let evidence = f.evidence();
        let observed = p.observe(&op, None).unwrap();
        for (fault, expected) in [
            ("role", "handover-role-invalid"),
            ("parent", "role-requires-root"),
            ("gap", "handover-evidence-unavailable"),
            ("pending", "handover-evidence-unavailable"),
            ("unavailable", "handover-evidence-unavailable"),
            ("mismatch", "handover-evidence-unavailable"),
            ("missing", "handover-evidence-unavailable"),
            ("generation", "handover-evidence-unavailable"),
        ] {
            let mut record = before.clone();
            match fault {
                "role" => record.role = Some("worker".into()),
                "parent" => {
                    record.lineage.as_mut().unwrap().parent = Some(crate::lineage::SessionRef {
                        machine: "peer".into(),
                        session_id: "child".into(),
                        session_created_at: before.created_at.clone(),
                        session_incarnation: None,
                    })
                }
                "gap" => f.edit_evidence(|v| v["gap"] = json!(true)),
                "pending" => f.edit_evidence(|v| v["attempts"][0]["settlement"] = Value::Null),
                "unavailable" => {
                    f.edit_broker(|b| b["state"] = json!(if source { "ready" } else { "stopped" }))
                }
                "mismatch" => f.edit_broker(|b| b["incarnation"] = json!("different")),
                "missing" => {}
                "generation" => record.runtime.as_mut().unwrap().generation += 1,
                _ => unreachable!(),
            }
            if fault == "missing" {
                let mut locked = crate::coordination::lock_registry(&f.context).unwrap();
                let mut missing = registry.clone();
                missing["brokers"].as_object_mut().unwrap().remove(ID);
                locked.registry = serde_json::from_value(missing).unwrap();
                locked.save().unwrap();
            }
            write_session_record(&f.context, &record).unwrap();
            assert_eq!(
                code(p.observe(&op, None)).as_deref(),
                Some(expected),
                "{fault}"
            );
            assert_eq!(
                code(p.prepare(&op, &observed, None)).as_deref(),
                Some(expected),
                "{fault}"
            );
            assert_eq!(p.inspect(&op).unwrap(), State::Absent);
            assert!(
                !f.context.state_dir.join("handover-index.json").exists()
                    && !f.context.state_dir.join("handover.json").exists()
            );
            write_session_record(&f.context, &before).unwrap();
            f.edit_evidence(|v| *v = evidence.clone());
            let mut locked = crate::coordination::lock_registry(&f.context).unwrap();
            locked.registry = serde_json::from_value(registry.clone()).unwrap();
            locked.save().unwrap();
        }
    }
}

#[test]
fn handover_decisions_survive_restart_and_exclude_late_prepares() {
    for decision in [State::Aborted, State::Committed] {
        let f = endpoint(true);
        let op = operation(&f, true);
        let observed = host(&f).observe(&op, None).unwrap();
        for _ in 0..2 {
            assert_eq!(
                host(&f).prepare(&op, &observed, None).unwrap(),
                State::Prepared
            );
            assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
            assert_eq!(
                code(f.resume()).as_deref(),
                Some("handover-reconcile-required")
            );
        }
        let mut stale = op.clone();
        stale.digest = "b".repeat(64);
        assert_eq!(
            code(host(&f).decide(&stale, State::Aborted)).as_deref(),
            Some("handover-binding-conflict")
        );
        assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
        let path = f.context.state_dir.join("handover-pairs").join(H);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for _ in 0..2 {
            assert_eq!(host(&f).decide(&op, decision).unwrap(), decision);
            assert_eq!(host(&f).inspect(&op).unwrap(), decision);
        }
        let other = if decision == State::Aborted {
            State::Committed
        } else {
            State::Aborted
        };
        assert_eq!(
            code(host(&f).decide(&op, other)).as_deref(),
            Some("handover-binding-conflict")
        );
        let data = fs::read_to_string(path).unwrap();
        for private in [
            "private title",
            "private body",
            "capability",
            "credential",
            f.root.to_str().unwrap(),
        ] {
            assert!(!data.contains(private));
        }
        f.resume().unwrap();
        assert_eq!(
            f.attempt().get("handover_id").and_then(Value::as_str),
            (decision == State::Committed).then_some(H)
        );
    }
    let f = endpoint(true);
    let op = operation(&f, true);
    let observed = host(&f).observe(&op, None).unwrap();
    host(&f).decide(&op, State::Aborted).unwrap();
    assert_eq!(
        host(&f).prepare(&op, &observed, None).unwrap(),
        State::Aborted
    );
    f.resume().unwrap();
    assert!(f.attempt().get("handover_id").is_none());
}

#[test]
fn handover_resume_never_discards_a_required_attempt() {
    for nth in [1, 2] {
        let f = endpoint(true);
        let op = operation(&f, true);
        let observed = host(&f).observe(&op, None).unwrap();
        host(&f).prepare(&op, &observed, None).unwrap();
        host(&f).decide(&op, State::Committed).unwrap();
        let before = f.record_position();
        let launches = fs::read(f.root.join("panes")).unwrap();
        fail_save_on_nth_call(nth);
        assert_eq!(
            code(f.resume()).as_deref(),
            Some("resume-evidence-unavailable")
        );
        assert_eq!(f.record_position(), before);
        assert!(f.evidence_path().exists());
        assert_eq!(fs::read(f.root.join("panes")).unwrap(), launches);
    }
}

#[test]
fn handover_cannot_reseed_missing_launch_evidence_after_binding() {
    let f = endpoint(true);
    let op = operation(&f, true);
    let p = host(&f);
    let observed = p.observe(&op, None).unwrap();
    p.prepare(&op, &observed, None).unwrap();
    p.decide(&op, State::Committed).unwrap();
    let before = f.record_position();
    let launches = fs::read(f.root.join("panes")).unwrap();
    fs::rename(f.evidence_path(), f.root.join("missing-ledger")).unwrap();
    assert_eq!(
        code(f.resume()).as_deref(),
        Some("resume-evidence-unavailable")
    );
    assert_eq!(f.record_position(), before);
    assert!(!f.evidence_path().exists());
    assert_eq!(fs::read(f.root.join("panes")).unwrap(), launches);
    let error = p.observe(&op, None).unwrap_err();
    assert_eq!(error.details().unwrap()["cause"], "missing-evidence");
    assert_eq!(p.inspect(&op).unwrap(), State::Committed);
}

#[test]
fn handover_prepared_and_committed_fences_have_distinct_lifetimes() {
    for source in [true, false] {
        let f = endpoint(source);
        let op = operation(&f, source);
        let observed = host(&f).observe(&op, None).unwrap();
        host(&f).prepare(&op, &observed, None).unwrap();
        let mut conflict = op.clone();
        conflict.handover_id = uuid::Uuid::now_v7().to_string();
        conflict.request_id = uuid::Uuid::now_v7().to_string();
        conflict.effect_id = uuid::Uuid::now_v7().to_string();
        for state in [State::Prepared, State::Committed] {
            let p = host(&f);
            assert_eq!(p.inspect(&op).unwrap(), state);
            let current = f.record();
            let denied = Some("handover-reconcile-required");
            assert_eq!(
                code(crate::auto_resume::set_enabled(
                    &f.context,
                    ID,
                    true,
                    &current.updated_at
                ))
                .as_deref(),
                denied
            );
            assert_eq!(
                code(crate::display_metadata::update(
                    &f.context,
                    ID,
                    crate::display_metadata::Update {
                        expected_session_created_at: current.created_at.clone(),
                        expected_revision: 0,
                        role: Some("worker".into()),
                        title_mode: None,
                    }
                ))
                .as_deref(),
                denied
            );
            assert_eq!(
                code(crate::auth_incident::recovery::tick(
                    &f.context, &current, &f.tmux, 0
                ))
                .as_deref(),
                denied
            );
            assert_eq!(
                code(crate::auth_incident::failover::tick(
                    &f.context, &current, &f.tmux, 0
                ))
                .as_deref(),
                denied
            );
            let usage = crate::auto_resume::UsageSnapshot {
                authoritative: true,
                has_exhausted_windows: false,
                exhausted_reset_epochs: vec![],
                soonest_reset_epoch: None,
            };
            assert_eq!(
                code(crate::auto_resume::tick(
                    &f.context,
                    ID,
                    0,
                    &usage,
                    |_, _| panic!("reserved launch")
                ))
                .as_deref(),
                denied
            );
            assert_eq!(
                code(crate::auto_resume::rearm_usage_exhaustion_for_runtime(
                    &f.context,
                    ID,
                    &f.record_position().0,
                    "turn".into(),
                    1,
                    &current.updated_at
                ))
                .as_deref(),
                denied
            );
            assert_eq!(
                code(crate::coordination::advisory::try_owner_recovery(
                    &f.context, ID
                ))
                .as_deref(),
                denied
            );
            let mut changed = current.clone();
            changed.lineage.as_mut().unwrap().parent = Some(crate::lineage::SessionRef {
                machine: "peer".into(),
                session_id: "other".into(),
                session_created_at: current.created_at.clone(),
                session_incarnation: None,
            });
            let _lock = crate::acquire_session_record_lock(&f.context, ID).unwrap();
            assert_eq!(
                code(write_session_record(&f.context, &changed)).as_deref(),
                denied
            );
            assert_eq!(
                code(crate::write_session_document(&f.context, &changed)).as_deref(),
                denied
            );
            drop(_lock);
            assert_eq!(f.record().lineage, current.lineage);
            assert_eq!(f.record().role, current.role);
            assert!(p.observe(&conflict, None).is_err());
            if state == State::Prepared {
                p.decide(&op, State::Committed).unwrap();
            }
        }
    }
}

#[test]
fn handover_cannot_bind_over_a_writer_that_won_first() {
    for source in [true, false] {
        let f = endpoint(source);
        let op = operation(&f, source);
        let p = host(&f);
        let observed = p.observe(&op, None).unwrap();
        crate::auto_resume::set_enabled(&f.context, ID, true, &f.record().updated_at).unwrap();
        assert_eq!(
            code(p.prepare(&op, &observed, None)).as_deref(),
            Some("handover-order-invalid")
        );
        assert_eq!(p.inspect(&op).unwrap(), State::Absent);
        crate::auto_resume::set_enabled(&f.context, ID, false, &f.record().updated_at).unwrap();
        let mut record = f.record();
        record.extra.insert("display_revision".into(), json!(2));
        write_session_record(&f.context, &record).unwrap();
        assert_eq!(
            code(p.prepare(&op, &observed, None)).as_deref(),
            Some("lifecycle-changed")
        );
        assert_eq!(p.inspect(&op).unwrap(), State::Absent);
    }
}
#[test]
fn handover_pending_effect_protects_an_exact_unread_row() {
    let f = endpoint(true);
    let mut op = operation(&f, true);
    f.unread("row", &op.source.session_incarnation);
    op.row = Some(Row {
        source_message_id: "row".into(),
        source_revision: 1,
    });
    let p = host(&f);
    let observed = p.observe(&op, None).unwrap();
    p.prepare(&op, &observed, None).unwrap();
    let mut locked = crate::coordination::lock_registry(&f.context).unwrap();
    let mut json = serde_json::to_value(&locked.registry).unwrap();
    json["messages"][0]["revision"] = json!(2);
    locked.registry = serde_json::from_value(json).unwrap();
    assert_eq!(
        code(locked.save()).as_deref(),
        Some("handover-reconcile-required")
    );
    assert_eq!(f.message("row")["revision"], 1);
    drop(locked);
    p.decide(&op, State::Aborted).unwrap();
    assert_eq!(f.message("row")["state"], "unread");
}

#[test]
fn handover_prepared_state_blocks_delete_and_account_writers_after_restart() {
    for source in [true, false] {
        let f = endpoint(source);
        let op = operation(&f, source);
        let observed = host(&f).observe(&op, None).unwrap();
        host(&f).prepare(&op, &observed, None).unwrap();
        let context = CliContext {
            state_dir: f.context.state_dir.clone(),
            host: None,
        };
        let original = f.record_position();
        let denied = Some("handover-reconcile-required");
        assert_eq!(
            code(crate::delete_session(&context, ID, f.tmux.clone())).as_deref(),
            denied
        );
        assert_eq!(
            code(crate::session_account::claude_idle::apply_queued(
                &context, ID, &f.tmux
            ))
            .as_deref(),
            denied
        );
        assert_eq!(
            code(crate::codex_account::begin_next_apply(
                &context,
                ID,
                &original.0
            ))
            .as_deref(),
            denied
        );
        assert_eq!(f.record_position(), original);
        assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
    }
}

#[test]
fn handover_reservation_serializes_with_enable_and_parent_publication() {
    for parent in [false, true] {
        let f = endpoint(true);
        let op = operation(&f, true);
        let p = host(&f);
        let observed = p.observe(&op, None).unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                barrier.wait();
                if parent {
                    let _lock = crate::acquire_session_record_lock(&f.context, ID).unwrap();
                    let mut record = f.record();
                    record.lineage.as_mut().unwrap().parent = Some(crate::lineage::SessionRef {
                        machine: "peer".into(),
                        session_id: "other".into(),
                        session_created_at: record.created_at.clone(),
                        session_incarnation: None,
                    });
                    write_session_record(&f.context, &record)
                } else {
                    crate::auto_resume::set_enabled(&f.context, ID, true, &f.record().updated_at)
                        .map(drop)
                }
            });
            barrier.wait();
            let prepared = p.prepare(&op, &observed, None);
            let write = writer.join().unwrap();
            if write.is_ok() {
                assert_eq!(
                    code(prepared).as_deref(),
                    Some(if parent {
                        "role-requires-root"
                    } else {
                        "handover-order-invalid"
                    })
                );
                assert_eq!(p.inspect(&op).unwrap(), State::Absent);
            } else {
                assert_eq!(code(write).as_deref(), Some("handover-reconcile-required"));
                assert_eq!(prepared.unwrap(), State::Prepared);
            }
        });
    }
}
#[test]
fn handover_revalidates_the_successor_chain_from_the_first_binding() {
    let f = endpoint(false);
    let op = operation(&f, false);
    let p = host(&f);
    let observed = p.observe(&op, None).unwrap();
    p.prepare(&op, &observed, None).unwrap();
    p.decide(&op, State::Committed).unwrap();
    f.exit();
    f.resume().unwrap();
    let mut next = operation(&f, false);
    next.source = op.source.clone();
    next.caller = op.caller.clone();
    next.request_id = uuid::Uuid::now_v7().to_string();
    next.effect_id = uuid::Uuid::now_v7().to_string();
    next.digest = "b".repeat(64);
    let observed = p.observe(&next, None).unwrap();
    assert_eq!(observed.successor_resumes.as_ref().unwrap().len(), 1);
    f.edit_evidence(|v| {
        v["attempts"].as_array_mut().unwrap().pop();
    });
    assert_eq!(
        code(p.prepare(&next, &observed, None)).as_deref(),
        Some("session-incarnation-conflict")
    );
    assert_eq!(p.inspect(&next).unwrap(), State::Absent);
    assert_eq!(p.inspect(&op).unwrap(), State::Committed);
}

#[test]
fn handover_lost_replies_are_recovered_at_the_atomic_publication() {
    for state in [State::Prepared, State::Committed, State::Aborted] {
        for published in [false, true] {
            let f = endpoint(true);
            let op = operation(&f, true);
            let p = host(&f);
            let observed = p.observe(&op, None).unwrap();
            let prior = if state == State::Prepared {
                State::Absent
            } else {
                p.prepare(&op, &observed, None).unwrap()
            };
            let apply = || {
                if state == State::Prepared {
                    p.prepare(&op, &observed, None)
                } else {
                    p.decide(&op, state)
                }
            };
            interrupt_publication(published);
            assert!(apply().is_err());
            assert_eq!(
                host(&f).inspect(&op).unwrap(),
                if published { state } else { prior }
            );
            assert_eq!(apply().unwrap(), state);
            assert_eq!(host(&f).inspect(&op).unwrap(), state);
        }
    }
}

#[test]
fn handover_restarted_boot_worker_cannot_consume_shutdown_intent() {
    for source in [true, false] {
        let f = endpoint(source);
        let op = operation(&f, source);
        let observed = host(&f).observe(&op, None).unwrap();
        host(&f).prepare(&op, &observed, None).unwrap();
        let mut record = f.record();
        let mark = json!({"shutdown_boot_id":"previous","marked_at_epoch":1});
        record.extra.insert("boot_recovery".into(), mark.clone());
        write_session_record(&f.context, &record).unwrap();
        crate::runtime_environment::boot_recovery::recover(
            &f.context,
            &f.tmux,
            Some(vec![ID.into()]),
        )
        .unwrap();
        assert_eq!(f.record().extra["boot_recovery"], mark);
        assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
    }
}

#[test]
fn handover_abort_of_a_row_does_not_release_an_already_bound_pair() {
    let f = endpoint(true);
    let p = host(&f);
    let mut op = operation(&f, true);
    let observed = p.observe(&op, None).unwrap();
    p.prepare(&op, &observed, None).unwrap();
    p.decide(&op, State::Committed).unwrap();
    op.request_id = uuid::Uuid::now_v7().to_string();
    op.effect_id = uuid::Uuid::now_v7().to_string();
    f.unread("row", &op.source.session_incarnation);
    let observed = p.observe(&op, None).unwrap();
    let mut selected = op.clone();
    selected.row = Some(Row {
        source_message_id: "row".into(),
        source_revision: 1,
    });
    assert_eq!(
        p.prepare(&selected, &observed, None).unwrap(),
        State::Prepared
    );
    assert_eq!(p.decide(&op, State::Aborted).unwrap(), State::Aborted);
    assert_eq!(
        binding(&f.context.state_dir, ID).unwrap().as_deref(),
        Some(H)
    );
    assert_eq!(f.message("row")["state"], "unread");
}
mod maintenance;
mod storage;
