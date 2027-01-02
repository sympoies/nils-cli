//! Exercise live merge-group cancellation only through a fake GitHub provider.
use super::support::{CmdOutput, StubEnv, parse_envelope, run_forge_cli};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const REASON: &str = "required gate failed";
const LIVE: &[&str] = &["--failed-required-check", "--reason", REASON];

const GH: &str = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
path = next((a for a in args if a.startswith('repos/')), '')
run = 'repos/example/widget/actions/runs/42'
fixture = json.loads(os.environ['FIXTURE'])
log = Path(os.environ['LOG'])
calls = log.read_text().splitlines() if log.exists() else []
def record(key):
    with log.open('a') as f: print(key, file=f)
if 'POST' in args or 'mutation' in ' '.join(args):
    record('POST ' + path)
    sys.exit(1 if fixture.get('write_error') else 0)
if args[:2] == ['api','graphql']:
    key = 'queue'
    assert 'base=release/next' in args and 'ref=refs/heads/release/next' in args
    assert all(s in ' '.join(args) for s in ['pullRequest','headCommit','requiredStatusChecks','requiresStatusChecks'])
elif path == run:
    key = 'run'
elif path == run + '/attempts/2/jobs?per_page=100':
    key = 'jobs'
elif path == 'repos/example/widget/commits/' + 'a'*40 + '/check-runs?filter=latest&per_page=100':
    key = 'checks'
elif path == 'repos/example/widget/rules/branches/release%2Fnext?per_page=100':
    key = 'rules'
else:
    record('unexpected ' + path)
    sys.exit(9)
if key in ['jobs','rules','checks']:
    assert '--paginate' in args and '--slurp' in args
record(key)
if 'POST ' + run + '/cancel' in calls:
    reply = fixture['receipt']
else:
    reply = fixture['second' if key in calls else 'first'][key]
if reply is None: sys.exit(1)
print(json.dumps(reply))
"#;

fn fixture() -> Value {
    let run = json!({"id":42,"run_attempt":2,"event":"merge_group","head_sha":SHA,
        "head_branch":format!("gh-readonly-queue/release/next/pr-7-{OTHER}"),
        "head_repository":{"full_name":"example/widget"},"status":"in_progress","conclusion":null,
        "html_url":"https://github.com/example/widget/actions/runs/42","pull_requests":[]});
    let url = "https://api.github.com/repos/example/widget/check-runs/81";
    let first = json!({
        "run":run,
        "queue":{"data":{"repository":{
            "ref":{"branchProtectionRule":null},
            "mergeQueue":{"entries":{"totalCount":1,"pageInfo":{"hasNextPage":false},
                "nodes":[{"id":"entry","pullRequest":{"number":7},"headCommit":{"oid":SHA}}]}}
        }}},
        "rules":[[{"type":"required_status_checks","parameters":{
            "required_status_checks":[{"context":"test","integration_id":5}]}}]],
        "jobs":[{"total_count":1,"jobs":[{"id":8,"run_id":42,"run_attempt":2,"head_sha":SHA,
            "name":"test","check_run_url":url,"status":"completed","conclusion":"failure"}]}],
        "checks":[{"total_count":1,"check_runs":[{"id":81,"url":url,"head_sha":SHA,
            "name":"test","app":{"id":5},"status":"completed","conclusion":"failure"}]}]
    });
    let mut receipt = run;
    receipt["status"] = json!("completed");
    receipt["conclusion"] = json!("cancelled");
    json!({"first":first,"second":first,"receipt":receipt})
}

fn invoke(fixture: &Value, extra: &[&str]) -> (CmdOutput, String) {
    let stub = StubEnv::new().gh_stub(GH);
    let log = stub.tempdir.path().join("calls");
    let stub = stub
        .env("FIXTURE", fixture.to_string())
        .env("LOG", log.to_str().unwrap());
    let mut args = vec![
        "--provider",
        "github",
        "--repo",
        "example/widget",
        "--format",
        "json",
        "run",
        "cancel",
        "42",
        "--merge-group",
        "--expected-head",
        SHA,
        "--receipt-timeout-secs",
        "0",
    ];
    args.extend_from_slice(extra);
    (
        run_forge_cli(&stub, &args),
        fs::read_to_string(log).unwrap_or_default(),
    )
}

#[test]
fn live_failure_receipt_and_single_write() {
    let (out, calls) = invoke(&fixture(), LIVE);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["run_id"], 42);
    assert_eq!(data["run_head_sha"], SHA);
    assert_eq!(data["pr"], 7);
    assert_eq!(data["failed_required_check"], "test");
    assert_eq!(data["reason"], REASON);
    assert_eq!(data["outcome"], "cancelled");
    assert_eq!(
        calls,
        "run\nrules\njobs\nqueue\nchecks\nrules\njobs\nqueue\nchecks\nrun\nPOST repos/example/widget/actions/runs/42/cancel\nrun\n"
    );
}

