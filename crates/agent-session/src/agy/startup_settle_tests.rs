//! Startup settling of a connected, idle agy bridge (#5097): a session with
//! no turn reports the observed idle readiness instead of staying `starting`
//! until its first prompt, and a bridge that proves no idle never settles.

use std::fs;
use std::time::Duration;

use pretty_assertions::assert_eq;
use serde_json::Value;

use super::send_tests;
use super::turn_tests::{Harness, harness_with};

const ID: &str = "agy-startup-settle";

/// The scripted provider that completes the handshake and then asks
/// permission outside any turn: unattributable work closes admission, so the
/// bridge never proves idle.
const CLOSING_PROVIDER: &str = r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
[ "$*" = "acp --stdio" ] || exit 10
SID=f9bff36a-8b35-4a34-8be3-706623580c78
IFS= read -r line || exit 11
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r line || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"'$SID'","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}'
IFS= read -r line || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
for request in 21 22 23; do
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/request_permission","id":'"$request"',"params":{"options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"reject"}]}}'
    IFS= read -r reply || exit 15
done
touch permission-refused
exec cat
"#;

fn turn_rows(h: &Harness, id: &str, kind: &str) -> usize {
    let path = crate::session_dir(&h.context, id).join("activity.journal.jsonl");
    // A session that never ran a turn has no journal at all: zero rows.
    let Ok(rows) = fs::read_to_string(&path) else {
        return 0;
    };
    rows.lines()
        .filter(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|row| row["event"]["kind"] == kind)
        })
        .count()
}

/// The startup phase settles once the connected bridge proves idle, and the
/// observation invents no turn and no completion.
#[test]
fn a_new_idle_session_with_an_idle_bridge_reports_waiting() {
    let h = harness_with(super::turn_tests::PROVIDER);
    h.start_idle(ID);
    let state = h.wait_phase(ID, "waiting");
    assert_eq!(state["current_turn"], Value::Null);
    assert_eq!(state["last_turn"], Value::Null);
    assert_eq!(turn_rows(&h, ID, "turn_started"), 0);
}

/// A closed bridge proves no idle, so the startup phase stays. Age alone
/// never settles it either.
#[test]
fn a_closed_bridge_never_reports_waiting() {
    let h = harness_with(CLOSING_PROVIDER);
    h.start_idle(ID);
    h.wait_file("permission-refused");
    // After the close is published, give any stale settle its chance to
    // (wrongly) write: the phase must not move.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(h.turn_state(ID)["phase"], "starting");
}

/// Hold the activity lock until the observer has sampled idle three times
/// and is about to settle. Closing the view before releasing the lock must
/// make the under-lock recheck reject that stale observation.
#[test]
fn a_close_during_settle_contention_never_reports_waiting() {
    let tmp = tempfile::TempDir::new().unwrap();
    let context = crate::CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let cwd = tmp.path().join("repo");
    fs::create_dir_all(&cwd).unwrap();
    let mut created = crate::create_record(crate::RecordRequest {
        context: &context,
        agent: crate::cli::AgentKind::Agy,
        mode: "interactive",
        coordination_mode: crate::cli::CoordinationMode::Advisory,
        title: None,
        title_state: None,
        explicit_id: Some(ID),
        cwd: &cwd,
        prompt: None,
        log_file_name: None,
        provider_resume: None,
        agent_args: Vec::new(),
        agent_bin: None,
    })
    .expect("test session");
    created.release_lifecycle_lock();
    let record = created.record.clone();
    crate::activity::activate_runtime(&context, &record).expect("activate runtime");
    // The test is the only lock holder and the only observer: the record has
    // no bridge, so no launched observer can settle it.
    let held = crate::activity::acquire_coordination_activity_lock(&context, ID)
        .expect("coordination activity lock");
    let view: super::turn::SharedView =
        std::sync::Arc::new(std::sync::Mutex::new(super::turn::View::Idle));
    let observer_view = std::sync::Arc::clone(&view);
    let observer_context = context.clone();
    let observer_record = record.clone();
    let (before_lock, ready) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        super::startup_settle::settle(
            observer_context,
            observer_record,
            observer_view,
            Some(before_lock),
        )
    });
    ready
        .recv_timeout(Duration::from_secs(5))
        .expect("observer must reach the settle attempt before the view closes");
    *view.lock().expect("view lock") = super::turn::View::Closed;
    drop(held);
    handle.join().expect("observer joins");
    let state =
        crate::activity::activity_status_for_record(&context, &record).expect("activity status");
    assert_eq!(
        serde_json::to_value(&state.turn_state).expect("turn state")["phase"],
        "starting"
    );
}

/// A first prompt right after the settled readiness ends in the correct
/// phase with exactly one recorded turn.
#[test]
fn a_first_prompt_after_readiness_records_one_turn() {
    let h = harness_with(send_tests::PROVIDER);
    h.start_idle(ID);
    h.wait_phase(ID, "waiting");
    let sent = send_tests::send(&h, ID, "guarded", &[]);
    assert_eq!(
        sent.as_ref().err().map(|error| error.code().to_string()),
        None,
        "{sent:?}"
    );
    h.wait_phase(ID, "working");
    h.touch("finish");
    let state = h.wait_phase(ID, "waiting");
    assert!(state["last_turn"].is_object(), "{state}");
    send_tests::wait_journal_row(&h, ID, "turn_completed");
    assert_eq!(turn_rows(&h, ID, "turn_started"), 1);
    assert_eq!(turn_rows(&h, ID, "turn_completed"), 1);
}

/// The settle observation carries the provider-hook source that the waiting
/// guards of sends and retirement read.
#[test]
fn the_settled_readiness_is_an_authoritative_provider_observation() {
    let h = harness_with(super::turn_tests::PROVIDER);
    h.start_idle(ID);
    let state = h.wait_phase(ID, "waiting");
    assert_eq!(state["source"]["kind"], "provider_hook");
    assert_eq!(state["source"]["confidence"], "authoritative");
    assert_eq!(state["source"]["provider"], "agy");
}
