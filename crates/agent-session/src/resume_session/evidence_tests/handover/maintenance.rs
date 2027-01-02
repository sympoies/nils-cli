//! Registry maintenance may proceed beside an in-doubt participant.
use super::*;
use crate::coordination::{
    lock_registry, lock_registry_for_lifecycle, lock_registry_observational,
};
use pretty_assertions::assert_eq;

fn arrange(f: &Fixture) -> Operation {
    let mut op = operation(f, true);
    f.unread("reserved", &op.source.session_incarnation);
    f.unread("independent", &op.source.session_incarnation);
    op.row = Some(Row {
        source_message_id: "reserved".into(),
        source_revision: 1,
    });
    let p = host(f);
    let first = p.observe(&op, None).unwrap();
    p.prepare(&op, &first, None).unwrap();
    op
}

#[test]
fn handover_retention_skips_only_the_prepared_row() {
    for lifecycle in [false, true] {
        let f = endpoint(true);
        let op = arrange(&f);
        // Advance both rows past expiry without sleeping or changing the
        // revision being tested. This is the last pre-maintenance snapshot.
        {
            let mut locked = lock_registry_observational(&f.context).unwrap();
            let mut doc = serde_json::to_value(&locked.registry).unwrap();
            for m in doc["messages"].as_array_mut().unwrap() {
                m["expires_at_epoch"] = json!(1);
                m["expires_at"] = json!("1970-01-01T00:00:01Z");
            }
            locked.registry = serde_json::from_value(doc).unwrap();
            locked.save().unwrap();
        }
        let before = f.message("reserved");
        let locked = if lifecycle {
            lock_registry_for_lifecycle(&f.context)
        } else {
            lock_registry(&f.context)
        };
        assert_eq!(locked.as_ref().err().map(CliError::code), None);
        let mut locked = locked.unwrap();
        crate::coordination::clean_expired(&mut locked.registry, crate::coordination::now_epoch());
        locked.save().unwrap();
        drop(locked);
        assert_eq!(f.message("independent")["state"], "expired");
        assert_eq!(f.message("reserved"), before);
        host(&f).decide(&op, State::Aborted).unwrap();
        drop(lock_registry(&f.context).unwrap());
        assert_eq!(f.message("reserved")["state"], "expired");
        assert_eq!(f.message("reserved")["revision"], 2);
    }
}

#[test]
fn handover_old_broker_survives_directory_loss_and_unrelated_writes() {
    for commit in [false, true] {
        let f = endpoint(true);
        let op = arrange(&f);
        if commit {
            host(&f).decide(&op, State::Committed).unwrap();
        }
        f.edit_broker(|b| b["heartbeat_epoch"] = json!(1));
        let broker = f.registry()["brokers"][ID].clone();
        fs::rename(crate::session_dir(&f.context, ID), f.root.join("offline")).unwrap();
        let result = lock_registry_for_lifecycle(&f.context);
        assert_eq!(result.as_ref().err().map(CliError::code), None);
        result.unwrap().save().unwrap();
        assert_eq!(f.registry()["brokers"][ID], broker);
        if !commit {
            host(&f).decide(&op, State::Aborted).unwrap();
            drop(lock_registry(&f.context).unwrap());
            assert!(f.registry()["brokers"].get(ID).is_none());
        }
    }
}

#[test]
fn handover_replay_must_sync_before_acknowledgement() {
    for state in [State::Prepared, State::Committed, State::Aborted] {
        let f = endpoint(true);
        let op = operation(&f, true);
        let p = host(&f);
        let observed = p.observe(&op, None).unwrap();
        p.prepare(&op, &observed, None).unwrap();
        if state != State::Prepared {
            p.decide(&op, state).unwrap();
        }
        let retry = || {
            if state == State::Prepared {
                p.prepare(&op, &observed, None)
            } else {
                p.decide(&op, state)
            }
        };
        interrupt_publication(true);
        assert_eq!(
            code(retry()).as_deref(),
            Some("handover-reconcile-required")
        );
        assert_eq!(retry().unwrap(), state);
        assert_eq!(p.inspect(&op).unwrap(), state);
    }
}

