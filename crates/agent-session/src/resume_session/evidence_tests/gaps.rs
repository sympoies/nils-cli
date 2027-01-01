//! Sessions and launches the evidence does not cover.
use super::*;
use crate::resume_session::evidence::{Boundary, crash_at};
use pretty_assertions::{assert_eq, assert_ne};

const OTHER_BOOT: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

/// One complete success starts the history of a session from before.
#[test]
fn only_a_recorded_success_closes_the_gap_of_an_older_session() {
    let fixture = Fixture::new();
    assert_eq!(fixture.check(), Err(NotProved::EvidenceMissing));

    for (fault, text) in [(FAIL_LAUNCH, NOT_CREATED), (BLOCK_BROKER_GATE, "")] {
        fixture.mark(fault, text);
        fixture.resume().unwrap_err();
        fixture.repair();
        assert_eq!(fixture.evidence()["gap"], true, "{fault}");
    }
    fixture.fail_restoration();
    fixture.mark(PRIOR_HEARTBEAT, &fixture.broker_position().0);
    fixture.resume().unwrap_err();
    assert_eq!(fixture.evidence()["gap"], true);
    fixture.repair();
    fixture.expire_heartbeat();

    fixture.resume().unwrap();
    assert_eq!(fixture.evidence()["gap"], false);
    let launch = fixture.record_position();
    assert_eq!(
        fixture.evidence()["history_from"]["session_incarnation"],
        launch.0.as_str()
    );
    assert!(fixture.check().is_ok());
}

/// An older release drops the registry link it does not know.
#[test]
fn a_registry_saved_by_an_older_release_is_a_gap() {
    let fixture = Fixture::new();
    fixture.resume().unwrap();
    assert!(fixture.check().is_ok());
    fixture.edit_broker(|broker| {
        broker.as_object_mut().unwrap().remove("resume_evidence");
    });
    assert_eq!(fixture.check(), Err(NotProved::EvidenceGap));

    fixture.exit();
    fixture.resume().unwrap();
    assert!(fixture.check().is_ok());
    assert_eq!(
        fixture.evidence()["history_from"]["session_incarnation"],
        fixture.record_position().0.as_str()
    );
}

/// A launch by an older release changes the record, and maybe the broker,
/// without an attempt that explains it.
#[test]
fn a_launch_by_an_older_release_is_a_gap() {
    for moved_broker in [false, true] {
        let fixture = Fixture::new();
        fixture.resume().unwrap();
        fixture.exit();
        let mut record = fixture.record();
        let launch = uuid::Uuid::new_v4().to_string();
        let runtime = record.runtime.as_mut().unwrap();
        runtime.launch_id = launch.clone();
        runtime.generation += 1;
        let generation = runtime.generation;
        record.extra.get_mut(DELETE_TMUX_IDENTITY_KEY).unwrap()["launch_id"] = json!(launch);
        write_session_record(&fixture.context, &record).unwrap();
        if moved_broker {
            fixture.edit_broker(|broker| {
                broker["incarnation"] = json!(launch);
                broker["generation"] = json!(generation);
                broker["runtime_identity"]["launch_id"] = json!(launch);
                broker.as_object_mut().unwrap().remove("resume_evidence");
            });
        }
        fixture.assert_unproved();

        // A failed resume records the gap and does not close it.
        fixture.mark(FAIL_LAUNCH, NOT_CREATED);
        fixture.resume().unwrap_err();
        assert_eq!(fixture.evidence()["gap"], true, "moved={moved_broker}");
        fixture.repair();
        if moved_broker {
            fixture.resume().unwrap();
            assert!(fixture.check().is_ok());
        }
    }
}

/// Only a different valid boot ID on both sides proves the processes gone.
#[test]
fn a_changed_boot_id_settles_a_launch_without_an_identity() {
    for (boot, settled) in [
        (json!(OTHER_BOOT), true),
        (json!("not-a-boot-id"), false),
        (json!(OTHER_BOOT.to_uppercase()), false),
        (json!(""), false),
        (Value::Null, false),
    ] {
        let fixture = Fixture::new();
        fixture.mark(FAIL_LAUNCH, "");
        fixture.resume().unwrap_err();
        fixture.repair();
        let recorded = fixture.attempt()["boot_id"].clone();
        assert_ne!(recorded, Value::Null);

        // The same boot proves nothing.
        fixture.resume().unwrap();
        fixture.exit();
        assert_eq!(fixture.attempts()[0].get("settlement"), None);

        fixture.edit_evidence(|evidence| evidence["attempts"][0]["boot_id"] = boot.clone());
        fixture.resume().unwrap();
        let first = fixture.attempts()[0].clone();
        if settled {
            assert_eq!(first["launch"], "stopped", "{boot}");
            assert_eq!(first["settlement"]["outcome"], "no-step", "{boot}");
            assert!(fixture.check().is_ok(), "{boot}");
        } else {
            assert_eq!(first.get("settlement"), None, "{boot}");
            assert_eq!(fixture.check(), Err(NotProved::Unsettled), "{boot}");
        }
    }
}

