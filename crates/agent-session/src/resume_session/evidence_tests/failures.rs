//! Writes that fail, as opposed to resumes that stop, at each table row.
use super::*;
use crate::resume_session::evidence::{Boundary, on_reaching};
use pretty_assertions::assert_eq;

/// Put a directory where a file belongs, so that its next write fails.
fn block(path: &Path) {
    let _ = fs::remove_file(path);
    fs::create_dir(path).unwrap();
}

#[test]
fn unreadable_marker_cannot_survive_an_ambiguous_spawn() {
    let fixture = Fixture::new();
    fixture.mark(GARBLED_LAUNCH, "");
    let path = fixture.evidence_path();
    on_reaching(Boundary::ActivityWritten, move || {
        // The private reader rejects group permissions even for a privileged user.
        fs::set_permissions(path, fs::Permissions::from_mode(0o010)).unwrap();
    });
    fixture.resume().unwrap_err();
    assert_eq!(fixture.record_position().1, 2);
    let path = fixture.evidence_path();
    if path.try_exists().unwrap() {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fixture.repair();
    assert_eq!(
        fixture.resume().err().map(|error| error.code().to_string()),
        Some("session-termination-failed".to_string())
    );
    assert!(!path.try_exists().unwrap());
    assert!(fixture.check().is_err());
}

#[test]
fn failed_invalidation_of_unreadable_evidence_refuses_before_spawn() {
    let fixture = Fixture::new();
    block(&fixture.evidence_path());
    let result = evidence::launch(&fixture.context.state_dir, &fixture.record(), || {
        panic!("tmux must not run while the evidence path is blocked")
    });
    assert_eq!(result.unwrap_err().code(), "resume-evidence-unavailable");
}

#[test]
fn an_unrecorded_launch_cannot_keep_an_unreadable_gap_free_ledger() {
    let fixture = Fixture::new();
    fixture.resume().unwrap();
    fixture.exit();
    let mut record = fixture.record();
    let mut recorder = evidence::Recorder::open(&fixture.context, &record, &fixture.tmux);
    assert_eq!(fixture.evidence()["gap"], false);
    let runtime = record.runtime.as_mut().unwrap();
    runtime.generation += 1;
    runtime.launch_id = uuid::Uuid::new_v4().to_string();

    let path = fixture.evidence_path();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o010)).unwrap();
    fail_save_on_nth_call(1);
    recorder.begin(&record).unwrap();
    assert!(!path.try_exists().unwrap());
}

/// A failure before the spawn that leaves Y in the record: the launch never
/// ran, the broker and its mail stay, and the next resume replaces B.
fn assert_never_launched_record(fixture: &Fixture, case: &str) {
    assert_eq!(fixture.record_position().1, 2, "{case}");
    assert_eq!(fixture.broker_position(), (OLD.to_string(), 1), "{case}");
    assert_eq!(fixture.message("mail-1")["recipient_incarnation"], OLD);
    let attempt = fixture.attempt();
    assert_eq!(attempt["launch"], "not-spawned", "{case}");
    let settlement = &attempt["settlement"];
    assert_eq!(settlement["outcome"], "failed-record-only", "{case}");
    assert_eq!(settlement["launch_state"], "never-launched", "{case}");
}

fn assert_recovers(fixture: &Fixture, case: &str) {
    fixture
        .resume()
        .unwrap_or_else(|error| panic!("{case}: {error:?}"));
    assert_eq!(fixture.attempt()["settlement"]["outcome"], "resumed");
    fixture.assert_chain(case);
    fixture.assert_one_readable_copy(Some("mail-1"), case);
}

/// Row 2: provider setup saved Y, then the main launch-record write fails.
#[test]
fn an_early_provider_write_keeps_a_record_that_never_launched() {
    let fixture = Fixture::new();
    fixture.unread("mail-1", OLD);
    let (context, launch) = (fixture.context.clone(), fixture.evidence_path());
    on_reaching(Boundary::AttemptSaved, move || {
        let saved: Value = serde_json::from_slice(&fs::read(launch).unwrap()).unwrap();
        let to = &saved["attempts"][0]["to"];
        let mut record = load_session_record(&context, ID).unwrap();
        let runtime = record.runtime.as_mut().unwrap();
        runtime.launch_id = to["session_incarnation"].as_str().unwrap().to_string();
        runtime.generation = to["runtime_generation"].as_u64().unwrap();
        record.extra.remove(DELETE_TMUX_IDENTITY_KEY);
        write_session_record(&context, &record).unwrap();
        crate::fail_session_record_write_on_nth_call(1);
    });
    fixture.resume().unwrap_err();
    assert_never_launched_record(&fixture, "row 2");
    assert_recovers(&fixture, "row 2");
}

/// Row 3: activity activation fails and nothing restores the record.
#[test]
fn a_failed_activation_keeps_a_record_that_never_launched() {
    let fixture = Fixture::new();
    fixture.unread("mail-1", OLD);
    let activity = session_dir(&fixture.context, ID).join("activity.json");
    let blocked = activity.clone();
    on_reaching(Boundary::RecordWritten, move || block(&blocked));
    fixture.resume().unwrap_err();
    assert_never_launched_record(&fixture, "row 3");
    fs::remove_dir(activity).unwrap();
    assert_recovers(&fixture, "row 3");
}

