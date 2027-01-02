use super::pr_merge::{github_merge_stub_full, make_github_repo};
use super::support::{
    CmdOutput, StubEnv, check_gate_fixture::without_review_policy, parse_envelope, run_forge_cli_in,
};
use pretty_assertions::{assert_eq, assert_ne};
use std::fs;

fn credential_marker() -> String {
    format!("ghp_{}", "0".repeat(36))
}

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REASON: &str = "Emergency repair of stalled queue";
const APPROVAL: &str = r#"{"id":"R1","databaseId":1,"authorCanPushToRepository":true,"url":"https://github.com/acme/widgets/pull/7#pullrequestreview-1","author":{"id":"U1","login":"reviewer","__typename":"User"},"state":"APPROVED","commit":{"oid":"head123"},"submittedAt":"2026-10-01T01:00:00Z"}"#;
const POLICY: &str = r#"{"data":{"repository":{"mergeQueue":{"configuration":{"mergeMethod":"REBASE"}},"issues":{"nodes":[]},"pullRequest":{"id":"PR7","isInMergeQueue":false,"state":"OPEN"}}}}"#;
const READS: &str = r#"
if [ "$1 $2" = "api rate_limit" ]; then
  echo '{"resources":{"graphql":{"remaining":4900}}}'
  exit 0
fi
case "$*" in
  *headRefOid,baseRefName,url*) echo '{"headRefOid":"head123","baseRefName":"main","url":"https://github.com/acme/widgets/pull/7"}'; exit 0 ;;
  *ForgeCheckRequirements*) echo '{"data":{"repository":{"ref":{"branchProtectionRule":{"requiredStatusChecks":[{"context":"ci","app":null}]}}}}}'; exit 0 ;;
  *rules/branches/main*) echo '[{"type":"merge_queue","ruleset_id":12,"parameters":{"merge_method":"REBASE"}}]'; exit 0 ;;
  *rulesets/12*) echo '{"id":12,"enforcement":"active","target":"branch","current_user_can_bypass":"pull_requests_only","rules":[{"type":"merge_queue"}]}'; exit 0 ;;
  *commits/head123/check-runs*) echo '{"total_count":1,"check_runs":[{"name":"ci","head_sha":"head123","status":"completed","conclusion":"success","app":{"id":22}}]}'; exit 0 ;;
  *commits/head123/status*) echo '{"sha":"head123","total_count":0,"statuses":[]}'; exit 0 ;;
  *actions/runs*) echo '{"total_count":0,"workflow_runs":[]}'; exit 0 ;;
esac
"#;

fn provider(stub: &StubEnv) -> String {
    let body = github_merge_stub_full(stub, APPROVAL, "", false, None, "[]", POLICY, "")
        .replace("set -eu", READS)
        .replace(
            r#""isDraft":false"#,
            r#""isDraft":false,"mergeable":"MERGEABLE","reviewDecision":"APPROVED""#,
        )
        .replace("head123", HEAD);
    without_review_policy(&body).replacen(
        "#!/bin/sh",
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.calls""#,
        1,
    )
}

fn run(edit: impl FnOnce(String) -> String, extra: &[&str]) -> (CmdOutput, String) {
    let repo = make_github_repo(None);
    let stub = StubEnv::new();
    let script = edit(provider(&stub));
    let bin = stub.write_stub("gh", &script);
    let calls = bin.with_extension("calls");
    let stub = stub
        .env("FORGE_CLI_GH_BIN", bin.to_string_lossy())
        .env("FORGE_CLI_RATE_LIMIT_GATE", "on");
    let reason = repo.path().join("reason.txt");
    fs::write(&reason, format!("  {REASON}\n")).unwrap();
    let mut args = vec![
        "--provider",
        "github",
        "--format",
        "json",
        "pr",
        "merge",
        "7",
        "--bypass-queue",
        "--reason-file",
        reason.to_str().unwrap(),
        "--expected-head",
        HEAD,
        "--expected-base",
        "main",
    ];
    args.extend_from_slice(extra);
    let out = run_forge_cli_in(&stub, &args, Some(&repo.path().join("repo")));
    let log = fs::read_to_string(calls).unwrap_or_default();
    for value in [&out.stdout, &out.stderr, &log] {
        assert!(!value.contains(REASON));
        assert!(!value.contains(&credential_marker()));
    }
    assert!(!log.contains("dispatches"));
    (out, log)
}

