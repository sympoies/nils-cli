//! A coordinator whose session-board row aged out is recovered by an audited attestation.
use super::*;
use pretty_assertions::assert_eq;

fn recover_without_board_row(
    extra: &[&str],
    dry: bool,
) -> (super::super::super::support::CmdOutput, StubEnv) {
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
            diagnostics::board(|b| b["records"] = json!([]))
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
    let out = run_with_supervisor_config(&stub, &args, true);
    (out, stub)
}

#[test]
fn refusal_without_a_board_row_names_the_recorded_coordinator() {
    let (out, _) = recover_without_board_row(&[], true);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    let error = parse_envelope(&out.stdout)["error"].clone();
    assert_eq!(error["details"]["prerequisite"], "coordinator_not_on_board");
    let digest = retired_coordinator_handoff().coordinator_digest;
    assert_eq!(error["details"]["recorded_coordinator"], digest);
    let message = error["message"].as_str().unwrap();
    assert!(message.contains(&digest), "{message}");
    assert!(message.contains("--board-row-aged-out"), "{message}");
}

#[test]
fn attested_aged_out_coordinator_is_recovered_and_audited() {
    let (out, stub) = recover_without_board_row(
        &[
            "--coordinator-session",
            COORDINATOR_UUID,
            "--board-row-aged-out",
        ],
        false,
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
    let _ = stub;
}

#[test]
fn aged_out_attestation_requires_the_recorded_coordinator_selector() {
    let (out, _) = recover_without_board_row(&["--board-row-aged-out"], true);
    assert_ne!(out.code, 0, "{} {}", out.stdout, out.stderr);
}
