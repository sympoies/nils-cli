//! Live synthetic writes exercise the assignment persistence boundary.
use super::super::support::parse_envelope;
use super::{HEAD, OLD, REVIEWER_UUID, assign_handoff, fixture, inspect_handoff, writable_ledger};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::fs;

#[test]
fn assignment_readback_failure_reports_persisted_tip_without_retrying() {
    for failure in ["unavailable", "not-visible"] {
        let stub =
            writable_ledger(fixture(HEAD, &[], vec![]), &[]).env("AGENT_REVIEWER_SESSION", "");
        let root = stub.tempdir.path();
        fs::rename(root.join("gh"), root.join("writable-gh")).unwrap();
        let stub = stub.gh_stub(&format!(r#"#!/usr/bin/env python3
import json, os, pathlib, sys
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
if args[:2] == ['api', 'graphql'] and any('comments(first:' in a for a in args) and json.loads((root / 'ledger.json').read_text()) and not (root / 'failed-readback').exists():
    (root / 'failed-readback').touch()
    if {failure:?} == 'unavailable':
        print('provider read unavailable', file=sys.stderr)
        sys.exit(1)
    print(json.dumps({{'data': {{'viewer': {{'login': 'review-app[bot]'}}, 'repository': {{'pullRequest': {{'comments': {{'nodes': [], 'pageInfo': {{'hasNextPage': False, 'endCursor': None}}}}}}}}}}}}))
else:
    os.execv(str(root / 'writable-gh'), [str(root / 'writable-gh')] + args)
"#));
        let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
        let inspected = inspect_handoff(&stub);
        assert_eq!(
            inspected.code, 0,
            "{} {}",
            inspected.stdout, inspected.stderr
        );
        let persisted = parse_envelope(&inspected.stdout)["data"].clone();
        assert_eq!(persisted["handoff"]["assignment_generation"], 1);
        assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
        let error = parse_envelope(&out.stdout)["error"].clone();
        assert_eq!(
            error["code"],
            "review_handoff_persisted_verification_failed"
        );
        assert_eq!(error["details"]["persisted"], true);
        assert_eq!(error["details"]["retryable"], false);
        assert_eq!(
            error["details"]["state_tip_digest"],
            persisted["state_tip_digest"]
        );
        assert_eq!(
            error["details"]["handoff_digest"],
            persisted["handoff_digest"]
        );
        assert!(error["message"].as_str().unwrap().contains("persisted"));
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains(persisted["state_tip_digest"].as_str().unwrap())
        );
        let bodies: Vec<String> = serde_json::from_str(
            &fs::read_to_string(stub.tempdir.path().join("ledger.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(bodies.len(), 1);
    }
}

#[test]
fn lost_assignment_reply_with_partial_readback_reports_unknown_persistence() {
    let stub = writable_ledger(fixture(HEAD, &[], vec![]), &[]).env("AGENT_REVIEWER_SESSION", "");
    let root = stub.tempdir.path();
    fs::rename(root.join("gh"), root.join("writable-gh")).unwrap();
    let stub = stub.gh_stub(
        r#"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
cmd = [str(root / 'writable-gh')] + args
lost = root / 'lost-reply'
if args[:2] == ['api', 'repos/acme/widgets/issues/7/comments']:
    subprocess.check_call(cmd, stdout=subprocess.DEVNULL)
    lost.touch()
    print('private-post-diagnostic', file=sys.stderr)
    sys.exit(1)
if lost.exists() and args[:2] == ['api', 'graphql'] and any('comments(first:' in a for a in args):
    lost.unlink()
    print(json.dumps({'data': {}, 'errors': [{'message': 'private-read-diagnostic'}]}))
else:
    os.execv(cmd[0], cmd)
"#,
    );
    let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    let inspected = inspect_handoff(&stub);
    assert_eq!(inspected.code, 0);
    let persisted = &parse_envelope(&inspected.stdout)["data"];
    assert_eq!(persisted["handoff"]["assignment_generation"], 1);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "review_handoff_unconfirmed");
    assert_eq!(out.code, 69);
    let details = &error["details"];
    assert_eq!(details.get("persisted"), Some(&Value::Null));
    assert_eq!(details["candidate_digest"], persisted["handoff_digest"]);
    assert_eq!(
        details["cause"],
        serde_json::json!({"code": "review_state_snapshot_incomplete"})
    );
    assert_eq!(details["retryable"], false);
    assert_eq!(details["next_action"], "inspect_review_handoff");
    for diagnostic in ["private-post-diagnostic", "private-read-diagnostic"] {
        assert!(!out.stdout.contains(diagnostic) && !out.stderr.contains(diagnostic));
    }

    let replay = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    assert_eq!(replay.code, 0);
    let data = &parse_envelope(&replay.stdout)["data"];
    assert_eq!(data["handoff_digest"], persisted["handoff_digest"]);
    assert_eq!(data["handoff_created_at"], "2026-07-20T12:00:03Z");
    let bodies: Vec<String> =
        serde_json::from_slice(&fs::read(stub.tempdir.path().join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(bodies.len(), 1);
}

#[test]
fn genesis_assignment_returns_the_persisted_tip() {
    let stub = writable_ledger(fixture(HEAD, &[], vec![]), &[]).env("AGENT_REVIEWER_SESSION", "");
    let before = inspect_handoff(&stub);
    assert_eq!(before.code, 0, "{} {}", before.stdout, before.stderr);
    assert_eq!(
        parse_envelope(&before.stdout)["data"]["status"],
        "unassigned"
    );
    assert_eq!(
        parse_envelope(&before.stdout)["data"]["state_tip_digest"],
        Value::Null
    );

    let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    // Check the provider state even if the command reported an error.
    let inspected = inspect_handoff(&stub);
    assert_eq!(
        inspected.code, 0,
        "{} {}",
        inspected.stdout, inspected.stderr
    );
    let persisted = parse_envelope(&inspected.stdout)["data"].clone();
    assert_eq!(persisted["handoff"]["assignment_generation"], 1);
    assert_eq!(persisted["handoff"]["assigned_head"], HEAD);
    assert_eq!(persisted["handoff"]["base_sha"], OLD);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout)["data"].clone();
    assert_eq!(data["status"], "awaiting-designated-review");
    assert_eq!(data["state_tip_digest"], persisted["state_tip_digest"]);
    assert_eq!(data["handoff_digest"], persisted["state_tip_digest"]);
    assert_eq!(data["handoff_created_at"], "2026-07-20T12:00:03Z");
    let retry = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    assert_eq!(retry.code, 0, "{}", retry.stdout);
    assert_eq!(parse_envelope(&retry.stdout)["data"], data);
    let ledger: Vec<String> =
        serde_json::from_str(&fs::read_to_string(stub.tempdir.path().join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(ledger.len(), 1);
}

#[test]
fn assignment_retry_matches_the_original_event_across_a_later_observation() {
    let mut h = super::handoff(None);
    h.reviewer_digest = super::review_state::sha256_digest(REVIEWER_UUID.as_bytes());
    for changed in ["actor", "author", "policy"] {
        let mut recorded = h.clone();
        match changed {
            "actor" => {
                recorded.coordinator_digest = super::review_state::sha256_digest(b"other-worker")
            }
            "author" => recorded.review_author = "other-author".into(),
            _ => recorded.approval_policy = forge_cli::cli::ApprovalPolicy::FinalApproval,
        }
        let different = super::records(recorded, Some(HEAD));
        let stub = fixture(HEAD, &different, vec![]).env("AGENT_REVIEWER_SESSION", "");
        let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
        assert_eq!(out.code, 65, "{changed} {}", out.stdout);
        assert!(
            !fs::read_to_string(stub.tempdir.path().join("calls.log"))
                .unwrap()
                .contains("--method POST")
        );
    }
    let seeded = super::records(h, Some(HEAD));
    let stub = fixture(HEAD, &seeded, vec![]).env("AGENT_REVIEWER_SESSION", "");
    let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["handoff_digest"], seeded[0].record_digest);
    assert_eq!(data["handoff_created_at"], "2026-07-20T12:00:00Z");
    assert_eq!(data["state_tip_digest"], seeded[1].record_digest);
    for (reviewer, tip) in [
        (super::OTHER_COORDINATOR_UUID, "none"),
        (REVIEWER_UUID, &seeded[0].record_digest[..]),
    ] {
        let out = assign_handoff(&stub, reviewer, OLD, tip, false);
        assert_eq!(out.code, 65, "{}", out.stdout);
    }
    assert!(
        !fs::read_to_string(stub.tempdir.path().join("calls.log"))
            .unwrap()
            .contains("--method POST")
    );
}

#[test]
fn dry_run_and_unavailable_comment_time_never_supply_a_durable_time() {
    let stub = writable_ledger(fixture(HEAD, &[], vec![]), &[]).env("AGENT_REVIEWER_SESSION", "");
    let path = stub.tempdir.path().join("gh");
    let script = fs::read_to_string(&path)
        .unwrap()
        .replace("'2026-07-20T12:00:03Z'", "None");
    fs::write(path, script).unwrap();
    for (dry, reason) in [(true, "dry_run"), (false, "unavailable")] {
        let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", dry);
        assert_eq!(out.code, 0, "{}", out.stdout);
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data.get("handoff_created_at"), Some(&Value::Null));
        assert_eq!(data["handoff_created_at_reason"], reason);
        let bodies: Vec<String> =
            serde_json::from_slice(&fs::read(stub.tempdir.path().join("ledger.json")).unwrap())
                .unwrap();
        assert_eq!(bodies.len(), usize::from(!dry));
    }
}

#[test]
fn recovery_retry_requires_the_recorded_reason_and_predecessor() {
    let seeded = super::records(super::handoff(Some("reviewer-closed")), None);
    let stub = writable_ledger(fixture(HEAD, &seeded, vec![]), &seeded);
    for (reason, code) in [("reviewer-declined", 65), ("reviewer-closed", 0)] {
        let out = super::run_forge_cli(
            &stub,
            &[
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
                "--reason",
                reason,
            ],
        );
        assert_eq!(out.code, code, "{}", out.stdout);
        if code == 0 {
            let data = &parse_envelope(&out.stdout)["data"];
            assert_eq!(data["handoff_digest"], seeded[1].record_digest);
            assert_eq!(data["handoff_created_at"], "2026-07-20T12:00:00Z");
        }
    }
    let bodies: Vec<String> =
        serde_json::from_slice(&fs::read(stub.tempdir.path().join("ledger.json")).unwrap())
            .unwrap();
    assert_eq!(bodies.len(), 2);
}

fn throttled_user_assignment(fail_readback: bool) -> (Value, bool) {
    let stub = writable_ledger(fixture(HEAD, &[], vec![]), &[]);
    let root = stub.tempdir.path();
    let config = root.join("xdg-config/forge-cli");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("identity.toml"),
        r#"version = 1
[credentials.writer]
kind = "env"
name = "FIXTURE_WRITER_CREDENTIAL"
[profiles.writer]
expected_login = "writer"
credential = "writer"
commit_name = "Example"
commit_email = "example@example.invalid"
signing_fingerprint = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
operations = ["api_read", "api_write"]
[principals.writer]
profiles = ["writer"]
[[rules]]
id = "writer"
principal = "writer"
repo = "github.com/acme/widgets"
profile = "writer"
"#,
    )
    .unwrap();
    fs::rename(root.join("gh"), root.join("writable-gh")).unwrap();
    let stub = stub
        .gh_stub(
            r#"#!/usr/bin/env python3
import os, pathlib, sys
root = pathlib.Path(__file__).parent
args = sys.argv[1:]
posts = root / 'posts'
if args[:2] == ['api', 'user']:
    print('{"login":"writer"}')
elif args[:2] == ['api', 'repos/acme/widgets/issues/7/comments']:
    if os.environ['GH_TOKEN'] != os.environ['FIXTURE_WRITER_CREDENTIAL']:
        sys.exit(93)
    with posts.open('a') as log: log.write('x')
    print('API rate limit exceeded', file=sys.stderr)
    sys.exit(1)
elif os.getenv('FAIL_READBACK') == 'true' and posts.exists() and 'comments(first:' in ' '.join(args):
    print('{"data":{},"errors":[{"message":"partial"}]}')
else:
    os.execv(root / 'writable-gh', ['gh'] + args)
"#,
        )
        .env("FORGE_IDENTITY_PRINCIPAL", "writer")
        .env("FIXTURE_WRITER_CREDENTIAL", "synthetic-writer")
        .env("AGENT_REVIEWER_SESSION", "")
        .env("FAIL_READBACK", fail_readback.to_string());
    let out = assign_handoff(&stub, REVIEWER_UUID, OLD, "none", false);
    let root = stub.tempdir.path();
    assert_eq!(fs::read_to_string(root.join("posts")).unwrap(), "x");
    assert_eq!(fs::read_to_string(root.join("ledger.json")).unwrap(), "[]");
    let pending = root.join("xdg-state/forge-cli/write-queue/pending");
    let queue_empty = !pending.exists() || fs::read_dir(pending).unwrap().next().is_none();
    (parse_envelope(&out.stdout)["error"].clone(), queue_empty)
}

#[test]
fn throttled_user_assignment_never_queues_the_post() {
    let (error, queue_empty) = throttled_user_assignment(false);
    assert_eq!(error["code"], "backend_rate_limited");
    assert!(queue_empty);
}

#[test]
fn throttled_user_assignment_with_failed_readback_leaves_no_pending_job() {
    let (error, queue_empty) = throttled_user_assignment(true);
    assert!(queue_empty);
    assert_eq!(error["code"], "review_handoff_unconfirmed");
    assert_eq!(
        error["details"]["cause"]["code"],
        "review_state_snapshot_incomplete"
    );
}
