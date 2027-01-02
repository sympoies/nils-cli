//! A private toolchain and writable synthetic provider exercise both admission reads.
use super::super::support::{CmdOutput, forge_cli_bin};
use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use review_state::sha256_digest;
const A: &str = COORDINATOR_UUID;
const B: &str = OTHER_COORDINATOR_UUID;
const C: &str = "00000000-1111-4222-8333-444444444444";

fn seed(reviewed: bool) -> Vec<ReviewStateRecord> {
    let mut h = retired_coordinator_handoff();
    h.reviewer_digest = sha256_digest(REVIEWER_UUID.as_bytes());
    records(h, reviewed.then_some(HEAD))
}

fn setup(rows: &[ReviewStateRecord], reports: Vec<Value>) -> StubEnv {
    let stub = writable_ledger(fixture(HEAD, rows, reports), rows);
    let root = stub.tempdir.path();
    let bin = forge_cli_bin();
    let installed = root.join("forge-cli");
    if let Err(e) = fs::hard_link(&bin, &installed) {
        assert_eq!(e.kind(), std::io::ErrorKind::CrossesDevices);
        fs::copy(bin, installed).unwrap();
    }
    let script = r#"#!/usr/bin/env python3
import datetime, json, os, pathlib, sys
mode = os.getenv('FAULT','')
op = sys.argv[1]
seen = pathlib.Path(op + '-seen')
again = seen.exists()
seen.touch()
actor = 'different-session' if mode == 'spoof' else os.environ['ACTOR']
now = datetime.datetime.now(datetime.timezone.utc).isoformat()
if op == 'broker':
    if mode == 'missing' or (mode == 'lost' and again):
        sys.exit(1)
    print(json.dumps(dict(ok=True,schema_version='cli.agent-session.broker-identity.v1',
        data=dict(schema_version='agent-session.forge-binding.v1',session_id=actor,
        session_incarnation='current',session_created_at=now,initiator='operator',
        root=dict(machine='private-machine-canary',session_id=actor,session_created_at=now)))))
elif op == 'board':
    source = dict(machine='private-machine-canary',available=mode!='offline',last_seen_at=now)
    if mode == 'stale-board': now='2000-01-01T00:00:00Z'
    if mode == 'stale': source['last_seen_at']='2000-01-01T00:00:00Z'
    row = dict(machine=source['machine'],session_id=os.environ['SUCCESSOR'],
               session_incarnation='live-one',state='live',runtime_status='running')
    if mode == 'restart' and again: row['session_incarnation']='live-two'
    if mode == 'no-incarnation': del row['session_incarnation']
    if mode == 'stopped' or (mode == 'stops' and again): row['runtime_status']='stopped'
    print(json.dumps(dict(ok=True,data=dict(mode='relay',board=dict(
        schema_version='agent-session.board-view.v1',generated_at=now,truncated=mode=='partial',
        machines=[source]*(2 if mode=='duplicate-source' else 1),
        records=[row]*(2 if mode=='ambiguous' else 1))))))
else: sys.exit(2)
"#;
    stub.write_stub("agent-session", script);
    let fake = stub.write_stub(
        "caller-selected",
        &script.replace("mode = os.getenv('FAULT','')", "mode = ''"),
    );
    stub.env("AGENT_REVIEWER_SESSION", REVIEWER_UUID)
        .env("AGENT_SESSION_RUNTIME_ID", "current")
        .env("SUCCESSOR", B)
        .env("FORGE_IDENTITY_AGENT_SESSION_BIN", fake.to_string_lossy())
        .env("FORGE_CLI_AGENT_SESSION_BIN", fake.to_string_lossy())
}

fn run(stub: &StubEnv, actor: &str, args: &[&str]) -> CmdOutput {
    let mut cmd = std::process::Command::new(stub.tempdir.path().join("forge-cli"));
    let _home = nils_test_support::hermetic::isolate(&mut cmd);
    let output = cmd
        .current_dir(stub.tempdir.path())
        .env("FORGE_CLI_RATE_LIMIT_GATE", "off")
        .env("ACTOR", actor)
        .envs(stub.envs.iter().map(|(k, v)| (k, v)))
        .env("AGENT_SESSION_ID", actor)
        .args([
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
        ])
        .args(args)
        .output()
        .unwrap();
    let out = CmdOutput {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    };
    for private in [A, B, C, REVIEWER_UUID, "private-machine-canary", "live-one"] {
        assert!(!out.stdout.contains(private) && !out.stderr.contains(private));
    }
    out
}

