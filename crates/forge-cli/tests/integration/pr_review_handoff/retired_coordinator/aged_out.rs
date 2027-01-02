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

#[test]
fn lost_takeover_reply_reconciles_one_revocation_at_the_original_predecessor() {
    for aged_out in [false, true] {
        let seeded = records(retired_coordinator_handoff(), None);
        let stub = coordinator_board(
            writable_ledger(fixture(HEAD, &seeded, vec![]), &seeded),
            "stopped",
            "",
        );
        if aged_out {
            let board = diagnostics::board(|b| b["records"] = json!([]));
            stub.write_stub(NAME, &format!("#!/bin/sh\ncat <<'JSON'\n{board}\nJSON\n"));
        }
        let root = stub.tempdir.path();
        fs::rename(root.join("gh"), root.join("provider")).unwrap();
        let stub = stub.gh_stub(
            r#"#!/usr/bin/env python3
import os, pathlib, subprocess, sys
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
cmd = [str(root / 'provider')] + args
lost = root / 'lost'
if args[:2] == ['api', 'repos/acme/widgets/issues/7/comments']:
    subprocess.check_call(cmd, stdout=subprocess.DEVNULL)
    with (root / 'posts').open('a') as f: f.write('x')
    lost.touch()
    sys.exit(1)
if lost.exists() and args[:2] == ['api','graphql']:
    lost.unlink()
    sys.exit(1)
os.execv(cmd[0], cmd)
"#,
        );
        let selector = aged_out_selector();
        let tip = &seeded[0].record_digest;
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
            tip,
            "--base-sha",
            OLD,
            "--reason",
            "coordinator-retired",
            "--coordinator-session",
            &selector,
        ];
        if aged_out {
            args.push("--board-row-aged-out");
        }
        let first = run_with_supervisor_config(&stub, &args, true);
        assert_eq!(first.code, 69, "{}", first.stdout);
        let error = &parse_envelope(&first.stdout)["error"];
        assert_eq!(error["code"], "review_handoff_unconfirmed");
        assert_eq!(error["details"].get("persisted"), Some(&Value::Null));
        assert_eq!(error["details"]["retryable"], false);
        assert!(!first.stdout.contains(&selector));
        let root = stub.tempdir.path();
        let saved: Vec<String> =
            serde_json::from_slice(&fs::read(root.join("ledger.json")).unwrap()).unwrap();
        let chain =
            review_state::parse_chain(saved.iter().map(String::as_str), "acme/widgets", 7).unwrap();
        assert_eq!(chain.records.len(), 2);
        let event = &chain.records[1];
        assert_eq!(event.assignment_generation, Some(2));
        assert_eq!(error["details"]["candidate_digest"], event.record_digest);
        let base = match &event.payload {
            ReviewStatePayload::ReviewHandoff { handoff } => &handoff.base_sha,
            _ => panic!("expected takeover"),
        };
        *args.iter_mut().find(|s| **s == OLD).unwrap() = base;
        let retry = super::super::super::support::run_forge_cli_in_with_env(
            &stub,
            &args,
            Some(&root.join("repo")),
            &[("PROVIDER_BASE", base), ("PROVIDER_BASE_REF", "main")],
        );
        assert_eq!(retry.code, 0, "{}", retry.stdout);
        let data = &parse_envelope(&retry.stdout)["data"];
        assert_eq!(data["handoff_digest"], event.record_digest);
        assert_eq!(data["handoff_created_at"], "2026-07-20T12:00:03Z");
        assert_eq!(data["handoff"]["assignment_generation"], 2);
        assert_eq!(fs::read_to_string(root.join("posts")).unwrap(), "x");
    }
}
