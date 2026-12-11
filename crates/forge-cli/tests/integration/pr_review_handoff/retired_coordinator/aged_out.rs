//! A coordinator whose session-board row aged out is recovered by an audited attestation.
use super::*;
use pretty_assertions::assert_eq;

type Out = super::super::super::support::CmdOutput;

fn aged_out_selector() -> String {
    format!("{COORDINATOR_UUID}@source")
}

fn recover_with_board(
    extra: &[&str],
    dry: bool,
    allowlisted: bool,
    mutate: impl FnOnce(&mut Value),
) -> (Out, StubEnv) {
    let seeded = records(retired_coordinator_handoff(), None);
    let tip = seeded[0].record_digest.clone();
    let stub = coordinator_board(
        writable_ledger(fixture(HEAD, &seeded, vec![]), &seeded),
        "stopped",
        "",
    );
    stub.write_stub(
        "agent-session",
        &format!(
            "#!/bin/sh\ncat <<'JSON'\n{}\nJSON\n",
            diagnostics::board(|b| {
                b["records"] = json!([]);
                mutate(b);
            })
        ),
    );
    let mut args = vec![
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
    ];
    if dry {
        args.push("--dry-run");
    }
    args.extend([
        "pr",
        "review-handoff",
        "recover",
        "7",
        "--expected-head",
        HEAD,
        "--expected-state",
        &tip,
        "--base-sha",
        OLD,
        "--reason",
        "coordinator-retired",
    ]);
    args.extend(extra);
    let out = run_with_supervisor_config(&stub, &args, allowlisted);
    (out, stub)
}

fn error_of(out: &Out) -> Value {
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    parse_envelope(&out.stdout)["error"].clone()
}

#[test]
fn refusal_without_a_board_row_names_the_recorded_coordinator() {
    let (out, _) = recover_with_board(&[], true, true, |_| ());
    let error = error_of(&out);
    assert_eq!(error["details"]["prerequisite"], "coordinator_not_on_board");
    let digest = retired_coordinator_handoff().coordinator_digest;
    assert_eq!(error["details"]["recorded_coordinator"], digest);
    let message = error["message"].as_str().unwrap();
    assert!(message.contains(&digest), "{message}");
    assert!(message.contains("--board-row-aged-out"), "{message}");
}

#[test]
fn attested_aged_out_coordinator_is_recovered_and_audited() {
    let selector = aged_out_selector();
    let (out, _) = recover_with_board(
        &["--coordinator-session", &selector, "--board-row-aged-out"],
        false,
        true,
        |_| (),
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout);
    let transfer = &data["data"]["handoff"]["coordinator_transfer"];
    assert_eq!(
        transfer["retirement_evidence"]["session_status"],
        "board-row-aged-out"
    );
    assert_eq!(
        transfer["old_coordinator_digest"],
        review_state::sha256_digest(COORDINATOR_UUID.as_bytes())
    );
    assert_eq!(
        transfer["supervisor_digest"],
        review_state::sha256_digest(b"successor-session")
    );
    assert!(transfer["retirement_evidence"]["last_activity_at"].is_string());
}

#[test]
fn attestation_requires_the_source_machine_selector() {
    let (out, _) = recover_with_board(
        &[
            "--coordinator-session",
            COORDINATOR_UUID,
            "--board-row-aged-out",
        ],
        true,
        true,
        |_| (),
    );
    assert_eq!(error_of(&out)["code"], "review_assignment_invalid");
}

#[test]
fn attestation_refuses_an_offline_or_unlisted_source_machine() {
    let selector = aged_out_selector();
    let args = [
        "--coordinator-session",
        selector.as_str(),
        "--board-row-aged-out",
    ];
    let (out, _) = recover_with_board(&args, true, true, |b| {
        b["machines"][0]["available"] = json!(false);
    });
    let error = error_of(&out);
    assert_eq!(
        error["details"]["prerequisite"],
        "lifecycle_source_unavailable"
    );
    let (out, _) = recover_with_board(&args, true, true, |b| b["machines"] = json!([]));
    assert_eq!(
        error_of(&out)["details"]["prerequisite"],
        "lifecycle_source_unavailable"
    );
}

#[test]
fn attestation_refuses_a_non_supervisor_and_a_wrong_coordinator_selector() {
    let selector = aged_out_selector();
    let (out, _) = recover_with_board(
        &["--coordinator-session", &selector, "--board-row-aged-out"],
        true,
        false,
        |_| (),
    );
    assert_eq!(error_of(&out)["code"], "review_writer_conflict");
    let other = "11111111-2222-4333-8444-555555555555@source";
    let (out, _) = recover_with_board(
        &["--coordinator-session", other, "--board-row-aged-out"],
        true,
        true,
        |_| (),
    );
    assert_eq!(error_of(&out)["code"], "review_assignment_conflict");
}