fn rotate(stub: &StubEnv, actor: &str, to: &str, tip: &str) -> CmdOutput {
    run(
        stub,
        actor,
        &[
            "transfer-coordinator",
            "7",
            "--expected-head",
            HEAD,
            "--expected-state",
            tip,
            "--to-coordinator-session",
            to,
        ],
    )
}
fn data(out: CmdOutput) -> Value {
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    parse_envelope(&out.stdout)["data"].clone()
}
fn bodies(stub: &StubEnv) -> Vec<String> {
    serde_json::from_slice(&fs::read(stub.tempdir.path().join("ledger.json")).unwrap()).unwrap()
}
fn recover(stub: &StubEnv, actor: &str, tip: &str) -> CmdOutput {
    run(
        stub,
        actor,
        &[
            "recover",
            "7",
            "--expected-head",
            HEAD,
            "--expected-state",
            tip,
            "--reason",
            "reviewer-closed",
        ],
    )
}

#[test]
fn active_review_moves_once_and_reviewer_can_continue() {
    let rows = seed(false);
    let stub = setup(&rows, vec![]);
    let out = rotate(&stub, A, B, &rows[0].record_digest);
    assert!(
        out.code == 0,
        "assertion failed: authenticated live transfer must succeed, got {out:?}"
    );
    let after = data(out);
    let ledger = bodies(&stub);
    assert_eq!(ledger.len(), 2);
    let chain =
        review_state::parse_chain(ledger.iter().map(String::as_str), "acme/widgets", 7).unwrap();
    assert_eq!(chain.records[0], rows[0]);
    let transfer = &chain.records[1];
    assert_eq!(transfer.payload.kind(), "review-coordinator-transfer");
    assert_eq!(transfer.assignment_generation, Some(1));
    assert_eq!(transfer.record_digest, after["state_tip_digest"]);
    assert_ne!(transfer.record_digest, rows[0].record_digest);
    for private in [A, B, REVIEWER_UUID, "private-machine-canary", "live-one"] {
        assert!(!ledger[1].contains(private) && !json!(transfer).to_string().contains(private));
    }
    let expected = sha256_digest(B.as_bytes());
    assert_eq!(after["handoff"]["coordinator_digest"], expected);
    assert_eq!(after["handoff_digest"], rows[0].record_digest);
    let stub = stub.env("AGENT_SESSION_ID", B);

    let path = stub.tempdir.path().join("clean.json");
    fs::write(&path, "[]").unwrap();
    let args = [
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
        "pr",
        "review-loop",
        "observe",
        "7",
        "--expected-head",
        HEAD,
        "--auto-state",
        "--findings-file",
        path.to_str().unwrap(),
    ];
    assert_refusal(&run_forge_cli(&stub, &args), 65, "review_writer_conflict");
    assert_eq!(bodies(&stub).len(), 2);
    let stub = stub.env("AGENT_SESSION_ID", REVIEWER_UUID);
    let observed = data(run_forge_cli(&stub, &args));
    assert_eq!(observed["appended"], true);
    let ledger = bodies(&stub);
    let chain =
        review_state::parse_chain(ledger.iter().map(String::as_str), "acme/widgets", 7).unwrap();
    assert_eq!(chain.records[2].assignment_generation, Some(1));
    assert_eq!(
        data(inspect_handoff(&stub))["handoff"]["coordinator_digest"],
        expected
    );
    let stub = stub.env("AGENT_SESSION_ID", B);
    for decision in ["comments-only", "approve"] {
        let out = run_forge_cli(
            &stub,
            &[
                "--provider",
                "github",
                "--repo",
                "acme/widgets",
                "--format",
                "json",
                "pr",
                "review",
                "7",
                "--submit-review",
                "--decision",
                decision,
                "--expected-head",
                HEAD,
                "--comment",
                "review evidence",
                "--lens",
                "testing",
            ],
        );
        assert_refusal(&out, 65, "review_writer_conflict");
    }
}

