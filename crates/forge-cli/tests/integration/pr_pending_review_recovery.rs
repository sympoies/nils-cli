//! Acceptance coverage for inspecting and recovering interrupted own reviews.

use std::fs;

use pretty_assertions::assert_eq;

use super::pr_pending_review::{pending_recovery_script, recovery_snapshot};
use super::pr_review::{github_resumable_thread_stub, run_resumable_thread_review};
use super::support::{StubEnv, parse_envelope, run_forge_cli};

#[test]
fn inspect_reports_creation_time_and_count_before_explicit_discard() {
    let stub = StubEnv::new();
    let capture = stub.tempdir.path().join("calls.log");
    let mut snapshot: serde_json::Value =
        serde_json::from_str(&recovery_snapshot(false, 2, true)).unwrap();
    snapshot["data"]["node"]["createdAt"] = "2026-07-19T10:00:00Z".into();
    let stub = stub.gh_stub(&pending_recovery_script(
        &capture.to_string_lossy(),
        &snapshot.to_string(),
        "",
    ));
    let inspect = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "pending-review",
            "inspect",
            "42",
            "--review",
            "PRR_pending",
        ],
    );
    assert_eq!(inspect.code, 0, "{}", inspect.stdout);
    let data = &parse_envelope(&inspect.stdout)["data"];
    assert_eq!(data["snapshot"]["review_id"], "PRR_pending");
    assert_eq!(data["snapshot"]["created_at"], "2026-07-19T10:00:00Z");
    assert_eq!(data["inline_comment_count"], 2);
    let catalog: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(include_str!("../../docs/specs/forge-cli-ops-v1.yaml")).unwrap();
    let inspect_contract = catalog["operations"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|operation| operation["id"] == "pr.pending-review.inspect")
        .unwrap();
    assert_eq!(
        inspect_contract["output"]["data"]["inline_comment_count"],
        "integer"
    );
    let snapshot_contract = inspect_contract["output"]["data"]["snapshot"]
        .as_str()
        .unwrap();
    assert!(snapshot_contract.contains("author,created_at?,commit_sha?"));
    assert!(
        inspect_contract["notes"]
            .as_str()
            .unwrap()
            .contains("created_at is excluded from snapshot_digest")
    );
    let digest = data["snapshot"]["snapshot_digest"].as_str().unwrap();
    let discard = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "pending-review",
            "discard",
            "42",
            "--review",
            "PRR_pending",
            "--expected-head",
            "head-new",
            "--expected-commit",
            "head-new",
            "--expected-snapshot",
            digest,
            "--confirm-discard",
            "--confirm-inline-content-loss",
        ],
    );
    assert_eq!(discard.code, 0, "{}", discard.stdout);
    let receipt = parse_envelope(&discard.stdout);
    assert_eq!(receipt["data"]["review_id"], "PRR_pending");
    assert_eq!(receipt["data"]["discarded"], true);
    assert_eq!(receipt["data"]["inline_comment_count"], 2);
}