#[test]
fn handover_alert_is_delivered_while_automatic_recovery_is_fenced() {
    use crate::auth_incident::{self, AuthSource, TerminalObservation};
    for commit in [false, true] {
        let mut f = endpoint(false);
        // The spool refuses symlinked ancestors, including a temporary
        // directory reached through a system symlink on macOS.
        f.context.state_dir = fs::canonicalize(&f.context.state_dir).unwrap();
        let op = operation(&f, false);
        let p = host(&f);
        let observed = p.observe(&op, None).unwrap();
        p.prepare(&op, &observed, None).unwrap();
        if commit {
            p.decide(&op, State::Committed).unwrap();
        }
        let record = f.record();
        auth_incident::observe(
            &f.context,
            &record,
            "event",
            AuthSource::ClaudeStopFailure,
            crate::activity::Confidence::Authoritative,
            &jiff::Timestamp::now().to_string(),
        )
        .unwrap();
        for _ in 0..2 {
            let result = auth_incident::tick(
                &f.context,
                &record,
                &f.tmux,
                &machine(&f),
                &mut TerminalObservation::Absent,
            );
            assert_eq!(code(result), None);
        }
        let result = nils_common::observation::read_recent(&f.context.state_dir, 0);
        assert_eq!(result.as_ref().err(), None);
        let alerts = result.unwrap();
        assert_eq!(
            alerts
                .iter()
                .filter(|e| e.stage == "auth-incident" && e.code == "auth-owner-unavailable")
                .count(),
            1
        );
        assert!(auth_incident::handover_idle(&f.context, &record).unwrap());
        assert_eq!(f.record_position().0, op.destination.session_incarnation);
    }
}

#[test]
fn handover_missing_proof_does_not_block_an_unrelated_expiry() {
    for missing in ["broker", "row"] {
        let f = endpoint(true);
        let op = arrange(&f);
        let path = f.context.state_dir.join("coordination/registry.json");
        {
            let _lock = lock_registry_observational(&f.context).unwrap();
            let mut damaged = f.registry();
            if missing == "broker" {
                damaged["brokers"].as_object_mut().unwrap().remove(ID);
            } else {
                damaged["messages"].as_array_mut().unwrap().remove(0);
            }
            let independent = damaged["messages"]
                .as_array_mut()
                .unwrap()
                .last_mut()
                .unwrap();
            independent["expires_at_epoch"] = json!(1);
            nils_common::fs::write_atomic(&path, &serde_json::to_vec(&damaged).unwrap(), 0o600)
                .unwrap();
        }
        let lock = lock_registry(&f.context);
        assert_eq!(lock.as_ref().err().map(CliError::code), None);
        drop(lock);
        assert_eq!(f.message("independent")["state"], "expired");
        assert!(host(&f).observe(&op, None).is_err());
        assert_eq!(host(&f).inspect(&op).unwrap(), State::Prepared);
        assert_eq!(
            code(f.resume()).as_deref(),
            Some("handover-reconcile-required")
        );
    }
}

#[test]
fn handover_registry_compaction_preserves_only_reserved_links() {
    for commit in [false, true] {
        let f = endpoint(true);
        let op = arrange(&f);
        if commit {
            host(&f).decide(&op, State::Committed).unwrap();
        }
        {
            let mut locked = lock_registry_observational(&f.context).unwrap();
            let mut doc = serde_json::to_value(&locked.registry).unwrap();
            doc["brokers"]["independent"] = doc["brokers"][ID].clone();
            doc["brokers"]["independent"]["session_id"] = json!("independent");
            locked.registry = serde_json::from_value(doc).unwrap();
            locked.save().unwrap();
        }
        let mut locked = lock_registry(&f.context).unwrap();
        let before = f.registry()["brokers"][ID]["resume_evidence"].clone();
        assert!(before.is_object());
        assert!(crate::coordination::resume_link::compact_for_test(
            &mut locked.registry
        ));
        let after = serde_json::to_value(&locked.registry).unwrap();
        assert_eq!(after["brokers"][ID]["resume_evidence"], before);
        assert!(
            after["brokers"]["independent"]
                .get("resume_evidence")
                .is_none()
        );
        locked.save().unwrap();
    }
}
