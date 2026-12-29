//! The fixture applies board filters before the record cap, as a relay does.
use super::*;
use pretty_assertions::assert_eq;

fn recover(scenario: &str, extra: &[&str]) -> (super::super::super::support::CmdOutput, StubEnv) {
    let seeded = records(retired_coordinator_handoff(), None);
    let stub = writable_ledger(fixture(HEAD, &seeded, vec![]), &seeded)
        .env("AGENT_SESSION_ID", "successor-session")
        .env("BOARD_SCENARIO", scenario);
    let board = diagnostics::board(|board| {
        let mut other = board["machines"][0].clone();
        other["machine"] = json!("other");
        let mut offline = other.clone();
        offline["machine"] = json!("offline");
        offline["available"] = json!(false);
        offline["last_seen_at"] = Value::Null;
        board["machines"]
            .as_array_mut()
            .unwrap()
            .extend([other, offline]);
        let coordinator = &mut board["records"][0];
        coordinator["state"] = json!("closed");
        coordinator["runtime_status"] = Value::Null;
        coordinator["closed_at"] = coordinator["last_terminal_activity_at"].clone();
        coordinator["close_reason"] = json!("deleted");
    });
    fs::write(
        stub.tempdir.path().join("fixture-board.json"),
        board.to_string(),
    )
    .unwrap();
    let session = stub.write_stub(NAME, include_str!("board_cap_fixture.py"));
    let stub = stub.env("FORGE_CLI_AGENT_SESSION_BIN", session.to_string_lossy());
    let mut args = vec![
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
        "pr",
        "review-handoff",
        "recover",
        "7",
        "--expected-head",
        HEAD,
        "--expected-state",
        &seeded[0].record_digest,
        "--base-sha",
        OLD,
        "--reason",
        "coordinator-retired",
    ];
    args.extend_from_slice(extra);
    (run_with_supervisor_config(&stub, &args, true), stub)
}

fn saved_ledger(stub: &StubEnv) -> Vec<String> {
    serde_json::from_str(&fs::read_to_string(stub.tempdir.path().join("ledger.json")).unwrap())
        .unwrap()
}

fn assert_generation_appended(stub: &StubEnv) {
    let saved = saved_ledger(stub);
    let chain =
        review_state::parse_chain(saved.iter().map(String::as_str), "acme/widgets", 7).unwrap();
    assert_eq!(chain.records.len(), 2);
    assert_eq!(chain.records.last().unwrap().assignment_generation, Some(2));
}

fn refusal(scenario: &str, extra: &[&str], code: &str) -> Value {
    let (out, stub) = recover(scenario, extra);
    assert_refusal(&out, 65, code);
    let seed = records(retired_coordinator_handoff(), None);
    let initial = review_state::render_state_comment_body(&seed[0], None).unwrap();
    assert_eq!(saved_ledger(&stub), [initial]);
    let queries = fs::read_to_string(stub.tempdir.path().join("board-reads")).unwrap();
    assert!(
        queries
            .lines()
            .any(|query| query.starts_with("all ") && query != "all *"),
        "{scenario} refused before reading a machine view: {queries}"
    );
    parse_envelope(&out.stdout)["error"].clone()
}

