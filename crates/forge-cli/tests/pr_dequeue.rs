//! End-to-end queue fixtures. Every provider request is logged, including unexpected writes.
#[allow(dead_code)]
#[path = "integration/support.rs"]
mod support;

use nils_common::cli_contract::exit;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use support::{StubEnv, parse_envelope, run_forge_cli};

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ACK: &str = r#"{"data":{"dequeuePullRequest":{"mergeQueueEntry":{"id":"ENTRY"}}}}"#;
const GH: &str = r#"#!/bin/sh
if [ "$1 $2" = "api rate_limit" ]; then
  echo '{"resources":{"graphql":{"remaining":4900}}}'
  exit 0
fi
echo "$*" >> calls
case "$*" in
  *'query=query ForgeQueueObservation'*)
    if test -e attempted; then echo "$AFTER"; else echo "$BEFORE"; fi;;
  *'query=mutation '*)
    : > attempted
    case "$ACK" in
      lost) exit 1;;
      denied) echo 'gh: Forbidden (HTTP 403)' >&2; exit 1;;
      throttled) echo 'GraphQL: API rate limit exceeded' >&2; exit 1;;
      *) echo "$ACK";;
    esac;;
  *) exit 99;;
esac
"#;

fn pull(queued: bool) -> Value {
    let entry = queued.then(|| {
        json!({"id":"ENTRY","position":4,"state":"AWAITING_CHECKS",
        "headCommit":{"oid":OTHER},"pullRequest":{"id":"PR_7","headRefOid":HEAD}})
    });
    json!({"id":"PR_7","number":7,"state":"OPEN","headRefOid":HEAD,"isInMergeQueue":queued,
        "mergeQueueEntry":entry,"autoMergeRequest":null,"reviewDecision":"APPROVED","labels":["ready"]})
}

fn invoke(
    before: Value,
    ack: &str,
    after: Value,
    reason: &str,
    dry: bool,
) -> (i32, Value, Vec<String>) {
    let wrap = |pr| json!({"data":{"repository":{"pullRequest":pr}}}).to_string();
    let stub = StubEnv::new()
        .gh_stub(GH)
        .env("BEFORE", wrap(before))
        .env("ACK", ack)
        .env("AFTER", wrap(after))
        .env("FORGE_CLI_RATE_LIMIT_GATE", "on");
    let mut args = vec![
        "pr",
        "dequeue",
        "7",
        "--provider",
        "github",
        "--repo",
        "org/project",
        "--format",
        "json",
        "--expected-head",
        HEAD,
        "--reason",
        reason,
    ];
    if dry {
        args.push("--dry-run");
    }
    let out = run_forge_cli(&stub, &args);
    let log = std::fs::read_to_string(stub.tempdir.path().join("calls")).unwrap_or_default();
    let calls = log.lines().map(str::to_owned).collect();
    assert!(!out.stdout.is_empty(), "{out:?}");
    (out.code, parse_envelope(&out.stdout), calls)
}

#[test]
fn repair_conflict_and_approved_yield_remove_only_the_selected_entry() {
    for (reason, status) in [
        ("repair ready", "FAILING"),
        ("base conflict", "CONFLICTING"),
        ("yield for release", "CLEAN"),
    ] {
        let mut before = pull(true);
        before["mergeStateStatus"] = json!(status);
        let (code, v, calls) = invoke(before, ACK, pull(false), reason, false);
        assert_eq!(code, exit::SUCCESS, "{v}");
        assert_eq!(v["schema_version"], "cli.forge-cli.pr.dequeue.v1");
        let data = &v["data"];
        assert_eq!(data["reason"], reason);
        assert_eq!(data["previous_entry"]["position"], 4);
        assert_eq!(data["observed_head"], HEAD);
        assert_eq!(data["merge_queue"]["queued"], false);
        assert_eq!(data["outcome"], "dequeued");
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0], calls[2]);
        assert!(
            calls[0].contains("pr=7")
                && calls[0].contains("owner=org")
                && calls[0].contains("name=project")
        );
        assert!(
            calls[1].contains("dequeuePullRequest(input:{id:$id})") && calls[1].contains("id=PR_7")
        );
        assert_eq!(calls[1].matches("dequeuePullRequest").count(), 1);
        for forbidden in [
            "expectedHeadOid",
            "updatePullRequest",
            "removeLabels",
            "dismissPullRequestReview",
            "closePullRequest",
            "disablePullRequestAutoMerge",
            "enqueuePullRequest",
            reason,
        ] {
            assert!(!calls[1].contains(forbidden), "{}", calls[1]);
        }
    }
}

#[test]
fn dry_run_describes_verified_membership_without_writing() {
    let (code, v, calls) = invoke(pull(true), ACK, Value::Null, "yield place", true);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["outcome"], "dry_run");
    assert_eq!(v["data"]["merge_queue"]["queued"], true);
    assert_eq!(v["data"]["previous_entry"]["id"], "ENTRY");
    assert_eq!(v["data"]["checks"]["head_matches"], true);
    assert_eq!(calls.len(), 1);
}