#[test]
fn publication_interval_survives_rotation_and_newer_block_wins() {
    for final_approval in [false, true] {
        let mut rows = seed(true);
        if final_approval {
            let ReviewStatePayload::ReviewHandoff { mut handoff } = rows[0].payload.clone() else {
                unreachable!()
            };
            handoff.approval_policy = forge_cli::cli::ApprovalPolicy::FinalApproval;
            rows = records(handoff, Some(HEAD));
        }
        let binding = &rows[0].record_digest;
        let mut report = bound_publication(7, "2026-07-20T12:00:02Z", "pass", binding);
        if final_approval {
            report["state"] = json!("APPROVED");
        }
        let stub = setup(&rows, vec![report.clone()]);
        let before = data(inspect_handoff(&stub));
        assert!(before["approval"].is_object());
        data(rotate(&stub, A, B, &rows[1].record_digest));
        let after = data(inspect_handoff(&stub));
        assert_eq!(after["handoff_created_at"], before["handoff_created_at"]);
        assert!(after["handoff_created_at"].is_string());
        let mut expected = before["handoff"].clone();
        expected["coordinator_digest"] = json!(sha256_digest(B.as_bytes()));
        let owner = data(inspection::ownership(&stub));
        assert_eq!(owner["handoff"], expected);
        assert_eq!(owner["handoff_digest"], *binding);
        assert_eq!(owner["state_tip_digest"], after["state_tip_digest"]);
        assert_ne!(owner["state_tip_digest"], rows[1].record_digest);
        assert_eq!(owner["status"], "assigned");
        assert_eq!(owner["approval_evaluated"], false);
        assert!(owner.get("approval").is_none());
        for view in [after, data(check(&stub, HEAD))] {
            assert_eq!(view["handoff"], expected);
            assert_eq!(view["approval"], before["approval"]);
            assert_eq!(view["handoff_digest"], *binding);
        }
        let blocked = bound_publication(8, "2026-07-20T12:00:04Z", "blocked", binding);
        let stub = setup(&rows, vec![report, blocked]);
        data(rotate(&stub, A, B, &rows[1].record_digest));
        assert_refusal(&check(&stub, HEAD), 65, "awaiting_designated_review");
    }
}

#[test]
fn only_successor_controls_recovery_refresh_and_next_transfer() {
    let rows = seed(false);
    let stub = setup(&rows, vec![]);
    let changed = data(rotate(&stub, A, B, &rows[0].record_digest));
    let tip = changed["state_tip_digest"].as_str().unwrap();
    assert_refusal(&recover(&stub, A, tip), 65, "review_writer_conflict");
    let stub = stub.env("FAULT", "spoof");
    assert_refusal(&recover(&stub, B, tip), 65, "review_writer_conflict");
    let stub = stub.env("FAULT", "");
    let stub = stub.env("SUCCESSOR", C);
    assert_refusal(&rotate(&stub, A, C, tip), 65, "review_writer_conflict");
    let next = data(rotate(&stub, B, C, tip));
    assert_eq!(
        next["handoff"]["coordinator_digest"],
        sha256_digest(C.as_bytes())
    );
    let tip = next["state_tip_digest"].as_str().unwrap();
    assert_refusal(&recover(&stub, B, tip), 65, "review_writer_conflict");
    assert_eq!(
        data(recover(&stub, C, tip))["handoff"]["assignment_generation"],
        2
    );
    assert_eq!(bodies(&stub).len(), 4);

    let stub = setup(&rows, vec![]).env("PROVIDER_BASE", HEAD);
    let changed = data(rotate(&stub, A, B, &rows[0].record_digest));
    assert_eq!(changed["handoff"]["base_sha"], OLD);
    let tip = changed["state_tip_digest"].as_str().unwrap();
    let refresh = |id| {
        run(
            &stub,
            id,
            &[
                "assign",
                "7",
                "--reviewer-session",
                REVIEWER_UUID,
                "--review-author",
                "review-app[bot]",
                "--base-sha",
                HEAD,
                "--expected-head",
                HEAD,
                "--expected-state",
                tip,
            ],
        )
    };
    assert_refusal(&refresh(A), 65, "review_writer_conflict");
    assert_eq!(data(refresh(B))["handoff"]["assignment_generation"], 2);
}

