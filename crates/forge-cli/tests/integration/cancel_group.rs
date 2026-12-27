use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};

fn queue(head: &str) -> Value {
    json!({"data":{"repository":{"mergeQueue":{"entries":{
        "totalCount":2, "pageInfo":{"hasNextPage":false},
        "nodes":[{"headCommit":{"oid":PR_HEAD}},{"headCommit":{"oid":head}}]
    }}}}})
}

fn group(reply: Value) -> StubEnv {
    fixture()
        .env("RUN_EVENT", "merge_group")
        .env("RUN_PRS", "[]")
        .env(
            "RUN_BRANCH",
            format!("gh-readonly-queue/release/next/pr-7-{PR_HEAD}"),
        )
        .env("QUEUE", reply.to_string())
}

fn cancel(stub: &StubEnv) -> super::super::support::CmdOutput {
    run_forge_cli(
        stub,
        &[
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
            RUN_HEAD,
            "--receipt-timeout-secs",
            "0",
        ],
    )
}

#[test]
fn superseded_group_requests_one_cancel() {
    for (lag, expected) in [("", "cancelled"), ("yes", "pending")] {
        let stub = group(queue(&"c".repeat(40))).env("CANCEL_LAG", lag);
        let out = cancel(&stub);
        assert_eq!(
            out.code, 0,
            "superseded group must accept cancellation: {} {}",
            out.stdout, out.stderr
        );
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data["run_id"], 42);
        assert_eq!(data["run_head_sha"], RUN_HEAD);
        assert_eq!(data["cancel_requested"], true);
        assert_eq!(data["outcome"], expected);
        assert_eq!(
            calls(&stub),
            "GET repos/example/widget/actions/runs/42\nQUEUE\nPOST repos/example/widget/actions/runs/42/cancel\nGET repos/example/widget/actions/runs/42\n"
        );
    }
}

#[test]
fn unbuilt_entry_has_no_commit_to_match() {
    let mut reply = queue(&"c".repeat(40));
    reply["data"]["repository"]["mergeQueue"]["entries"]["nodes"][0] =
        json!({"state":"UNMERGEABLE","headCommit":null});
    let stub = group(reply.clone());
    let out = cancel(&stub);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(posts(&stub).lines().count(), 1);

    reply["data"]["repository"]["mergeQueue"]["entries"]["nodes"][1]["headCommit"]["oid"] =
        json!(RUN_HEAD);
    let stub = group(reply);
    let out = cancel(&stub);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "merge_group_live"
    );
    assert!(posts(&stub).is_empty());
}

#[test]
fn missing_or_malformed_head_commit_blocks_cancellation() {
    for node in [
        json!({}),
        json!({"headCommit":{}}),
        json!({"headCommit":false}),
    ] {
        let mut reply = queue(&"c".repeat(40));
        reply["data"]["repository"]["mergeQueue"]["entries"]["nodes"][0] = node;
        let stub = group(reply);
        let out = cancel(&stub);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "merge_queue_unavailable"
        );
        assert!(posts(&stub).is_empty());
    }
}

#[test]
fn refuse_live_or_unproven_group_without_a_write() {
    let valid = queue(&"c".repeat(40));
    let mut more = valid.clone();
    more["data"]["repository"]["mergeQueue"]["entries"]["pageInfo"]["hasNextPage"] = json!(true);
    let mut short = valid.clone();
    short["data"]["repository"]["mergeQueue"]["entries"]["totalCount"] = json!(3);
    let mut errors = valid.clone();
    errors["errors"] = json!([{"message":"partial result"}]);
    for stub in [
        group(queue(RUN_HEAD)),
        group(more),
        group(short),
        group(errors),
        group(queue("")),
        group(Value::Null),
        group(valid.clone()).env("QUEUE", "broken"),
        group(valid.clone()).env("RUN_EVENT", "pull_request"),
        group(valid.clone()).env("RUN_BRANCH", "feature"),
        group(valid).env("RUN_SHA", PR_HEAD),
    ] {
        let out = cancel(&stub);
        assert_ne!(out.code, 0, "{}", out.stdout);
        assert!(posts(&stub).is_empty());
    }
}
