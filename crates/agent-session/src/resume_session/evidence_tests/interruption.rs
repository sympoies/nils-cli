//! Stop a resume at each write boundary, with and without unread mail.
use super::*;
use crate::resume_session::evidence::{Boundary, crash_at};
use pretty_assertions::assert_eq;

/// What the next native readback must conclude from an interrupted attempt.
#[derive(Clone, Copy, Debug)]
enum Expect {
    Settled(&'static str),
    RecordOnly(&'static str),
    /// Nothing proves the launch ended, and native resume refuses as before.
    Pending,
}

fn interrupt(boundary: Boundary, fault: Option<&str>, expect: Expect) {
    for mail in [false, true] {
        let case = format!("{boundary:?} fault={fault:?} mail={mail}");
        let fixture = Fixture::new();
        if mail {
            fixture.unread("mail-1", OLD);
        }
        if let Some(fault) = fault {
            fixture.mark(fault, OLD);
        }
        crash_at(boundary);
        fixture.crash(boundary);
        let interrupted = fixture.attempt();
        if boundary != Boundary::Settled {
            assert_eq!(interrupted.get("settlement"), None, "{case}");
        }
        fixture.end_runtime();
        fixture.repair();
        if fault.is_some() {
            // The prior broker's last heartbeat must age out, as before.
            fixture.expire_heartbeat();
        }

        if matches!(expect, Expect::Pending) {
            let refused = fixture.resume().unwrap_err();
            assert_eq!(refused.code(), "session-termination-failed", "{case}");
            assert_eq!(fixture.attempt().get("settlement"), None, "{case}");
            assert_eq!(fixture.check(), Err(NotProved::BrokerMismatch), "{case}");
            continue;
        }
        fixture
            .resume()
            .unwrap_or_else(|error| panic!("{case}: {error:?}"));
        // A replaced attempt settles from what its successor started from.
        fixture.exit();
        fixture
            .resume()
            .unwrap_or_else(|error| panic!("{case}: {error:?}"));

        let attempts = fixture.attempts();
        assert_eq!(attempts.len(), 3, "{case}");
        assert_eq!(attempts[0]["to"], interrupted["to"], "{case}");
        let settlement = &attempts[0]["settlement"];
        match expect {
            Expect::Settled(outcome) => assert_eq!(settlement["outcome"], outcome, "{case}"),
            Expect::RecordOnly(launch_state) => {
                assert_eq!(settlement["outcome"], "failed-record-only", "{case}");
                assert_eq!(settlement["launch_state"], launch_state, "{case}");
            }
            Expect::Pending => unreachable!(),
        }
        for later in &attempts[1..] {
            assert_eq!(later["settlement"]["outcome"], "resumed", "{case}");
        }
        fixture.assert_chain(&case);
        fixture.assert_one_readable_copy(mail.then_some("mail-1"), &case);
        assert_eq!(
            fixture.check().map(|endpoint| endpoint.position),
            Ok(position(&fixture.record_position())),
            "{case}"
        );
    }
}

#[test]
fn an_interruption_before_the_spawn_is_never_launched() {
    interrupt(Boundary::AttemptSaved, None, Expect::Settled("no-step"));
    for boundary in [Boundary::RecordWritten, Boundary::ActivityWritten] {
        interrupt(boundary, None, Expect::RecordOnly("never-launched"));
    }
}

#[test]
fn an_interruption_around_the_spawn_stays_pending_without_an_identity() {
    for boundary in [Boundary::SpawnConsumed, Boundary::Spawned] {
        interrupt(boundary, None, Expect::Pending);
    }
}

#[test]
fn an_interruption_before_replacement_keeps_only_the_record() {
    interrupt(
        Boundary::IdentityPersisted,
        None,
        Expect::RecordOnly("stopped"),
    );
}

/// A running launch is not a success without its own durable proof.
#[test]
fn an_interruption_after_replacement_keeps_record_and_broker() {
    for boundary in [
        Boundary::BrokerCommitted,
        Boundary::BrokerActivated,
        Boundary::Released,
    ] {
        interrupt(boundary, None, Expect::Settled("failed-kept"));
    }
}

#[test]
fn an_interruption_after_settlement_keeps_the_success() {
    interrupt(Boundary::Settled, None, Expect::Settled("resumed"));
}

#[test]
fn an_interrupted_rollback_before_replacement_reads_back_the_record() {
    for (boundary, expect) in [
        (Boundary::CleanedUp, Expect::RecordOnly("stopped")),
        (Boundary::StopSaved, Expect::RecordOnly("stopped")),
        (Boundary::Revoked, Expect::RecordOnly("stopped")),
        (Boundary::RecordRestored, Expect::Settled("no-step")),
        (Boundary::ActivityRestored, Expect::Settled("no-step")),
    ] {
        interrupt(boundary, Some(PRIOR_HEARTBEAT), expect);
    }
}

fn interrupt_rollback_after_replacement(fault: &str) {
    for (boundary, expect) in [
        (Boundary::CleanedUp, Expect::Settled("failed-kept")),
        (Boundary::StopSaved, Expect::Settled("failed-kept")),
        (Boundary::Revoked, Expect::Settled("failed-kept")),
        (Boundary::RecordRestored, Expect::Settled("failed-restored")),
        (
            Boundary::ActivityRestored,
            Expect::Settled("failed-restored"),
        ),
    ] {
        interrupt(boundary, Some(fault), expect);
    }
}

#[test]
fn an_interrupted_activation_rollback_reads_back_the_record() {
    interrupt_rollback_after_replacement(BLOCK_BROKER_GATE);
}

#[test]
fn an_interrupted_release_rollback_reads_back_the_record() {
    interrupt_rollback_after_replacement(BLOCK_LAUNCH_GATE);
}

/// The spawn returned an identity that only the evidence kept. The session
/// record cannot pass the native stop check, and the attempt still settles.
#[test]
fn saved_launch_evidence_settles_a_record_that_lost_its_identity() {
    let fixture = Fixture::new();
    crash_at(Boundary::SpawnSaved);
    fixture.crash(Boundary::SpawnSaved);
    assert_eq!(fixture.attempt()["launch"], "launched");

    // Still running: no proof.
    fixture.resume().unwrap();
    assert_eq!(fixture.attempts().len(), 1);
    assert_eq!(fixture.attempt().get("settlement"), None);

    fixture.end_runtime();
    fixture.resume().unwrap_err();
    let settlement = &fixture.attempt()["settlement"];
    assert_eq!(settlement["outcome"], "failed-record-only");
    assert_eq!(settlement["launch_state"], "stopped");
}

/// Losing any one evidence write never fails a resume, and never leaves
/// evidence that reads as proof of something it did not record.
#[test]
fn a_lost_evidence_write_never_changes_the_resume() {
    for mail in [false, true] {
        for call in 1..=6 {
            let case = format!("write {call}, mail={mail}");
            let fixture = Fixture::new();
            if mail {
                fixture.unread("mail-1", OLD);
            }
            fail_save_on_nth_call(call);
            fixture
                .resume()
                .unwrap_or_else(|error| panic!("{case}: {error:?}"));
            fail_save_on_nth_call(0);
            assert_eq!(
                fixture.check().is_ok(),
                fixture.attempt()["settlement"]["outcome"] == "resumed",
                "{case}"
            );
            fixture.assert_one_readable_copy(mail.then_some("mail-1"), &case);

            // Later resumes keep working, and at least one fully recorded
            // success follows an attempt whose evidence was lost.
            for _ in 0..2 {
                fixture.exit();
                fixture
                    .resume()
                    .unwrap_or_else(|error| panic!("{case}: {error:?}"));
            }
            assert_eq!(
                fixture.attempt()["settlement"]["outcome"],
                "resumed",
                "{case}"
            );
            assert!(fixture.check().is_ok(), "{case}: {:?}", fixture.evidence());
        }
    }
}

/// A marker that could not be consumed must not outlive the launch.
#[test]
fn an_unconsumable_marker_is_removed_before_the_launch() {
    let fixture = Fixture::new();
    fixture.resume().unwrap();
    fixture.exit();
    fixture.mark(GARBLED_LAUNCH, "");
    // This resume saves the attempt, then the consumption.
    fail_save_on_nth_call(2);
    fixture.resume().unwrap_err();
    fail_save_on_nth_call(0);
    assert_eq!(fixture.evidence(), Value::Null);
}