fn read_only(log: &str) {
    for line in log.lines() {
        assert!(
            ["pr view ", "repo view ", "api ", "pr list "]
                .iter()
                .any(|prefix| line.starts_with(prefix)),
            "{line}"
        );
        assert!(
            !["mutation ", "POST", "PUT", "PATCH", "DELETE"]
                .iter()
                .any(|verb| line.contains(verb)),
            "{line}"
        );
    }
}

fn refused(edit: impl FnOnce(String) -> String, kind: &str) {
    let (out, log) = run(edit, &[]);
    read_only(&log);
    assert_ne!(out.code, 0);
    let json = serde_json::from_str::<serde_json::Value>(&out.stdout).unwrap_or_default();
    std::assert_eq!(
        json["error"]["code"].as_str(),
        Some(kind),
        "{} {}",
        out.stdout,
        out.stderr
    );
}

#[test]
fn approval_must_be_effective_on_this_head() {
    let approved = APPROVAL.replace("head123", HEAD);
    let changes = approved
        .replace("APPROVED", "CHANGES_REQUESTED")
        .replace("R1", "R2")
        .replace("01:00:00", "02:00:00");
    for nodes in [
        String::new(),
        approved.replace(HEAD, &"b".repeat(40)),
        approved.replace("APPROVED", "DISMISSED"),
        format!("{approved},{changes}"),
    ] {
        refused(|s| s.replace(&approved, &nodes), "rescue_approval_required");
    }
}

#[test]
fn stale_trusted_approval_cannot_back_an_untrusted_head_approval() {
    let current = APPROVAL.replace("head123", HEAD);
    let stale = current.replace(HEAD, &"b".repeat(40));
    let outside = current
        .replace("reviewer", "contributor")
        .replace("U1", "U2")
        .replace("R1", "R2")
        .replace("review-1", "review-2")
        .replace("databaseId\":1", "databaseId\":2")
        .replace("01:00:00", "02:00:00");
    for untrusted in [
        outside.replace(":true", ":false"),
        outside.replace("\"authorCanPushToRepository\":true,", ""),
    ] {
        let (out, log) = run(
            |s| s.replace(&current, &format!("{stale},{untrusted}")),
            &["--dry-run"],
        );
        read_only(&log);
        let result = parse_envelope(&out.stdout);
        std::assert_eq!(
            result["error"]["code"].as_str(),
            Some("rescue_approval_required"),
            "{}",
            out.stdout
        );
        assert_ne!(out.code, 0);
    }
}

fn assert_queued_refusal(extra: &[&str]) {
    let (out, log) = run(
        |s| s.replace(r#""isInMergeQueue":false"#, r#""isInMergeQueue":true"#),
        extra,
    );
    std::assert_eq!(log.matches("pr merge ").count(), 0);
    read_only(&log);
    std::assert_ne!(out.code, 0);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "rescue_pr_queued");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("forge-cli pr dequeue")
    );
}

#[test]
fn queued_rescue_preview_refuses_without_writes() {
    assert_queued_refusal(&["--dry-run"]);
}

#[test]
fn queued_rescue_live_refuses_without_writes() {
    assert_queued_refusal(&[]);
}

