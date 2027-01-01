//! Exits of an uninterrupted resume, repeated failures and the prior broker.
use super::*;
use pretty_assertions::{assert_eq, assert_ne};

#[test]
fn a_refused_launch_that_restores_the_record_is_no_step() {
    for mail in [false, true] {
        let fixture = Fixture::new();
        if mail {
            fixture.unread("mail-1", OLD);
        }
        fixture.mark(FAIL_LAUNCH, NOT_CREATED);
        fixture.resume().unwrap_err();
        assert_eq!(fixture.record_position(), (OLD.to_string(), 1));
        assert_eq!(fixture.broker_position(), (OLD.to_string(), 1));
        assert_eq!(fixture.attempt()["settlement"]["outcome"], "no-step");
        fixture.assert_one_readable_copy(mail.then_some("mail-1"), "no step");
    }
}

/// A failed first write of Y publishes nothing.
#[test]
fn a_failed_first_record_write_is_no_step() {
    let fixture = Fixture::new();
    crate::fail_session_record_write_on_nth_call(1);
    fixture.resume().unwrap_err();
    assert_eq!(fixture.record_position(), (OLD.to_string(), 1));
    assert_eq!(fixture.attempt()["settlement"]["outcome"], "no-step");
}

/// A bare tmux failure does not say whether it created a runtime.
#[test]
fn an_unexplained_launch_failure_stays_pending_through_later_successes() {
    let fixture = Fixture::new();
    fixture.mark(FAIL_LAUNCH, "");
    fixture.resume().unwrap_err();
    assert_eq!(fixture.record_position(), (OLD.to_string(), 1));
    assert_eq!(fixture.attempt().get("settlement"), None);

    fixture.repair();
    fixture.resume().unwrap();
    fixture.exit();
    fixture.resume().unwrap();
    assert_eq!(fixture.attempts()[0].get("settlement"), None);
    assert_eq!(fixture.attempt()["settlement"]["outcome"], "resumed");
    assert_eq!(fixture.check(), Err(NotProved::Unsettled));
}

#[test]
fn a_failure_after_replacement_restores_the_record_and_keeps_the_carry() {
    for fault in [BLOCK_BROKER_GATE, BLOCK_LAUNCH_GATE] {
        for mail in [false, true] {
            let case = format!("{fault} mail={mail}");
            let fixture = Fixture::new();
            if mail {
                fixture.unread("mail-1", OLD);
            }
            fixture.mark(fault, "");
            fixture.resume().unwrap_err();
            let settlement = fixture.attempt()["settlement"].clone();
            assert_eq!(settlement["outcome"], "failed-restored", "{case}");
            assert_eq!(settlement["restored"]["session_incarnation"], OLD, "{case}");
            assert_eq!(settlement["restored"]["runtime_generation"], 1, "{case}");
            assert_eq!(settlement["broker_move"]["writer"], "resume", "{case}");
            let carried = settlement["broker_move"]
                .get("carried")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            assert_eq!(carried, usize::from(mail), "{case}");
            fixture.assert_one_readable_copy(mail.then_some("mail-1"), &case);
            assert_eq!(fixture.check(), Err(NotProved::BrokerMismatch), "{case}");
        }
    }
}

/// Rows 11 and 13 after replacement: the record and the broker both stay.
#[test]
fn a_kept_replacement_settles_only_once_stopped_and_revoked() {
    let fixture = Fixture::new();
    fixture.unread("mail-1", OLD);
    fixture.mark(BLOCK_BROKER_GATE, "");
    fixture.mark(HOLD_KILL, "");
    fixture.resume().unwrap_err();
    let kept = fixture.record_position();
    assert_eq!(kept.1, 2);
    assert_eq!(fixture.broker_position(), kept);
    assert_eq!(fixture.attempt().get("settlement"), None);

    // It still runs, so another resume changes nothing and proves nothing.
    fixture.resume().unwrap();
    assert_eq!(fixture.record_position(), kept);
    assert_eq!(fixture.attempts().len(), 1);
    assert_eq!(fixture.attempt().get("settlement"), None);

    fixture.repair();
    fixture.exit();
    fixture.finish_termination();
    fixture.resume().unwrap();
    let attempts = fixture.attempts();
    assert_eq!(attempts[0]["settlement"]["outcome"], "failed-kept");
    assert_eq!(attempts[1]["settlement"]["outcome"], "resumed");
    assert_eq!(fixture.record_position().1, 3);
    fixture.assert_chain("kept");
    fixture.assert_one_readable_copy(Some("mail-1"), "kept");
}