#[test]
fn queued_live_failure_cancels_once() {
    let mut f = fixture();
    for phase in ["first", "second"] {
        f[phase]["run"]["status"] = json!("queued");
    }
    let (out, calls) = invoke(&f, LIVE);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["prior_status"], "queued");
    assert_eq!(data["outcome"], "cancelled");
    assert_eq!(data["failed_required_check"], "test");
    assert_eq!(calls.matches("POST ").count(), 1);
    assert!(calls.ends_with("run\nPOST repos/example/widget/actions/runs/42/cancel\nrun\n"));
}

#[test]
fn branch_protection_can_require_a_check() {
    let mut f = fixture();
    for phase in ["first", "second"] {
        f[phase]["rules"] = json!([[]]);
        f[phase]["queue"]["data"]["repository"]["ref"]["branchProtectionRule"] = json!({"requiresStatusChecks":true,"requiredStatusChecks":[{"context":"test","app":null}]});
    }
    assert_eq!(invoke(&f, LIVE).0.code, 0);
}

#[test]
fn later_rules_pages_can_require_a_check() {
    let mut f = fixture();
    for phase in ["first", "second"] {
        f[phase]["rules"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!([{"type":"deletion"}]));
    }
    assert_eq!(invoke(&f, LIVE).0.code, 0);
}

#[test]
fn live_reason_and_opt_in_are_mandatory() {
    let (out, calls) = invoke(&fixture(), &["--failed-required-check"]);
    assert_eq!(out.code, 64);
    assert_eq!(parse_envelope(&out.stdout)["error"]["code"], "parse-error");
    assert!(calls.is_empty());
    for args in [
        &["--reason", "why"][..],
        &["--current-head", "--reason", "why"],
        &[
            "--failed-required-check",
            "--force-running",
            "--reason",
            "why",
        ],
    ] {
        let (out, calls) = invoke(&fixture(), args);
        assert_eq!(out.code, 64);
        assert!(calls.is_empty());
    }
}

#[test]
fn rejects_invalid_reasons() {
    let mut missed = Vec::new();
    for reason in [" ", &"x".repeat(2001), "Bearer example"] {
        let (out, calls) = invoke(&fixture(), &["--failed-required-check", "--reason", reason]);
        if !out.stdout.contains("reason_invalid") {
            missed.push(reason.len());
        }
        assert!(calls.is_empty());
    }
    assert_eq!(missed, Vec::<usize>::new());
}

fn refused(f: &Value, expected: &str) -> bool {
    let (out, calls) = invoke(f, LIVE);
    assert!(!calls.contains("POST"), "{calls}");
    assert!(!calls.contains("unexpected"), "{calls}");
    out.code != 0 && parse_envelope(&out.stdout)["error"]["code"] == expected
}

#[test]
fn only_a_completed_required_failure_counts() {
    let mut missed = Vec::new();
    for result in [
        "cancelled",
        "skipped",
        "neutral",
        "timed_out",
        "stale",
        "success",
        "pending",
        "missing",
        "partition",
    ] {
        let mut f = fixture();
        let before = &mut f["first"];
        for (key, rows) in [("checks", "check_runs"), ("jobs", "jobs")] {
            let row = &mut before[key][0][rows][0];
            match result {
                "partition" => row["name"] = json!("macOS partition 2/2"),
                "pending" => {
                    row["status"] = json!("in_progress");
                    row["conclusion"] = Value::Null;
                }
                "missing" => {
                    row.as_object_mut().unwrap().remove("conclusion");
                }
                _ => row["conclusion"] = json!(result),
            }
        }
        if result == "cancelled" {
            let mut retry = before["checks"][0]["check_runs"][0].clone();
            retry["id"] = json!(82);
            retry["url"] = json!("https://api.github.com/repos/example/widget/check-runs/82");
            retry["status"] = json!("queued");
            retry["conclusion"] = Value::Null;
            before["checks"][0]["check_runs"]
                .as_array_mut()
                .unwrap()
                .push(retry);
            before["checks"][0]["total_count"] = json!(2);
        }
        if !refused(&f, "required_failure_unproven") {
            missed.push(result);
        }
    }
    assert_eq!(missed, Vec::<&str>::new());
}

