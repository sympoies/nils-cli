//! Durable launch evidence across every exit of a native resume.
use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};

use evidence::fail_save_on_nth_call;
use evidence::starting::NotProved;
use std::os::unix::fs::PermissionsExt;

mod exits;
mod failures;
mod fixture;
mod gaps;
mod interruption;

use fixture::{
    BLOCK_BROKER_GATE, BLOCK_LAUNCH_GATE, FAIL_LAUNCH, Fixture, GARBLED_LAUNCH, HOLD_KILL, ID, OLD,
    PRIOR_HEARTBEAT, position,
};

const NOT_CREATED: &str = "duplicate session: as-resume-evidence\n";

#[test]
fn a_successful_resume_settles_in_its_own_file() {
    let fixture = Fixture::new();
    fixture.resume().unwrap();

    let (launch, generation) = fixture.record_position();
    assert_ne!(launch, OLD);
    assert_eq!(generation, 2);
    let attempt = fixture.attempt();
    assert_eq!(attempt["settlement"]["outcome"], "resumed");
    assert_eq!(attempt["to"]["session_incarnation"], launch.as_str());
    assert_eq!(attempt["from_record"]["session_incarnation"], OLD);
    assert_eq!(attempt["from_broker"]["session_incarnation"], OLD);
}

/// Row 6: the launch may have created a runtime and nothing identifies it.
#[test]
fn a_launch_interrupted_before_its_identity_is_saved_stays_pending() {
    let fixture = Fixture::new();
    fixture.mark(GARBLED_LAUNCH, "");
    fixture.resume().unwrap_err();

    assert_eq!(fixture.record_position().1, 2);
    assert_eq!(fixture.broker_position(), (OLD.to_string(), 1));
    let attempt = fixture.attempt();
    assert_eq!(attempt["launch"], "consumed");
    assert_eq!(attempt.get("settlement"), None);
}

/// Row 13 before replacement: the record keeps a launch that never existed.
#[test]
fn a_kept_record_that_never_launched_can_resume_from_the_unchanged_broker() {
    let fixture = Fixture::new();
    fixture.mark(FAIL_LAUNCH, NOT_CREATED);
    // The launch record is the first write and its restoration the second.
    crate::fail_session_record_write_on_nth_call(2);
    let error = fixture.resume().unwrap_err();
    assert_eq!(error.code(), "resume-launch-rollback-failed");

    let (kept, generation) = fixture.record_position();
    assert_ne!(kept, OLD);
    assert_eq!(generation, 2);
    assert_eq!(fixture.broker_position(), (OLD.to_string(), 1));
    assert_eq!(
        fixture.record().extra.get("tmux_runtime_never_launched"),
        Some(&json!(kept))
    );
    let settlement = &fixture.attempt()["settlement"];
    assert_eq!(settlement["outcome"], "failed-record-only");
    assert_eq!(settlement["launch_state"], "never-launched");

    fixture.repair();
    fixture.resume().unwrap();
    assert_eq!(fixture.record_position().1, 3);
    assert_eq!(fixture.broker_position(), fixture.record_position());
}

/// The restored record and the stopped broker name different launches.
#[test]
fn a_restored_record_resumes_from_the_broker_the_failure_left_behind() {
    let fixture = Fixture::new();
    fixture.mark(BLOCK_BROKER_GATE, "");
    fixture.resume().unwrap_err();
    assert_eq!(fixture.record_position(), (OLD.to_string(), 1));
    let (left_behind, generation) = fixture.broker_position();
    assert_ne!(left_behind, OLD);
    assert_eq!(generation, 2);

    fixture.repair();
    fixture.resume().unwrap();
    let (launch, generation) = fixture.record_position();
    assert_ne!(launch, left_behind);
    assert_eq!(generation, 2);
    assert_eq!(fixture.broker_position(), (launch, 2));
}

/// Two failures in a row: the broker of the first, the record of the second.
#[test]
fn a_kept_record_resumes_from_the_broker_an_earlier_failure_left_behind() {
    let fixture = Fixture::new();
    fixture.mark(BLOCK_BROKER_GATE, "");
    fixture.resume().unwrap_err();
    let left_behind = fixture.broker_position();
    fixture.repair();

    // Cleanup proves the second launch stopped, then its restoration fails.
    fixture.mark(PRIOR_HEARTBEAT, &left_behind.0);
    fixture.fail_restoration();
    fixture.resume().unwrap_err();
    let kept = fixture.record_position();
    // Both generations are 2 and the launches still differ.
    assert_eq!(kept.1, left_behind.1);
    assert_ne!(kept.0, left_behind.0);
    assert_eq!(fixture.broker_position(), left_behind);

    fixture.repair();
    fixture.expire_heartbeat();
    fixture.resume().unwrap();
    assert_eq!(fixture.record_position().1, 3);
    assert_eq!(fixture.broker_position(), fixture.record_position());
    assert_eq!(fixture.registry()["brokers"][ID]["state"], "ready");
}

#[test]
fn structured_claude_consumes_the_marker_on_an_ambiguous_launch() {
    let fixture = Fixture::new();
    // Structured resume is unsupported. Exercise the launcher directly with
    // a saved attempt from a resume interrupted before spawn.
    evidence::crash_at(Boundary::RecordWritten);
    fixture.crash(Boundary::RecordWritten);
    let mut record = fixture.record();
    record
        .extra
        .insert("session_mode".into(), json!("structured"));
    fixture.mark(GARBLED_LAUNCH, "");

    let error = startup::start_interactive_tmux(
        &fixture.tmux,
        &fixture.root.join("claude"),
        AgentKind::Claude,
        &fixture.context.state_dir,
        &record,
        &[],
        &[],
    )
    .unwrap_err();
    assert_eq!(error.code(), "tmux-runtime-identity-invalid");
    assert_eq!(fixture.attempt()["launch"], "consumed");
}

#[test]
fn unreadable_handover_state_blocks_resume_before_publication() {
    let f = Fixture::new();
    let before = f.record_position();
    let path = f.context.state_dir.join("handover.json");
    nils_common::fs::write_atomic(&path, b"{", nils_common::fs::SECRET_FILE_MODE).unwrap();
    let result = f.resume();
    assert_eq!(
        result.as_ref().err().map(CliError::code),
        Some("handover-reconcile-required")
    );
    assert_eq!(f.record_position(), before);
    assert_eq!(fs::read(path).unwrap(), b"{");
}
mod handover;

pub(crate) fn loopback_endpoint(
    machine: &str,
    stopped: bool,
) -> (
    impl Drop,
    CliContext,
    PathBuf,
    crate::coordination::handover::Identity,
) {
    let mut f = Fixture::new();
    f.context.host = Some(machine.to_owned());
    f.resume().unwrap();
    if stopped {
        f.exit();
    }
    let mut record = f.record();
    record.role = Some("domain-coordinator".into());
    record.lineage = Some(crate::lineage::LineageSeed::root(machine, "operator", "cli").finalize());
    write_session_record(&f.context, &record).unwrap();
    let identity = crate::coordination::handover::Identity {
        machine: machine.to_owned(),
        session_id: ID.into(),
        session_created_at: record.created_at,
        session_incarnation: f.record_position().0,
    };
    if stopped {
        f.unread(
            &uuid::Uuid::now_v7().to_string(),
            &identity.session_incarnation,
        );
    }
    let context = f.context.clone();
    let tmux = f.tmux.clone();
    (f, context, tmux, identity)
}