#[test]
fn interruption_reports_exact_inspect_and_explicit_discard_commands() {
    for failure in ["lost-thread-once", "pending-create-once"] {
        let stub = StubEnv::new();
        let capture = stub.tempdir.path().join("calls.log");
        let thread_file = stub.tempdir.path().join("threads.json");
        fs::write(
            &thread_file,
            r#"[{"path":"src/lib.rs","line":42,"body":"Finding"}]"#,
        )
        .unwrap();
        let stub = stub.gh_stub(&github_resumable_thread_stub(
            &capture.to_string_lossy(),
            false,
            false,
            false,
            failure,
            false,
        ));
        let interrupted = run_resumable_thread_review(&stub, &thread_file);
        assert_eq!(interrupted.code, 65, "{}", interrupted.stdout);
        let envelope = parse_envelope(&interrupted.stdout);
        assert_eq!(
            envelope["error"]["code"],
            "pending_review_transaction_incomplete"
        );
        let detail = envelope["error"]["details"]["detail"].as_str().unwrap();
        assert!(
            detail.contains("pending_review_id=PRR_kwDOpending"),
            "{detail}"
        );
        let fields = detail
            .split("; ")
            .filter_map(|field| field.split_once('='))
            .collect::<std::collections::BTreeMap<_, _>>();
        let prefix =
            "forge-cli --provider github --host 'github.com' --repo 'acme/widgets' --format json";
        let target = "44 --review 'PRR_kwDOpending'";
        let inspect = format!("{prefix} pr pending-review inspect {target}");
        let guards = concat!(
            "--expected-head \"$(printf '%s' \"$snapshot\" | jq -er '.data.snapshot.head_sha')\" ",
            "--expected-commit \"$(printf '%s' \"$snapshot\" | jq -er '.data.snapshot.commit_sha')\" ",
            "--expected-snapshot \"$(printf '%s' \"$snapshot\" | jq -er '.data.snapshot.snapshot_digest')\"",
        );
        let run_id = fields["review_run_id"];
        assert_eq!(fields["inspect_command"], inspect);
        assert_eq!(
            fields["resume_submit_command"],
            format!(
                "snapshot=$({inspect}) && {prefix} pr pending-review resume-submit {target} --review-run-id '{run_id}' --decision comments-only {guards}"
            )
        );
        assert_eq!(
            fields["explicit_discard_command"],
            format!(
                "snapshot=$({inspect}) && {prefix} pr pending-review discard {target} {guards} --confirm-discard --confirm-inline-content-loss"
            )
        );
        let resumed = run_resumable_thread_review(&stub, &thread_file);
        assert_eq!(resumed.code, 0, "{}", resumed.stdout);
        let calls = fs::read_to_string(capture).unwrap();
        assert_eq!(calls.matches("addPullRequestReview(input:").count(), 1);
        assert_eq!(
            calls.matches("addPullRequestReviewThread(input:").count(),
            1
        );
        assert!(!calls.contains("deletePullRequestReview(input:"), "{calls}");
    }
}

#[test]
fn file_level_anchor_mismatch_creates_no_pending_review() {
    let stub = StubEnv::new();
    let capture = stub.tempdir.path().join("calls.log");
    let thread_file = stub.tempdir.path().join("threads.json");
    fs::write(
        &thread_file,
        r#"[{"path":"src/missing.rs","subject_type":"FILE","body":"Finding"}]"#,
    )
    .unwrap();
    let stub = stub.gh_stub(&github_resumable_thread_stub(
        &capture.to_string_lossy(),
        false,
        false,
        false,
        "none",
        false,
    ));
    let out = run_resumable_thread_review(&stub, &thread_file);
    assert_eq!(out.code, 65, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_thread_file_not_changed"
    );
    let calls = fs::read_to_string(capture).unwrap();
    assert!(!calls.contains("mutation("), "{calls}");
    assert!(!calls.contains("--method POST"), "{calls}");
}

#[test]
fn final_snapshot_failure_retains_recovery_identity_and_guidance() {
    let stub = StubEnv::new();
    let capture = stub.tempdir.path().join("calls.log");
    let thread_file = stub.tempdir.path().join("threads.json");
    fs::write(
        &thread_file,
        r#"[{"path":"src/lib.rs","line":42,"body":"Finding"}]"#,
    )
    .unwrap();
    let script = github_resumable_thread_stub(
        &capture.to_string_lossy(),
        false,
        false,
        false,
        "none",
        false,
    )
    .replace(
        r#"  *"query(\$review: ID!"*)"#,
        r#"  *"query(\$review: ID!"*)
    echo 'snapshot temporarily unavailable' >&2
    exit 42"#,
    );
    let stub = stub.gh_stub(&script);
    for _ in 0..2 {
        let out = run_resumable_thread_review(&stub, &thread_file);
        assert_eq!(out.code, 65, "{}", out.stdout);
        let envelope = parse_envelope(&out.stdout);
        assert_eq!(
            envelope["error"]["code"],
            "pending_review_transaction_incomplete"
        );
        let detail = envelope["error"]["details"]["detail"].as_str().unwrap();
        assert!(
            detail.contains("pending_review_id=PRR_kwDOpending"),
            "{detail}"
        );
        assert!(detail.contains("pr pending-review inspect 44"), "{detail}");
    }
    let calls = fs::read_to_string(capture).unwrap();
    assert!(
        calls.contains("addPullRequestReviewThread(input:"),
        "{calls}"
    );
    assert!(!calls.contains("deletePullRequestReview(input:"), "{calls}");
    assert!(!calls.contains("submitPullRequestReview(input:"), "{calls}");
}