#[test]
fn refuses_incomplete_or_changed_evidence() {
    let unproven = "required_failure_unproven";
    let changed = "run_attempt_changed";
    let unreadable = "backend_error";
    let mut missed = Vec::new();
    for (path, value, code) in [
        ("/first/run/head_repository", Value::Null, changed),
        (
            "/second/queue/data/repository/mergeQueue/entries/nodes/0/id",
            json!("new"),
            "merge_group_changed",
        ),
        (
            "/second/queue/data/repository/mergeQueue/entries/nodes/0/pullRequest",
            Value::Null,
            "merge_queue_unavailable",
        ),
        (
            "/second/rules/0/0/parameters/required_status_checks/0/integration_id",
            json!("unknown"),
            unproven,
        ),
        ("/second/jobs/0/jobs/0/id", json!(55), "merge_group_changed"),
        ("/second/checks/0/check_runs/0/id", json!(83), unproven),
        ("/first/run/head_sha", json!(OTHER), "run_head_mismatch"),
        ("/first/run/run_attempt", Value::Null, changed),
        ("/second/run/run_attempt", json!(3), changed),
        ("/second/run/status", json!("waiting"), changed),
        ("/second/run/conclusion", json!("failure"), changed),
        ("/second/run/head_sha", json!(OTHER), changed),
        ("/second/run", Value::Null, unreadable),
        (
            "/second/queue/data/repository/mergeQueue/entries/pageInfo/hasNextPage",
            json!(true),
            "merge_queue_unavailable",
        ),
        (
            "/second/queue/data/repository/mergeQueue/entries/nodes/0/headCommit/oid",
            json!(OTHER),
            "merge_group_not_unique",
        ),
        (
            "/second/queue/data/repository/mergeQueue/entries/nodes/0/pullRequest/number",
            json!(9),
            "merge_group_changed",
        ),
        ("/second/queue/data/repository/ref", Value::Null, unproven),
        ("/second/queue", Value::Null, unreadable),
        ("/second/rules", Value::Null, unreadable),
        ("/second/rules/0/0/parameters", Value::Null, unproven),
        ("/second/rules", json!([[]]), unproven),
        ("/first/jobs/0/jobs/0/run_id", json!(43), unproven),
        ("/first/jobs/0/jobs/0/run_attempt", json!(1), unproven),
        ("/first/jobs/0/jobs/0/head_sha", json!(OTHER), unproven),
        (
            "/first/jobs/0/jobs/0/check_run_url",
            json!("unrelated"),
            unproven,
        ),
        ("/first/jobs/0/total_count", json!(2), unproven),
        ("/second/jobs", Value::Null, unreadable),
        (
            "/first/checks/0/check_runs/0/head_sha",
            json!(OTHER),
            unproven,
        ),
        ("/first/checks/0/check_runs/0/app/id", json!(6), unproven),
        (
            "/second/checks/0/check_runs/0/status",
            json!("in_progress"),
            unproven,
        ),
        (
            "/second/checks/0/check_runs/0/conclusion",
            json!("success"),
            unproven,
        ),
        ("/second/checks/0/total_count", json!(2), unproven),
        ("/second/checks", Value::Null, unreadable),
    ] {
        let mut f = fixture();
        *f.pointer_mut(path).unwrap() = value;
        if !refused(&f, code) {
            missed.push(path);
        }
    }
    assert_eq!(missed, Vec::<&str>::new());
}

#[test]
fn ambiguous_group_refuses() {
    let mut f = fixture();
    let entries = &mut f["first"]["queue"]["data"]["repository"]["mergeQueue"]["entries"];
    let mut other = entries["nodes"][0].clone();
    other["pullRequest"]["number"] = json!(8);
    entries["nodes"].as_array_mut().unwrap().push(other);
    entries["totalCount"] = json!(2);
    assert!(refused(&f, "merge_group_not_unique"));
}

#[test]
fn competing_check_refuses() {
    let mut f = fixture();
    let page = &mut f["second"]["checks"][0];
    let mut retry = page["check_runs"][0].clone();
    retry["id"] = json!(82);
    retry["url"] = json!("https://api.github.com/repos/example/widget/check-runs/82");
    retry["status"] = json!("queued");
    retry["conclusion"] = Value::Null;
    page["check_runs"].as_array_mut().unwrap().push(retry);
    page["total_count"] = json!(2);
    assert!(refused(&f, "required_failure_unproven"));
}

#[test]
fn ambiguous_write_is_unknown_and_never_replayed() {
    let mut f = fixture();
    f["write_error"] = json!(true);
    let (out, calls) = invoke(&f, LIVE);
    assert!(out.stdout.contains("cancel_unknown"), "{}", out.stdout);
    assert_eq!(calls.matches("POST ").count(), 1);
}

#[test]
fn a_new_attempt_cannot_confirm_cancellation() {
    let mut f = fixture();
    f["receipt"]["run_attempt"] = json!(3);
    let (out, calls) = invoke(&f, LIVE);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["outcome"], "pending");
    assert_eq!(data["receipt_error"], "cancel_receipt_mismatch");
    assert_eq!(calls.matches("POST ").count(), 1);
}