#[test]
fn unreadable_queue_membership_refuses_without_writes() {
    for field in [
        "",
        r#""isInMergeQueue":null,"#,
        r#""isInMergeQueue":"false","#,
    ] {
        for extra in [&["--dry-run"][..], &[]] {
            let (out, log) = run(|s| s.replace(r#""isInMergeQueue":false,"#, field), extra);
            read_only(&log);
            assert_ne!(out.code, 0);
            assert_eq!(
                parse_envelope(&out.stdout)["error"]["code"],
                "merge_policy_unavailable"
            );
        }
    }
}

#[test]
fn a_pinned_single_merge_is_confirmed_by_readback() {
    let (out, log) = run(writes, &[]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_single_attempt(&log);
    let receipt = &parse_envelope(&out.stdout)["data"];
    assert_receipt(receipt);
    assert_eq!(receipt["merge_sha"], LANDING);
    assert_eq!(receipt["outcome"], "merged");
    assert_eq!(
        receipt["follow_up"],
        "forge-cli workflow dispatch <workflow> --ref main"
    );
}

#[test]
fn checks_require_success_on_the_bound_head() {
    for (old, new) in [
        ("\"success\"", "\"failure\""),
        ("\"success\"", "\"neutral\""),
        ("\"success\"", "\"skipped\""),
        ("\"completed\"", "\"in_progress\""),
        ("\"total_count\":1", "\"total_count\":2"),
        ("\"head_sha\"", "\"other_sha\""),
        (r#"[{"context":"ci","app":null}]"#, "[]"),
        ("\"context\":\"ci\"", "\"context\":\"missing\""),
    ] {
        refused(|s| s.replace(old, new), "rescue_checks_required");
    }
}

#[test]
fn mergeability_must_be_positive() {
    for state in ["CONFLICTING", "UNKNOWN", ""] {
        refused(|s| s.replace("MERGEABLE", state), "rescue_not_mergeable");
    }
    refused(
        |s| s.replace("\"isDraft\":false", "\"isDraft\":true"),
        "draft_merge_refused",
    );
    refused(
        |s| s.replace("\"OPEN\"", "\"CLOSED\""),
        "rescue_not_mergeable",
    );
}

#[test]
fn base_must_match() {
    refused(
        |s| s.replace("\"baseRefName\":\"main\"", "\"baseRefName\":\"other\""),
        "delivery_base_mismatch",
    );
}

#[test]
fn head_must_match() {
    refused(
        |s| s.replace(HEAD, &"b".repeat(40)),
        "test_first_evidence_provider_head_mismatch",
    );
}

#[test]
fn authority_requires_effective_pull_request_only_mode() {
    for mode in ["always", "exempt", "never", "unknown", ""] {
        refused(
            |s| s.replace("pull_requests_only", mode),
            "rescue_authority_unverified",
        );
    }
    refused(
        |s| s.replace("current_user_can_bypass", "other_actor"),
        "rescue_authority_unverified",
    );
    refused(
        |s| {
            s.replace(
                "*rulesets/12*) echo",
                "*rulesets/12*) exit 1;; unused) echo",
            )
        },
        "rescue_authority_unverified",
    );
}

#[test]
fn preview_reports_gates_without_mutation() {
    let (out, log) = run(|s| s, &["--dry-run"]);
    read_only(&log);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["method"], "rebase");
    assert_eq!(data["head_sha"], HEAD);
    for gate in [
        "approval",
        "checks",
        "mergeability",
        "base",
        "head",
        "authority",
        "review_policy",
    ] {
        assert_eq!(data["checks"][gate], "passed");
    }
    assert!(log.contains("authorCanPushToRepository"));
    assert_eq!(log.matches("rulesets/12").count(), 2);
}

#[test]
fn missing_queue_mixed_modes_and_incomplete_rules_refuse() {
    let queue = r#"{"type":"merge_queue","ruleset_id":12,"parameters":{"merge_method":"REBASE"}}"#;
    refused(|s| s.replace(queue, ""), "rescue_authority_unverified");
    refused(
        |s| s.replace(queue, &vec![queue; 100].join(",")),
        "rescue_authority_unverified",
    );
    refused(
        |s| {
            s.replace(queue,&format!(r#"{queue},{}"#,queue.replace("12","13")))
        .replace("*rulesets/12*)",r#"*rulesets/13*) echo '{"id":13,"enforcement":"active","target":"branch","current_user_can_bypass":"always","rules":[{"type":"merge_queue"}]}'; exit 0 ;;
  *rulesets/12*)"#)
        },
        "rescue_authority_unverified",
    );
}

#[test]
fn evidence_drift_during_admission_refuses_before_any_write() {
    for (pattern, kind) in [
        ("*rulesets/12*", "rescue_authority_unverified"),
        ("*commits/*/check-runs*", "rescue_checks_required"),
        ("*reviews\\(first:*", "rescue_approval_required"),
    ] {
        refused(
            |s| {
                s.replace(
                    "case \"$*\" in\n  *headRefOid,baseRefName,url",
                    &format!(
                        r#"case "$*" in
  {pattern}) if [ -f "$0.seen" ]; then echo '{{}}'; exit 0; fi; touch "$0.seen" ;;
esac
case "$*" in
  *headRefOid,baseRefName,url"#
                    ),
                )
            },
            kind,
        );
    }
    for (old, new) in [
        ("main", "other"),
        (HEAD, &"b".repeat(40)),
        ("MERGEABLE", "CONFLICTING"),
    ] {
        refused(
            |s| {
                let view = s.lines().find(|line| line.contains("isDraft")).unwrap();
                let answer = view
                    .trim()
                    .strip_prefix("*) ")
                    .unwrap()
                    .strip_suffix(";;")
                    .unwrap();
                let second = answer.replace(old, new);
                s.replace(view, &format!("      *) if [ -f \"$0.seen\" ]; then {second}; else touch \"$0.seen\"; {answer}; fi ;;"))
            },
            "rescue_subject_changed",
        );
    }
}

#[test]
fn ordinary_holds_and_freezes_block_rescue() {
    refused(
        |s| s.replacen("'[[]]'", r#"'[[{"name":"do-not-merge"}]]'"#, 1),
        "pr_hold_active",
    );
    refused(
        |s| {
            s.replace(r#""issues":{"nodes":[]}"#,r#""issues":{"nodes":[{"number":10,"url":"https://github.com/acme/widgets/issues/10","title":"Freeze"}]}"#)
        },
        "merge_freeze_active",
    );
}

#[test]
fn rescue_requires_explicit_inputs_and_forbids_overrides() {
    let stub = StubEnv::new();
    let stub = stub.gh_stub("#!/bin/sh\ntouch \"$0.called\"\nexit 98\n");
    let reason = stub.tempdir.path().join("reason");
    fs::write(&reason, REASON).unwrap();
    let pairs = [
        &["--bypass-queue"][..],
        &["--reason-file", reason.to_str().unwrap()],
        &["--expected-head", HEAD],
        &["--expected-base", "main"],
    ];
    for missing in 0..pairs.len() {
        let mut args = vec!["--provider", "github", "pr", "merge", "7"];
        for (i, pair) in pairs.iter().enumerate() {
            if i != missing {
                args.extend_from_slice(pair);
            }
        }
        let out = run_forge_cli_in(&stub, &args, None);
        assert_ne!(out.code, 0);
        assert!(out.stderr.contains(pairs[missing][0]), "{}", out.stderr);
    }
    assert!(!stub.tempdir.path().join("gh.called").exists());
    for extra in [
        &["--method", "merge"][..],
        &["--queue-timeout", "1"],
        &["--review-convergence=false"],
        &["--allow-no-checks", "--allow-no-checks-reason", "manual"],
        &["--allow-non-default-base"],
    ] {
        let (out, log) = run(|s| s, extra);
        assert_ne!(out.code, 0);
        assert!(log.is_empty());
    }
}

#[test]
fn invalid_rescue_subject_and_reason_fail_before_provider_access() {
    let repo = make_github_repo(None);
    let stub = StubEnv::new().gh_stub("#!/bin/sh\ntouch \"$0.called\"\nexit 98\n");
    let path = repo.path().join("reason");
    for (provider, id, sha, reason) in [
        ("gitlab", "7", HEAD, REASON),
        ("github", "0", HEAD, REASON),
        ("github", "7", "abc", REASON),
        ("github", "7", HEAD, " \n"),
        ("github", "7", HEAD, &credential_marker()),
        ("github", "7", HEAD, &"x".repeat(2001)),
    ] {
        fs::write(&path, reason).unwrap();
        let out = run_forge_cli_in(
            &stub,
            &[
                "--provider",
                provider,
                "--repo",
                "acme/widgets",
                "pr",
                "merge",
                id,
                "--bypass-queue",
                "--expected-head",
                sha,
                "--expected-base",
                "main",
                "--reason-file",
                path.to_str().unwrap(),
            ],
            Some(&repo.path().join("repo")),
        );
        assert_ne!(out.code, 0);
        assert!(!out.stderr.contains("ghp_"));
        assert!(!stub.tempdir.path().join("gh.called").exists());
    }
}

#[test]
fn rescue_requires_an_applicable_queue_and_complete_pr_evidence() {
    refused(
        |s| s.replace(r#"{"configuration":{"mergeMethod":"REBASE"}}"#, "null"),
        "rescue_queue_required",
    );
    refused(|s| s.replace("isDraft", "missing"), "rescue_not_mergeable");
    refused(
        |s| s.replace("reviewDecision", "missing"),
        "rescue_approval_required",
    );
    refused(
        |s| s.replace(r#""hasNextPage":false"#, r#""hasNextPage":true"#),
        "rescue_approval_required",
    );
}

const LANDING: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn writes(script: String) -> String {
    let script = script.replace("case \"$1 $2\" in\n  \"pr view\")",r#"case "$1 $2" in
  "pr merge")
    touch "$0.sent"
    exit 0 ;;
  "pr view")
    if [ -f "$0.sent" ]; then
      echo '{"number":7,"url":"https://github.com/acme/widgets/pull/7","state":"MERGED","baseRefName":"main","headRefOid":"@HEAD@","mergeCommit":{"oid":"@LANDING@"}}'
      exit 0
    fi"#);
    script.replace("@HEAD@", HEAD).replace("@LANDING@", LANDING)
}

fn assert_single_attempt(log: &str) {
    let mut calls = log.lines().filter(|line| line.starts_with("pr merge "));
    let command = calls.next().expect("a merge attempt");
    assert_eq!(calls.next(), None);
    assert!(command.starts_with("pr merge 7 --rebase "));
    assert!(command.contains(&format!("--match-head-commit {HEAD}")));
    assert!(command.contains("--admin"));
    assert!(!command.contains("--delete-branch"));
    assert!(log.lines().last().unwrap().starts_with("pr view 7 "));
    read_only(
        &log.lines()
            .filter(|line| *line != command)
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

fn assert_receipt(data: &serde_json::Value) {
    assert_eq!(data["repository"], "acme/widgets");
    assert_eq!(data["number"], 7);
    assert_eq!(data["head_sha"], HEAD);
    assert_eq!(data["base"], "main");
    assert_eq!(data["method"], "rebase");
    assert_eq!(
        data["reason_digest"],
        forge_cli::ops::review_state::sha256_digest(REASON.as_bytes())
    );
    assert!(
        data["timestamp"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .is_ok()
    );
}

#[test]
fn fresh_readback_can_confirm_a_lost_acknowledgement() {
    let (out, log) = run(
        |s| writes(s).replace("touch \"$0.sent\"", "touch \"$0.sent\"; exit 1"),
        &[],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert_single_attempt(&log);
    let receipt = &parse_envelope(&out.stdout)["data"];
    assert_receipt(receipt);
    assert_eq!(receipt["acknowledged"], false);
    assert_eq!(receipt["merge_sha"], LANDING);
    assert_eq!(receipt["outcome"], "merged");
}

#[test]
fn late_queue_admission_leaves_a_successful_gh_exit_unconfirmed() {
    let (out, log) = run(
        |s| writes(s).replace(r#"touch "$0.sent""#, "echo 'already queued to merge' >&2"),
        &[],
    );
    assert_single_attempt(&log);
    assert_ne!(out.code, 0);
    let error = &parse_envelope(&out.stdout)["error"];
    assert_eq!(error["code"], "rescue_outcome_unknown");
    let receipt = &error["details"];
    assert_receipt(receipt);
    assert_eq!(receipt["acknowledged"], true);
    assert_eq!(receipt["outcome"], "unknown");
    assert_eq!(receipt.get("merge_sha"), Some(&serde_json::Value::Null));
}

#[test]
fn unknown_result_never_replays_or_claims_a_merge() {
    for (old, new) in [
        (LANDING, ""),
        (&format!("{HEAD}\",\"mergeCommit"), "other\",\"mergeCommit"),
        ("MERGED", "OPEN"),
        (
            "baseRefName\":\"main\",\"headRefOid",
            "baseRefName\":\"other\",\"headRefOid",
        ),
        (
            "touch \"$0.sent\"",
            &format!(
                "echo 'rate limit exceeded {}' >&2; exit 1",
                credential_marker()
            ),
        ),
    ] {
        let (out, log) = run(|s| writes(s).replace(old, new), &[]);
        assert!(log.contains("api rate_limit"));
        assert_ne!(out.code, 0);
        assert_single_attempt(&log);
        let error = &parse_envelope(&out.stdout)["error"];
        assert_eq!(error["code"], "rescue_outcome_unknown");
        let receipt = &error["details"];
        assert_receipt(receipt);
        assert_eq!(receipt["outcome"], "unknown");
        assert!(receipt["merge_sha"].is_null());
    }
}

#[test]
fn documented_sequence_stops_after_refusal_or_unknown_result() {
    let recipe = include_str!("../../README.md")
        .split_once("rescue_queue() {")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    let recipe = format!("rescue_queue() {{{recipe}\n}}\nrescue_queue \"$@\"")
        .replace("forge-cli pr merge", "\"$CLI\" pr merge");
    for unknown in [false, true] {
        let repo = make_github_repo(None);
        let stub = StubEnv::new();
        let reason = repo.path().join("reason");
        fs::write(&reason, REASON).unwrap();
        let script = writes(provider(&stub));
        // Select distinct subjects without changing the provider's answer mid-read.
        for number in ["7", "8", "9"] {
            let mut reply = script
                .replace("\"number\":7", &format!("\"number\":{number}"))
                .replace("/pull/7", &format!("/pull/{number}"));
            if number == "8" {
                reply = if unknown {
                    reply.replace(LANDING, "")
                } else {
                    reply.replace("MERGEABLE", "CONFLICTING")
                };
            }
            stub.write_stub(&format!("pr{number}"), &reply);
        }
        let gh = stub.write_stub(
            "gh",
            r#"#!/bin/sh
case "$1 $2" in
  "pr view") echo "$3" > "$0.current" ;;
esac
exec "$(dirname "$0")/pr$(cat "$0.current")" "$@"
"#,
        );
        let invoke = |last| {
            let mut cmd = std::process::Command::new("sh");
            let _home = nils_test_support::hermetic::isolate(&mut cmd);
            cmd.env("CLI", super::support::forge_cli_bin())
                .env("FORGE_CLI_GH_BIN", &gh)
                .env("FORGE_CLI_RATE_LIMIT_GATE", "off")
                .env("base", "main")
                .env("reason_file", &reason)
                .current_dir(repo.path().join("repo"))
                .args(["-c", &recipe, "rescue"])
                .args((7..=last).map(|n| format!("{n}={HEAD}")))
                .output()
                .unwrap()
        };
        assert_eq!(invoke(12).status.code(), Some(64));
        assert!(!stub.tempdir.path().join("pr7.calls").exists());
        let out = invoke(9);
        assert!(!out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.contains(LANDING),
            "{text} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("forge-cli workflow dispatch <workflow> --ref main"));
        assert!(!text.contains(REASON));
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(
            error.contains(if unknown {
                "rescue_outcome_unknown"
            } else {
                "rescue_not_mergeable"
            }),
            "{error}"
        );
        if unknown {
            assert!(error.contains("reason_digest") && error.contains(HEAD));
        }
        let second = fs::read_to_string(stub.tempdir.path().join("pr8.calls")).unwrap();
        assert_eq!(second.matches("pr merge 8 ").count(), usize::from(unknown));
        assert!(!stub.tempdir.path().join("pr9.calls").exists());
        assert!(!second.contains("dispatches"));
    }
}