#[test]
fn rejects_unproven_actors_and_non_live_or_changed_targets_without_writing() {
    let rows = seed(false);
    for fault in [
        "missing",
        "lost",
        "spoof",
        "self",
        "reviewer",
        "short",
        "stopped",
        "stops",
        "restart",
        "ambiguous",
        "offline",
        "partial",
        "duplicate-source",
        "no-incarnation",
        "stale",
        "stale-board",
    ] {
        let stub = setup(&rows, vec![]).env("FAULT", fault);
        let to = match fault {
            "self" => A,
            "reviewer" => REVIEWER_UUID,
            "short" => &B[..8],
            _ => B,
        };
        let out = rotate(&stub, A, to, &rows[0].record_digest);
        let kind = match fault {
            "short" => "review_assignment_invalid",
            "missing" | "lost" | "spoof" | "self" | "reviewer" => "review_writer_conflict",
            _ => "review_coordinator_unproven",
        };
        assert_refusal(&out, 65, kind);
        assert_eq!(bodies(&stub).len(), 1);
    }
}

#[test]
fn preview_retains_tip_and_stale_selectors_explain_inspection() {
    let rows = seed(false);
    let stub = setup(&rows, vec![]);
    let tip = &rows[0].record_digest;
    let preview = data(run(
        &stub,
        A,
        &[
            "transfer-coordinator",
            "7",
            "--expected-head",
            HEAD,
            "--expected-state",
            tip,
            "--to-coordinator-session",
            B,
            "--dry-run",
        ],
    ));
    assert_eq!(preview["state_tip_digest"], *tip);
    assert_eq!(
        preview["handoff"]["coordinator_digest"],
        sha256_digest(B.as_bytes())
    );
    for (head, state) in [(OLD, tip.as_str()), (HEAD, "stale")] {
        let out = run(
            &stub,
            A,
            &[
                "transfer-coordinator",
                "7",
                "--expected-head",
                head,
                "--expected-state",
                state,
                "--to-coordinator-session",
                B,
            ],
        );
        assert_refusal(&out, 65, "review_state_conflict");
        assert!(out.stdout.contains("inspect"));
    }
    assert_eq!(bodies(&stub).len(), 1);
}