/// The derived heartbeat index can lag behind the committed registry.
#[test]
fn a_stale_heartbeat_index_is_never_read_as_the_broker() {
    let fixture = Fixture::new();
    let index = fixture
        .context
        .state_dir
        .join("coordination/broker-state.json");
    let stale = fs::read(&index).unwrap();
    fixture.mark(BLOCK_BROKER_GATE, "");
    fixture.resume().unwrap_err();
    fixture.repair();
    fs::write(&index, &stale).unwrap();

    fixture.resume().unwrap();
    let last = fixture.attempt();
    assert_eq!(last["from_broker"]["runtime_generation"], 2);
    fs::write(&index, &stale).unwrap();
    assert_eq!(
        fixture.check().map(|endpoint| endpoint.position),
        Ok(position(&fixture.record_position()))
    );
}

/// Recovery by the running owner moves the broker and its mail without a
/// resume. It explains the move, and it is not a launch success.
#[test]
fn owner_recovery_explains_the_broker_without_proving_a_success() {
    let fixture = Fixture::new();
    fixture.resume().unwrap();
    fixture.exit();
    let (from, _) = fixture.record_position();
    fixture.unread("mail-1", &from);
    crash_at(Boundary::IdentityPersisted);
    fixture.crash(Boundary::IdentityPersisted);
    fixture.owner_recovery();
    let recovered = fixture.record_position();
    assert_eq!(fixture.broker_position(), recovered);
    assert_eq!(fixture.check(), Err(NotProved::Unsettled));

    fixture.exit();
    fixture.resume().unwrap();
    let attempts = fixture.attempts();
    let settlement = &attempts[1]["settlement"];
    assert_eq!(settlement["outcome"], "failed-kept");
    assert_eq!(settlement["broker_move"]["writer"], "owner-recovery");
    assert_eq!(
        settlement["broker_move"]["carried"][0]["message_id"],
        "mail-1"
    );
    assert_eq!(fixture.evidence()["gap"], false);
    fixture.assert_chain("owner recovery");
    fixture.assert_one_readable_copy(Some("mail-1"), "owner recovery");
    assert!(fixture.check().is_ok());
}

#[test]
fn a_created_session_starts_without_a_gap() {
    let fixture = Fixture::new();
    let _ = fs::remove_file(fixture.evidence_path());
    // Creation provisions the first broker of a session that had none.
    let mut locked = crate::coordination::lock_registry(&fixture.context).unwrap();
    let mut registry = serde_json::to_value(&locked.registry).unwrap();
    registry["brokers"].as_object_mut().unwrap().remove(ID);
    locked.registry = serde_json::from_value(registry).unwrap();
    locked.save().unwrap();
    drop(locked);
    crate::coordination::provision(&fixture.context, &fixture.record()).unwrap();

    let endpoint = fixture.check().unwrap();
    assert_eq!(endpoint.position, position(&(OLD.to_string(), 1)));
    assert_eq!(endpoint.carry_sequence, 0);
    assert_eq!(fixture.evidence()["gap"], false);
}

#[test]
fn the_check_refuses_another_identity() {
    let fixture = Fixture::new();
    fixture.resume().unwrap();
    assert!(fixture.check().is_ok());
    let machine = crate::board::machine_identity(None, &fixture.context);
    let record = fixture.record();
    let (launch, _) = fixture.record_position();
    for (machine, id, created, launch) in [
        (
            "other-machine",
            ID,
            record.created_at.as_str(),
            launch.as_str(),
        ),
        (&machine, "other-session", &record.created_at, &launch),
        // The full creation time, not its whole second.
        (&machine, ID, "2026-01-01T00:00:00Z", &launch),
        (&machine, ID, &record.created_at, OLD),
    ] {
        assert_eq!(
            fixture.check_as(machine, id, created, launch),
            Err(NotProved::IdentityMismatch)
        );
    }
}
