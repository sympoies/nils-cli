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

/// The scripted provider that stays connected and idle through the startup
/// observer's window, then asks permission outside any turn: the close lands
/// while the settle contends on the activity lock, and the marker waits a
/// beat longer so the closed view is published before the test releases.
const IDLE_THEN_CLOSING_PROVIDER: &str = r#"#!/bin/sh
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
sleep 1
printf '%s\n' '{"jsonrpc":"2.0","method":"session/request_permission","id":21,"params":{"options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"reject"}]}}'
IFS= read -r reply || exit 15
sleep 1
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

/// A settle waits behind the activity lock like every writer, and that wait
/// can outlive the observation that triggered it: a bridge that closes
/// admission while the settle contends never receives the authoritative
/// waiting, and the startup phase stays.
#[test]
fn a_close_during_settle_contention_never_reports_waiting() {
    let h = harness_with(IDLE_THEN_CLOSING_PROVIDER);
    h.start_idle(ID);
    // Contend before the observer's settle can take the lock: the idle
    // bridge is already proving readiness by now.
    let held = crate::activity::acquire_coordination_activity_lock(&h.context, ID)
        .expect("coordination activity lock");
    // The provider closes admission while the settle contends.
    h.wait_file("permission-refused");
    // Releasing the lock lets the settle finish its transition: the
    // revalidation under the lock sees the closed view and writes nothing.
    drop(held);
    // Give the observer its whole remaining window: the phase must not move.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(h.turn_state(ID)["phase"], "starting");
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