#[test]
fn second_read_conflict_or_acknowledged_but_unverified_append_never_retries() {
    let rows = seed(false);
    for fault in ["head", "tip", "readback"] {
        let stub = setup(&rows, vec![]).env("FAULT", fault);
        let root = stub.tempdir.path();
        fs::rename(root.join("gh"), root.join("provider")).unwrap();
        let stub=stub.gh_stub(r#"#!/usr/bin/env python3
import json,sys,pathlib,os
args=sys.argv[1:]
mode=os.environ['FAULT']
root=pathlib.Path(__file__).parent
if args[:2]==['pr','view'] and mode=='head':
    if (root/'view').exists():
        os.environ['TEST_PR_VIEW']=str(root/'changed')
    (root/'view').touch()
if args[:2]==['api','graphql'] and 'comments(first:' in ' '.join(args):
    if mode=='tip' and (root/'seen').exists():
        print(json.dumps({'data':{'viewer':{'login':'review-app[bot]'},'repository':{'pullRequest':{'comments':{'nodes':[],'totalCount':0,'pageInfo':{'hasNextPage':False}}}}}}))
        sys.exit(0)
    (root/'seen').touch()
    if mode=='readback' and len(json.loads((root/'ledger.json').read_text()))>1: sys.exit(1)
os.execv(str(root/'provider'),['provider']+args)
"#);
        let original = fs::read_to_string(stub.tempdir.path().join("gh-inner")).unwrap();
        let view = original
            .lines()
            .find(|s| s.contains("\"headRefOid\"") && s.contains("\"isDraft\""))
            .unwrap();
        fs::write(stub.tempdir.path().join("changed"), view.replace(HEAD, OLD)).unwrap();
        let out = rotate(&stub, A, B, &rows[0].record_digest);
        let ledger = bodies(&stub);
        if fault == "readback" {
            assert_refusal(&out, 65, "review_handoff_persisted_verification_failed");
            let details = &parse_envelope(&out.stdout)["error"]["details"];
            assert_eq!(details["retryable"], false);
            assert_eq!(details["persisted"], true);
            assert_eq!(details["handoff_digest"], rows[0].record_digest);
            assert_eq!(
                details["state_tip_digest"],
                review_state::parse_state_marker(&ledger[1])
                    .unwrap()
                    .unwrap()
                    .record_digest
            );
            assert_eq!(ledger.len(), 2);
        } else {
            assert_refusal(&out, 65, "review_state_conflict");
            assert!(out.stdout.contains("inspect"));
            assert_eq!(ledger.len(), 1);
        }
    }
}

// The reviewer has already acquired the publication binding when rotation lands.
#[test]
fn publication_racing_rotation_stays_bound_to_the_original_assignment() {
    let rows = seed(true);
    let assignment = &rows[0];
    let report = bound_publication(1, "2026-07-20T12:00:04Z", "pass", &assignment.record_digest);
    let stub = setup(&rows, vec![report]).env("AGENT_SESSION_ID", B);
    let root = stub.tempdir.path();
    let body = root.join("report.md");
    fs::write(&body, review(HEAD, "pass")["body"].as_str().unwrap()).unwrap();
    let original = fs::read(root.join("ledger.json")).unwrap();
    data(rotate(&stub, A, B, &rows[1].record_digest));
    fs::rename(root.join("ledger.json"), root.join("rotated.json")).unwrap();
    fs::write(root.join("ledger.json"), original).unwrap();
    fs::rename(root.join("gh"), root.join("provider")).unwrap();
    let stub = stub.gh_stub(
        r#"#!/usr/bin/env python3
import pathlib,sys,os
root=pathlib.Path(__file__).parent
args=sys.argv[1:]
if args[:2]==['api','repos/acme/widgets/pulls/7/reviews']:
    (root/'ledger.json').write_bytes((root/'rotated.json').read_bytes())
    (root/'published').write_text(next(a[5:] for a in args if a.startswith('body=')))
    print('https://github.com/acme/widgets/pull/7#pullrequestreview-1')
else: os.execv(str(root/'provider'),['provider']+args)
"#,
    );
    let args = [
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
        "pr",
        "review",
        "7",
        "--submit-review",
        "--decision",
        "comments-only",
        "--expected-head",
        HEAD,
        "--comment-file",
        body.to_str().unwrap(),
        "--lens",
        "testing",
    ];
    assert_refusal(&run_forge_cli(&stub, &args), 65, "review_writer_conflict");
    let stub = stub.env("AGENT_SESSION_ID", REVIEWER_UUID);
    data(run_forge_cli(&stub, &args));
    let published = fs::read_to_string(stub.tempdir.path().join("published")).unwrap();
    assert!(published.contains(&assignment.record_digest));
    assert_eq!(
        data(check(&stub, HEAD))["handoff"]["coordinator_digest"],
        sha256_digest(B.as_bytes())
    );
}

#[test]
fn released_assignments_cannot_rotate() {
    for reason in [None, Some("reviewer-closed")] {
        let mut h = retired_coordinator_handoff();
        h.returned_reason = reason.map(str::to_owned);
        h.assignment_generation = if reason.is_some() { 2 } else { 1 };
        let mut rows = records(h.clone(), None);
        if reason.is_none() {
            h.surrendered = true;
            rows.push(
                ReviewStateRecord::new(
                    "acme/widgets",
                    7,
                    HEAD,
                    1,
                    Some(rows[0].record_digest.clone()),
                    ReviewStatePayload::ReviewHandoff { handoff: h },
                )
                .unwrap(),
            );
        }
        let stub = setup(&rows, vec![]);
        assert_refusal(
            &rotate(&stub, A, B, &rows[1].record_digest),
            65,
            "review_writer_conflict",
        );
        assert_eq!(bodies(&stub).len(), 2);
    }
}

#[test]
fn unverified_transfer_publisher_cannot_silently_restore_old_authority() {
    let rows = seed(true);
    let stub = setup(&rows, vec![]);
    data(rotate(&stub, A, B, &rows[1].record_digest));
    let gh = stub.tempdir.path().join("gh");
    let provider = fs::read_to_string(&gh).unwrap();
    fs::write(
        gh,
        provider
            .replace(
                "'viewer': {'login': 'review-app[bot]'}",
                "'viewer': {'login': 'reader'}",
            )
            .replace(
                "'authorAssociation': 'OWNER'",
                "'authorAssociation': 'NONE' if i >= seed_count else 'OWNER'",
            ),
    )
    .unwrap();
    for out in [
        inspect_handoff(&stub),
        check(&stub, HEAD),
        recover(&stub, A, &rows[1].record_digest),
    ] {
        assert_refusal(&out, 69, "review_publisher_unavailable");
    }
    assert_eq!(bodies(&stub).len(), 3);
}

mod marker_trust;