/// Row 4: directory preparation fails, and its restoration may fail too.
#[test]
fn a_failed_preparation_settles_from_the_record_it_leaves() {
    for restored in [true, false] {
        let case = format!("row 4 restored={restored}");
        let fixture = Fixture::new();
        fixture.unread("mail-1", OLD);
        let directory = session_dir(&fixture.context, ID).join("coordination");
        let blocked = directory.clone();
        on_reaching(Boundary::ActivityWritten, move || {
            let _ = fs::remove_dir_all(&blocked);
            fs::write(&blocked, "").unwrap();
            if !restored {
                crate::fail_session_record_write_on_nth_call(1);
            }
        });
        fixture.resume().unwrap_err();
        if restored {
            assert_eq!(fixture.record_position(), (OLD.to_string(), 1), "{case}");
            assert_eq!(fixture.attempt()["settlement"]["outcome"], "no-step");
        } else {
            assert_never_launched_record(&fixture, &case);
        }
        fs::remove_file(directory).unwrap();
        assert_recovers(&fixture, &case);
    }
}

/// Row 7: the launched identity cannot be saved, and cleanup may fail too.
#[test]
fn a_failed_identity_write_settles_only_after_the_stop() {
    for stopped in [true, false] {
        let case = format!("row 7 stopped={stopped}");
        let fixture = Fixture::new();
        fixture.unread("mail-1", OLD);
        if !stopped {
            fixture.mark(HOLD_KILL, "");
        }
        on_reaching(Boundary::SpawnSaved, || {
            crate::fail_session_record_write_on_nth_call(1);
        });
        fixture.resume().unwrap_err();
        assert_eq!(fixture.broker_position(), (OLD.to_string(), 1), "{case}");
        if stopped {
            assert_eq!(fixture.record_position(), (OLD.to_string(), 1), "{case}");
            assert_eq!(fixture.attempt()["settlement"]["outcome"], "no-step");
        } else {
            assert_eq!(fixture.record_position().1, 2, "{case}");
            assert_eq!(fixture.attempt().get("settlement"), None, "{case}");
            fixture.repair();
            fixture.exit();
            fixture.finish_termination();
        }
        assert_recovers(&fixture, &case);
        if !stopped {
            let settlement = &fixture.attempts()[0]["settlement"];
            assert_eq!(settlement["outcome"], "failed-record-only", "{case}");
            assert_eq!(settlement["launch_state"], "stopped", "{case}");
        }
    }
}

/// Row 12: a restored record proves nothing while the broker is not revoked.
/// Linux replaces that broker. macOS refuses until it is revoked, as before.
#[test]
fn a_failed_revocation_stays_pending_until_the_broker_is_replaced() {
    let fixture = Fixture::new();
    fixture.unread("mail-1", OLD);
    fixture.mark(BLOCK_BROKER_GATE, "");
    let registry = fixture.context.state_dir.join("coordination/registry.json");
    let moved = registry.with_extension("moved");
    let (from, to) = (registry.clone(), moved.clone());
    on_reaching(Boundary::StopSaved, move || {
        fs::rename(&from, &to).unwrap();
        fs::create_dir(&from).unwrap();
    });
    fixture.resume().unwrap_err();
    fs::remove_dir(&registry).unwrap();
    fs::rename(&moved, &registry).unwrap();
    assert_eq!(fixture.record_position(), (OLD.to_string(), 1));
    assert_eq!(fixture.broker_position().1, 2);
    assert_eq!(fixture.attempt().get("settlement"), None);
    assert!(fixture.check().is_err());

    fixture.repair();
    fixture.expire_heartbeat();
    #[cfg(target_os = "macos")]
    {
        let refused = fixture.resume().unwrap_err();
        assert_eq!(refused.code(), "coordination-runtime-unverified");
        assert_eq!(fixture.attempts()[0].get("settlement"), None);
        fixture.revoke_broker();
    }
    fixture.resume().unwrap();
    fixture.exit();
    assert_recovers(&fixture, "row 12");
    assert_eq!(
        fixture.attempts()[0]["settlement"]["outcome"],
        "failed-restored"
    );
}

/// Row 14: a failed activity restoration leaves the result alone.
#[test]
fn a_failed_activity_restoration_changes_no_settlement() {
    for (fault, text, outcome) in [
        (FAIL_LAUNCH, NOT_CREATED, "no-step"),
        (BLOCK_BROKER_GATE, "", "failed-restored"),
    ] {
        let fixture = Fixture::new();
        fixture.unread("mail-1", OLD);
        fixture.mark(fault, text);
        let activity = session_dir(&fixture.context, ID).join("activity.json");
        let blocked = activity.clone();
        on_reaching(Boundary::RecordRestored, move || block(&blocked));
        let error = fixture.resume().unwrap_err();
        assert_eq!(error.code(), "resume-launch-rollback-failed", "{fault}");
        assert_eq!(fixture.attempt()["settlement"]["outcome"], outcome);
        fs::remove_dir(activity).unwrap();
        fixture.repair();
        fixture.expire_heartbeat();
        assert_recovers(&fixture, fault);
    }
}