/// Record-only failures leave the broker alone, and mail waits for the next
/// actual replacement.
#[test]
fn repeated_record_only_failures_keep_one_broker_and_every_generation() {
    let fixture = Fixture::new();
    fixture.unread("mail-1", OLD);
    for expected in [2, 3] {
        fixture.mark(FAIL_LAUNCH, NOT_CREATED);
        fixture.fail_launch_restoration();
        fixture.resume().unwrap_err();
        assert_eq!(fixture.record_position().1, expected);
        assert_eq!(fixture.broker_position(), (OLD.to_string(), 1));
        assert_eq!(fixture.message("mail-1")["recipient_incarnation"], OLD);
        fixture.repair();
    }
    fixture.resume().unwrap();
    assert_eq!(fixture.record_position().1, 4);
    fixture.assert_chain("record only");
    let last = fixture.attempt();
    assert_eq!(last["from_broker"]["session_incarnation"], OLD);
    assert_eq!(
        last["settlement"]["broker_move"]["carried"][0]["revision"],
        2
    );
    fixture.assert_one_readable_copy(Some("mail-1"), "record only");
}

/// The marker proves something about Y only. The broker must still be proved
/// stopped from its own evidence.
#[test]
fn a_never_launched_record_cannot_stand_in_for_the_broker() {
    let fixture = Fixture::new();
    fixture.mark(FAIL_LAUNCH, NOT_CREATED);
    fixture.fail_launch_restoration();
    fixture.resume().unwrap_err();
    fixture.repair();
    fixture.forget_broker_identity(OLD);
    // macOS reads the broker launch's identity from the evidence.
    fixture.edit_evidence(|evidence| {
        evidence["broker"].as_object_mut().unwrap().remove("native");
    });

    let refused = fixture.resume().unwrap_err();
    assert_eq!(refused.code(), "coordination-runtime-unverified");
    assert_eq!(fixture.broker_position(), (OLD.to_string(), 1));
    assert_eq!(fixture.attempt()["settlement"]["outcome"], "no-step");
}

/// The same refusal when a restored record follows a replaced broker.
#[cfg(target_os = "macos")]
#[test]
fn macos_refuses_a_left_behind_broker_without_its_own_identity() {
    let fixture = Fixture::new();
    fixture.mark(BLOCK_BROKER_GATE, "");
    fixture.resume().unwrap_err();
    fixture.repair();
    let (left_behind, _) = fixture.broker_position();
    fixture.edit_evidence(|evidence| {
        evidence["broker"].as_object_mut().unwrap().remove("native");
        let attempt = evidence["attempts"][0].as_object_mut().unwrap();
        attempt.remove("runtime_identity");
        attempt.remove("stopped_identity");
    });
    let refused = fixture.resume().unwrap_err();
    assert_eq!(refused.code(), "coordination-runtime-unverified");
    assert_eq!(fixture.broker_position().0, left_behind);
}

/// The platform-independent half of the macOS match, for Linux runs.
#[test]
fn the_retained_broker_record_names_the_broker_launch_exactly() {
    let fixture = Fixture::new();
    fixture.mark(BLOCK_BROKER_GATE, "");
    fixture.resume().unwrap_err();
    let previous = fixture.record();
    let recorder = evidence::Recorder::open(&fixture.context, &previous, &fixture.tmux);
    let retained = recorder.retained_broker_record(&previous).unwrap();
    let runtime = retained.runtime.as_ref().unwrap();
    assert_eq!(
        (runtime.launch_id.clone(), runtime.generation),
        fixture.broker_position()
    );
    assert_eq!(
        retained.extra.get(DELETE_TMUX_IDENTITY_KEY),
        Some(&fixture.registry()["brokers"][ID]["runtime_identity"])
    );
    assert_ne!(
        retained.extra.get(DELETE_TMUX_IDENTITY_KEY),
        previous.extra.get(DELETE_TMUX_IDENTITY_KEY)
    );
}

#[test]
fn evidence_is_private_and_holds_no_content() {
    let fixture = Fixture::new();
    fixture.unread("mail-1", OLD);
    fixture.resume().unwrap();
    let path = fixture.evidence_path();
    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let text = fs::read_to_string(&path).unwrap();
    let digest = fixture.registry()["brokers"][ID]["capability_digest"].clone();
    for private in [
        "private title",
        "private body",
        "provider-conversation",
        "claude",
        digest.as_str().unwrap(),
    ] {
        assert!(!text.contains(private), "{private}");
    }
    // The registry link names rows and never their content.
    let link = fixture.registry()["brokers"][ID]["resume_evidence"].to_string();
    assert!(link.contains("mail-1") && !link.contains("private body"));

    fixture.exit();
    crate::delete_session(&fixture.context, ID, fixture.tmux.clone()).unwrap();
    assert!(!path.exists());
}