#[test]
fn preflight_refusals_and_unknown_reads_do_not_mutate() {
    let mut wrong = pull(true);
    wrong["headRefOid"] = json!(OTHER);
    wrong["mergeQueueEntry"]["headCommit"]["oid"] = json!(HEAD);
    let mut stale = pull(true);
    stale["mergeQueueEntry"]["pullRequest"]["headRefOid"] = json!(OTHER);
    let mut incomplete = pull(false);
    incomplete
        .as_object_mut()
        .unwrap()
        .remove("mergeQueueEntry");
    for (before, kind, code) in [
        (wrong, "head_mismatch", 65),
        (stale, "head_mismatch", 65),
        (pull(false), "not_queued", 65),
        (incomplete, "dequeue_unknown", 69),
        (
            {
                let mut v = pull(false);
                v["state"] = json!("CLOSED");
                v
            },
            "pr_closed",
            65,
        ),
        (
            {
                let mut v = pull(false);
                v["state"] = json!("MERGED");
                v
            },
            "pr_merged",
            65,
        ),
    ] {
        let (actual, v, calls) = invoke(before, ACK, Value::Null, "repair ready", false);
        assert_eq!(actual, code, "{v}");
        assert_eq!(v["error"]["code"], kind);
        assert_eq!(calls.len(), 1);
        assert!(calls[0].contains("query=query"));
    }
}

#[test]
fn denied_and_ambiguous_mutations_are_never_success_or_replayed() {
    for (ack, kind) in [
        ("denied", "github_permission_denied"),
        (
            r#"{"errors":[{"type":"FORBIDDEN"}]}"#,
            "github_permission_denied",
        ),
        ("lost", "dequeue_unknown"),
        ("throttled", "dequeue_unknown"),
        (
            r#"{"errors":[{"message":"unexpected"}],"data":{"dequeuePullRequest":{"mergeQueueEntry":{"id":"ENTRY"}}}}"#,
            "dequeue_unknown",
        ),
        (
            r#"{"data":{"dequeuePullRequest":{"mergeQueueEntry":null}}}"#,
            "dequeue_unknown",
        ),
        (
            r#"{"data":{"dequeuePullRequest":{"mergeQueueEntry":{"id":"OTHER"}}}}"#,
            "dequeue_unknown",
        ),
        (
            r#"{"errors":[{"message":"Pull request is not in the merge queue"}]}"#,
            "queue_entry_gone",
        ),
    ] {
        let denied = kind == "github_permission_denied";
        let (code, v, calls) = invoke(pull(true), ack, pull(denied), "repair ready", false);
        assert_eq!(code, if denied { 65 } else { 69 }, "{v}");
        assert_eq!(v["error"]["code"], kind, "{v}");
        assert_eq!(
            calls
                .iter()
                .filter(|c| c.contains("query=mutation"))
                .count(),
            1
        );
        if !denied {
            assert_eq!(calls.len(), 3);
        }
    }
}

#[test]
fn readback_detects_merges_replacements_and_requeue_risk() {
    for (key, value, kind) in [
        ("state", json!("MERGED"), "merged_during_dequeue"),
        ("state", json!("CLOSED"), "closed_during_dequeue"),
        ("headRefOid", json!(OTHER), "dequeue_head_changed"),
        ("id", json!("OTHER"), "dequeue_unknown"),
        ("isInMergeQueue", Value::Null, "dequeue_unknown"),
        (
            "autoMergeRequest",
            json!({"enabledAt":"2026-01-01T00:00:00Z"}),
            "auto_merge_active",
        ),
    ] {
        let mut after = pull(false);
        after[key] = value;
        let (code, v, calls) = invoke(pull(true), ACK, after, "yield place", false);
        assert_eq!(code, 69, "{v}");
        assert_eq!(v["error"]["code"], kind);
        if key == "headRefOid" {
            assert_eq!(v["error"]["details"]["observed_head"], OTHER);
            assert!(
                v["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("replacement")
            );
        }
        assert_eq!(calls.len(), 3);
    }
    let (_, v, _) = invoke(pull(true), ACK, pull(true), "yield place", false);
    assert_eq!(v["error"]["code"], "still_queued");
}

#[test]
fn invalid_arguments_and_gitlab_never_reach_the_provider() {
    let stub = StubEnv::new().gh_stub(GH).glab_stub(GH);
    for (provider, id, head, reason) in [
        ("github", "0", HEAD, "reason"),
        ("github", "7", "abc", "reason"),
        ("github", "7", HEAD, "   "),
        ("github", "7", HEAD, "Bearer example-value"),
        ("gitlab", "7", HEAD, "base conflict"),
    ] {
        let out = run_forge_cli(
            &stub,
            &[
                "pr",
                "dequeue",
                id,
                "--provider",
                provider,
                "--repo",
                "org/project",
                "--format",
                "json",
                "--expected-head",
                head,
                "--reason",
                reason,
            ],
        );
        assert_ne!(out.code, 0, "{out:?}");
        if provider == "gitlab" {
            assert_eq!(
                parse_envelope(&out.stdout)["error"]["code"],
                "provider_unsupported"
            );
        }
    }
    for pair in [["--reason", "repair ready"], ["--expected-head", HEAD]] {
        let out = run_forge_cli(&stub, &["pr", "dequeue", "7", pair[0], pair[1]]);
        assert_eq!(out.code, exit::USAGE);
    }
    assert!(!stub.tempdir.path().join("calls").exists());
}