#[test]
fn capped_board_recovers_older_coordinator_and_reads_again_before_append() {
    let (out, stub) = recover("retired", &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_generation_appended(&stub);
    let queries = fs::read_to_string(stub.tempdir.path().join("board-reads")).unwrap();
    let reads: Vec<_> = queries.lines().collect();
    assert_eq!(reads.len(), 10, "{queries}");
    let (proofs, _) = reads.as_chunks::<5>();
    for proof in proofs {
        assert_eq!(proof[0], "all *");
        let mut shards = proof[1..4].to_vec();
        shards.sort_unstable();
        assert_eq!(shards, ["all offline", "all other", "all source"]);
        assert_eq!(proof[4], "live *");
    }
}

#[test]
fn capped_board_refuses_live_coordinator_and_namesake() {
    let selector = format!("{COORDINATOR_UUID}@source");
    for scenario in [
        "live-coordinator",
        "live-namesake",
        "running-namesake",
        "initially-live",
    ] {
        refusal(
            scenario,
            &["--coordinator-session", &selector],
            "review_coordinator_live",
        );
    }
}

#[test]
fn capped_board_refuses_absence_and_allows_audited_aged_out_with_live_guard() {
    let error = refusal("absent", &[], "review_coordinator_unproven");
    assert_eq!(error["details"]["prerequisite"], "coordinator_not_on_board");
    assert_eq!(
        error["details"]["recorded_coordinator"],
        retired_coordinator_handoff().coordinator_digest
    );
    assert!(error["message"].as_str().unwrap().contains("found no row"));

    let selector = format!("{COORDINATOR_UUID}@source");
    let args = ["--coordinator-session", &selector, "--board-row-aged-out"];
    let (out, stub) = recover("absent", &args);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_generation_appended(&stub);
    assert_eq!(
        parse_envelope(&out.stdout)["data"]["handoff"]["coordinator_transfer"]["retirement_evidence"]
            ["session_status"],
        "board-row-aged-out"
    );
    refusal("aged-out-then-live", &args, "review_coordinator_live");
    refusal("disappeared", &args, "review_coordinator_unproven");
    for scenario in ["source-offline", "stale-source-observation"] {
        let error = refusal(scenario, &args, "review_coordinator_unproven");
        assert_eq!(
            error["details"]["prerequisite"],
            "lifecycle_source_unavailable"
        );
    }
}

#[test]
fn capped_board_refuses_ignored_machine_filter_and_changed_machine_list() {
    for scenario in [
        "ignored-machine",
        "changed-machines",
        "changed-availability",
        "changed-live-machines",
    ] {
        let error = refusal(scenario, &[], "review_coordinator_unproven");
        assert_eq!(
            error["details"]["prerequisite"], "session_board_unavailable",
            "{scenario}"
        );
    }
}

#[test]
fn capped_board_refuses_capped_machine_or_live_view_without_retry() {
    for scenario in ["capped-machine", "capped-live"] {
        let error = refusal(scenario, &[], "review_coordinator_unproven");
        assert_eq!(
            error["details"]["prerequisite"], "session_board_over_cap",
            "{scenario}"
        );
        assert_eq!(error["details"]["retryable"], false, "{scenario}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("1024"), "{scenario}: {message}");
        assert!(!message.contains("retry"), "{scenario}: {message}");
    }
}

#[test]
fn capped_board_refuses_failed_reads_in_either_proof() {
    for scenario in ["failed-machine", "failed-second-proof"] {
        let error = refusal(scenario, &[], "review_coordinator_unproven");
        assert_eq!(
            error["details"]["prerequisite"], "session_board_unavailable",
            "{scenario}"
        );
    }
}

#[test]
fn capped_board_refuses_stale_machine_and_live_views_with_retry() {
    for scenario in ["stale-machine", "stale-live"] {
        let error = refusal(scenario, &[], "review_coordinator_unproven");
        assert_eq!(
            error["details"]["prerequisite"], "session_board_incomplete",
            "{scenario}"
        );
        assert_eq!(error["details"]["retryable"], true, "{scenario}");
        assert!(
            error["message"].as_str().unwrap().contains("retry"),
            "{scenario}"
        );
    }
}

#[test]
fn capped_board_refuses_coordinator_that_becomes_live_after_machine_reads() {
    for scenario in ["live-at-final-read", "live-at-append"] {
        refusal(scenario, &[], "review_coordinator_live");
    }
}

#[test]
fn capped_board_keeps_authenticated_retained_rows_and_rejects_mixed_evidence() {
    let (out, stub) = recover("retained-only", &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_generation_appended(&stub);
    let error = refusal("retained-mixed", &[], "review_coordinator_unproven");
    assert_eq!(error["details"]["prerequisite"], "coordinator_not_terminal");
    for scenario in ["closed-namesake", "offline-namesake"] {
        let error = refusal(scenario, &[], "review_coordinator_unproven");
        assert_eq!(
            error["details"]["prerequisite"],
            "coordinator_source_ambiguous"
        );
    }
}