#[test]
fn lost_create_keeps_unproven_identity_unknown() {
    for variant in ["foreign", "receipt-mismatch", "unreadable", "head-mismatch"] {
        assert_lost_create_identity_unknown(variant);
    }
}

#[test]
fn lost_create_rejects_another_review_run() {
    assert_lost_create_identity_unknown("other-run");
}

#[test]
fn lost_create_rejects_two_own_candidates() {
    assert_lost_create_identity_unknown("two-own");
}

#[test]
fn lost_create_rejects_changed_snapshot_identity() {
    for variant in [
        "snapshot-commit",
        "snapshot-head",
        "snapshot-number",
        "snapshot-url",
    ] {
        assert_lost_create_identity_unknown(variant);
    }
}

fn assert_lost_create_identity_unknown(variant: &str) {
    let stub = StubEnv::new();
    let capture = stub.tempdir.path().join("calls.log");
    let thread_file = stub.tempdir.path().join("threads.json");
    fs::write(
        &thread_file,
        r#"[{"path":"src/lib.rs","line":42,"body":"Finding"}]"#,
    )
    .unwrap();
    let mut script = github_resumable_thread_stub(
        &capture.to_string_lossy(),
        false,
        false,
        false,
        "pending-create-once",
        false,
    );
    let start = script.find(r#"  *"states: [PENDING]"*)"#).unwrap();
    let end = script[start..]
        .find("    ;; ")
        .map(|n| start + n)
        .unwrap_or_else(|| script[start..].find("    ;;\n").unwrap() + start);
    let section = &script[start..end];
    let changed = match variant {
        "foreign" => section.replace("\"viewerDidAuthor\":true", "\"viewerDidAuthor\":false"),
        "head-mismatch" => section.replace(
            r#""headRefOid":"head-44","reviews":{"nodes":[{"#,
            r#""headRefOid":"head-other","reviews":{"nodes":[{"#,
        ),
        "two-own" => section.replace(
            "\"viewerCanDelete\":true}]",
            "\"viewerCanDelete\":true},{\"id\":\"PRR_other\",\"url\":\"https://github.com/acme/widgets/pull/44#pullrequestreview-9901\",\"author\":{\"login\":\"review-bot\"},\"state\":\"PENDING\",\"commit\":{\"oid\":\"head-44\"},\"body\":\"Other own draft\",\"viewerDidAuthor\":true,\"viewerCanDelete\":true}]",
        ),
        _ => section.to_string(),
    };
    script.replace_range(start..end, &changed);
    if variant == "receipt-mismatch" {
        script = script.replace(
            "    body=$(json_escape \"$pending_body\")\n    comments=",
            "    body='Unrelated draft'\n    comments=",
        );
    } else if variant == "unreadable" {
        script = script.replace(
            r#"  *"query(\$review: ID!"*)"#,
            r#"  *"query(\$review: ID!"*)
echo 'snapshot unavailable' >&2
exit 42"#,
        );
    }
    let snapshot_start = script.find(r#"  *"query(\$review: ID!"*)"#).unwrap();
    let snapshot_end = snapshot_start + script[snapshot_start..].find("    ;;\n").unwrap();
    let snapshot = &script[snapshot_start..snapshot_end];
    let changed = match variant {
        "other-run" => snapshot.replace(
            "    body=$(json_escape \"$pending_body\")",
            "    body='Other run\\n<!-- forge-cli:review-run:v1 run=sha256:another-run -->'",
        ),
        "snapshot-commit" => snapshot.replace(
            r#""commit":{"oid":"head-44"}"#,
            r#""commit":{"oid":"head-other"}"#,
        ),
        "snapshot-head" => {
            snapshot.replace(r#""headRefOid":"head-44""#, r#""headRefOid":"head-other""#)
        }
        "snapshot-number" => snapshot.replace(r#""number":44"#, r#""number":45"#),
        "snapshot-url" => snapshot.replace(
            r#""url":"https://github.com/acme/widgets/pull/44","headRefOid""#,
            r#""url":"https://github.com/acme/widgets/pull/45","headRefOid""#,
        ),
        _ => snapshot.to_string(),
    };
    script.replace_range(snapshot_start..snapshot_end, &changed);
    let stub = stub.gh_stub(&script);
    let out = run_resumable_thread_review(&stub, &thread_file);
    assert_eq!(out.code, 65, "variant={variant}: {}", out.stdout);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["error"]["code"],
        "pending_review_transaction_incomplete"
    );
    let detail = envelope["error"]["details"]["detail"].as_str().unwrap();
    assert!(
        detail.contains("pending_review_id=<unknown>"),
        "variant={variant}: {detail}"
    );
    assert!(detail.contains("pr reviews 44"), "{detail}");
    assert!(!detail.contains("resume_submit_command="), "{detail}");
    assert!(!detail.contains("explicit_discard_command="), "{detail}");
    let calls = fs::read_to_string(capture).unwrap();
    assert!(!calls.contains("deletePullRequestReview(input:"), "{calls}");
    assert!(!calls.contains("submitPullRequestReview(input:"), "{calls}");
}

#[test]
fn inspect_creation_time_is_informational_for_snapshot_digest() {
    let mut digests = Vec::new();
    for created_at in [
        None,
        Some("2026-07-19T10:00:00Z"),
        Some("2026-07-19T11:00:00Z"),
    ] {
        let stub = StubEnv::new();
        let capture = stub.tempdir.path().join("calls.log");
        let mut snapshot: serde_json::Value =
            serde_json::from_str(&recovery_snapshot(false, 1, true)).unwrap();
        if let Some(created_at) = created_at {
            snapshot["data"]["node"]["createdAt"] = created_at.into();
        }
        let stub = stub.gh_stub(&pending_recovery_script(
            &capture.to_string_lossy(),
            &snapshot.to_string(),
            "",
        ));
        let out = inspect_pending(&stub);
        assert_eq!(out.code, 0, "{}", out.stdout);
        let envelope = parse_envelope(&out.stdout);
        assert_eq!(
            envelope["data"]["snapshot"]["created_at"].as_str(),
            created_at
        );
        digests.push(envelope["data"]["snapshot"]["snapshot_digest"].clone());
    }
    assert_eq!(digests[0], digests[1]);
    assert_eq!(digests[1], digests[2]);
}

#[test]
fn inspect_rejects_creation_time_drift_between_pages() {
    let stub = StubEnv::new();
    let capture = stub.tempdir.path().join("calls.log");
    let mut first: serde_json::Value =
        serde_json::from_str(&recovery_snapshot(false, 2, true)).unwrap();
    let mut second = first.clone();
    first["data"]["node"]["createdAt"] = "2026-07-19T10:00:00Z".into();
    first["data"]["node"]["comments"]["nodes"]
        .as_array_mut()
        .unwrap()
        .pop();
    first["data"]["node"]["comments"]["pageInfo"] =
        serde_json::json!({"hasNextPage":true,"endCursor":"cursor-1"});
    second["data"]["node"]["createdAt"] = "2026-07-19T11:00:00Z".into();
    second["data"]["node"]["comments"]["nodes"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    let script = pending_recovery_script(&capture.to_string_lossy(), &first.to_string(), "");
    let script = script.replace(
        &format!("printf '%s\\n' '{}'", first),
        &format!("case \"$*\" in *after=cursor-1*) printf '%s\\n' '{}' ;; *) printf '%s\\n' '{}' ;; esac", second, first),
    );
    let stub = stub.gh_stub(&script);
    let out = inspect_pending(&stub);
    assert_eq!(out.code, 65, "{}", out.stdout);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_snapshot_incomplete"
    );
    assert!(
        out.stdout.contains("metadata changed while paginating"),
        "{}",
        out.stdout
    );
}

fn inspect_pending(stub: &StubEnv) -> super::support::CmdOutput {
    run_forge_cli(
        stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "pending-review",
            "inspect",
            "42",
            "--review",
            "PRR_pending",
        ],
    )
}

/// A file-level draft whose review thread reports a different anchor, beside a
/// line draft whose side needs the thread read. Inspect therefore fails with
/// `review_snapshot_incomplete`, while delete never reads anchors.
fn anchor_mismatch_script(capture: &str, viewer_owned: bool) -> String {
    let review = serde_json::json!({
        "id": "PRR_pending",
        "url": "https://github.com/acme/widgets/pull/42#pullrequestreview-102",
        "author": {"login": "review-bot"},
        "state": "PENDING",
        "commit": {"oid": "head-new"},
        "body": "Pending review summary",
        "viewerDidAuthor": viewer_owned,
        "viewerCanDelete": viewer_owned,
    });
    let pr = serde_json::json!({
        "number": 42,
        "url": "https://github.com/acme/widgets/pull/42",
        "headRefOid": "head-new"
    });
    let comment = |id: &str, body: &str| {
        serde_json::json!({
            "id": id,
            "url": format!("https://github.com/acme/widgets/pull/42#discussion_{id}"),
            "author": {"login": "review-bot"},
            "body": body,
            "createdAt": "2026-07-20T12:00:00Z"
        })
    };
    let mut line_comment = comment("PRRC_line", "line finding");
    line_comment["path"] = "src/lib.rs".into();
    line_comment["diffHunk"] = "@@ -970,1 +970,1 @@\n-old context\n+new context".into();
    line_comment["line"] = 982.into();
    line_comment["originalLine"] = 982.into();
    line_comment["subjectType"] = "LINE".into();
    let mut file_comment = comment("PRRC_file", "file finding outside the diff");
    file_comment["path"] = "src/other.rs".into();
    file_comment["diffHunk"] = "@@ -1,1 +1,1 @@\n-a\n+b".into();
    file_comment["line"] = serde_json::Value::Null;
    file_comment["originalLine"] = 120.into();
    file_comment["subjectType"] = "FILE".into();
    let mut snapshot = review.clone();
    snapshot["comments"] = serde_json::json!({
        "totalCount": 2,
        "nodes": [line_comment, file_comment],
        "pageInfo": {"hasNextPage": false, "endCursor": null}
    });
    snapshot["pullRequest"] = pr.clone();
    let mut target = review.clone();
    target["comments"] = serde_json::json!({"totalCount": 2});
    target["pullRequest"] = pr.clone();
    let mut thread_review = review.clone();
    thread_review["pullRequest"] = pr;
    let thread = |id: &str, path: &str, line: Option<u32>, subject: &str, body: &str| {
        serde_json::json!({
            "path": path,
            "diffSide": line.map(|_| "RIGHT"),
            "line": line,
            "originalLine": line,
            "originalStartLine": null,
            "startDiffSide": null,
            "startLine": null,
            "subjectType": subject,
            "comments": {"nodes": [comment(id, body)]}
        })
    };
    let threads = serde_json::json!({"data": {
        "review": thread_review,
        "repository": {"pullRequest": {"headRefOid": "head-new", "reviewThreads": {
            "nodes": [
                thread("PRRC_line", "src/lib.rs", Some(982), "LINE", "line finding"),
                // The provider thread drops the original line the draft reports.
                thread("PRRC_file", "src/other.rs", None, "FILE", "file finding outside the diff")
            ],
            "pageInfo": {"hasNextPage": false, "endCursor": null}
        }}}
    }});
    let pending_list = serde_json::json!({"data": {"repository": {"pullRequest": {
        "headRefOid": "head-new",
        "reviews": {"nodes": [review], "pageInfo": {"hasNextPage": false, "endCursor": null}}
    }}}});
    let deleted_flag = format!("{capture}.deleted");
    r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "@CAPTURE@"
case "$1 $2" in
  "pr view")
    printf '%s\n' '{"number":42,"url":"https://github.com/acme/widgets/pull/42","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"fix/reviews","headRefOid":"head-new","title":"fix: reviews","body":""}'
    ;;
  "api graphql")
    case "$*" in
      *"submitPullRequestReview(input:"*)
        echo "recovery must never publish the draft" >&2
        exit 99
        ;;
      *"deletePullRequestReview(input:"*)
        : > "@DELETED_FLAG@"
        printf '%s\n' '{"data":{"deletePullRequestReview":{"pullRequestReview":{"id":"PRR_pending","url":"https://github.com/acme/widgets/pull/42#pullrequestreview-102"}}}}'
        ;;
      *"reviewThreads(first: 100"*)
        printf '%s\n' '@THREADS@'
        ;;
      *"comments(first: 100"*)
        printf '%s\n' '@SNAPSHOT@'
        ;;
      *"comments(first: 1)"*)
        if [ -e "@DELETED_FLAG@" ]; then
          printf '%s\n' '{"data":{"node":null}}'
        else
          printf '%s\n' '@TARGET@'
        fi
        ;;
      *"states: [PENDING]"*)
        printf '%s\n' '@PENDING_LIST@'
        ;;
      *)
        echo "unexpected graphql args: $*" >&2
        exit 99
        ;;
    esac
    ;;
  *)
    echo "unexpected gh args: $*" >&2
    exit 99
    ;;
esac
"#
    .replace("@CAPTURE@", capture)
    .replace("@DELETED_FLAG@", &deleted_flag)
    .replace("@THREADS@", &threads.to_string())
    .replace(
        "@SNAPSHOT@",
        &serde_json::json!({"data": {"node": snapshot}}).to_string(),
    )
    .replace(
        "@TARGET@",
        &serde_json::json!({"data": {"node": target}}).to_string(),
    )
    .replace("@PENDING_LIST@", &pending_list.to_string())
}

fn delete_pending(stub: &StubEnv, extra: &[&str]) -> super::support::CmdOutput {
    let mut args = vec![
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
        "pr",
        "pending-review",
        "delete",
        "42",
        "--review",
        "PRR_pending",
        "--expected-head",
        "head-new",
        "--expected-commit",
        "head-new",
        "--expected-body",
        "Pending review summary",
        "--confirm-abandoned",
    ];
    args.extend_from_slice(extra);
    run_forge_cli(stub, &args)
}

#[test]
fn delete_recovers_an_own_review_whose_file_thread_anchor_differs() {
    let stub = StubEnv::new();
    let capture = stub.tempdir.path().join("calls.log");
    let stub = stub.gh_stub(&anchor_mismatch_script(&capture.to_string_lossy(), true));

    let inspect = inspect_pending(&stub);
    assert_eq!(inspect.code, 65, "{}", inspect.stdout);
    assert_eq!(
        parse_envelope(&inspect.stdout)["error"]["code"],
        "review_snapshot_incomplete"
    );
    assert!(
        inspect
            .stdout
            .contains("anchor differs from its review thread"),
        "{}",
        inspect.stdout
    );

    let unconfirmed = delete_pending(&stub, &[]);
    assert_eq!(unconfirmed.code, 65, "{}", unconfirmed.stdout);
    let refusal = parse_envelope(&unconfirmed.stdout);
    assert_eq!(
        refusal["error"]["code"],
        "pending_review_inline_comments_present"
    );
    let refusal_detail = refusal["error"]["details"]["detail"].as_str().unwrap();
    assert!(
        refusal_detail.contains("inline_comment_count=2"),
        "{refusal_detail}"
    );

    let stale_count = delete_pending(
        &stub,
        &[
            "--confirm-inline-content-loss",
            "--expected-inline-comments",
            "1",
        ],
    );
    assert_eq!(stale_count.code, 65, "{}", stale_count.stdout);
    assert_eq!(
        parse_envelope(&stale_count.stdout)["error"]["code"],
        "pending_review_inline_comments_present"
    );
    let calls = fs::read_to_string(&capture).unwrap();
    assert!(!calls.contains("deletePullRequestReview(input:"), "{calls}");

    let deleted = delete_pending(
        &stub,
        &[
            "--confirm-inline-content-loss",
            "--expected-inline-comments",
            "2",
        ],
    );
    assert_eq!(deleted.code, 0, "{}\n{}", deleted.stdout, deleted.stderr);
    let receipt = parse_envelope(&deleted.stdout);
    assert_eq!(receipt["data"]["review_id"], "PRR_pending");
    assert_eq!(receipt["data"]["head_sha"], "head-new");
    assert_eq!(receipt["data"]["deleted"], true);
    let calls = fs::read_to_string(&capture).unwrap();
    assert!(calls.contains("reviewId=PRR_pending"), "{calls}");
    assert!(!calls.contains("submitPullRequestReview(input:"), "{calls}");
}

#[test]
fn inline_content_delete_refuses_another_actors_review() {
    let stub = StubEnv::new();
    let capture = stub.tempdir.path().join("calls.log");
    let stub = stub.gh_stub(&anchor_mismatch_script(&capture.to_string_lossy(), false));

    let out = delete_pending(
        &stub,
        &[
            "--confirm-inline-content-loss",
            "--expected-inline-comments",
            "2",
        ],
    );

    assert_eq!(out.code, 65, "{}\n{}", out.stdout, out.stderr);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "pending_review_author_mismatch"
    );
    let calls = fs::read_to_string(&capture).unwrap();
    assert!(!calls.contains("deletePullRequestReview(input:"), "{calls}");
    assert!(!calls.contains("submitPullRequestReview(input:"), "{calls}");
}
