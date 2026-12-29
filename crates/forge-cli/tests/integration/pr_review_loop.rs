//! `pr review-loop observe --dry-run` must be a faithful, non-mutating
//! preflight.
//!
//! The ledger's `observe` is a provider-mutating call with a multi-field input
//! schema. Before this suite, its dry-run announced "read the chain, evaluate
//! one observation, and append with tip/head CAS" and then returned before
//! reading anything, so it predicted nothing about whether the real call would
//! be accepted — and the only way to discover the observation schema was to run
//! a live `observe`, which appends durable provider-visible state on success.

use std::fs;

use pretty_assertions::assert_eq;

use super::support::{StubEnv, parse_envelope, run_forge_cli};

#[path = "pr_review_loop/acceptance.rs"]
mod acceptance;

#[path = "pr_review_loop/correction.rs"]
mod correction;

#[path = "pr_review_loop/admitted_correction.rs"]
mod admitted_correction;
#[path = "pr_review_loop/supersession.rs"]
mod supersession;

#[path = "pr_review_loop/admitted_supersession.rs"]
mod admitted_supersession;

#[path = "pr_review_loop/applied_extension.rs"]
mod applied_extension;

#[path = "pr_review_loop/fixed_retry.rs"]
mod fixed_retry;

#[path = "pr_review_loop/rebase.rs"]
mod rebase;

#[path = "pr_review_loop/tier_retry.rs"]
mod tier_retry;

/// A `gh` stub that answers `pr view` with a fixed head and records every
/// invocation, so a test can prove no mutation was attempted.
fn gh_stub_with_head(stub: &StubEnv, head: &str) -> String {
    let args_log = stub.tempdir.path().join("gh-args.log");
    format!(
        r#"#!/bin/sh
echo "$*" >> "{args_log}"
case "$1 $2" in
  "api repos/acme/widgets") echo '{{"full_name":"acme/widgets","default_branch":"stable"}}'; exit 0 ;;
  "api repos/acme/widgets/git/ref/heads/stable") echo '{{"ref":"refs/heads/stable","object":{{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}}}'; exit 0 ;;
  "api repos/acme/widgets/git/commits/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa") echo '{{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","tree":{{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}}}'; exit 0 ;;
  "api repos/acme/widgets/git/trees/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb?recursive=1") echo '{{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","truncated":false,"tree":[]}}'; exit 0 ;;
  "pr view")
    cat <<'JSON'
{{
  "number": 7,
  "url": "https://github.com/acme/widgets/pull/7",
  "state": "OPEN",
  "isDraft": false,
  "title": "example",
  "headRefName": "feat/example",
  "headRefOid": "{head}",
  "headRepository": {{"name": "widgets"}},
  "baseRefName": "main",
  "mergeable": "MERGEABLE",
  "mergedAt": "",
  "mergeCommit": null,
  "labels": [],
  "body": "",
  "closingIssuesReferences": []
}}
JSON
    exit 0
    ;;
esac
echo "stub: unscripted gh args: $*" >&2
exit 99
"#,
        args_log = args_log.display(),
        head = head,
    )
}

/// The same stub, plus one privileged review-state comment page carrying
/// `comment_bodies`, so a preflight can reach a real chain instead of only a
/// resolvable pull request.
fn gh_stub_with_ledger(stub: &StubEnv, head: &str, comment_bodies: &[String]) -> String {
    let nodes = comment_bodies
        .iter()
        .map(|body| {
            serde_json::json!({
                "author": {"login": "forge-bot"},
                "authorAssociation": "OWNER",
                "body": body,
                "createdAt": "2026-07-20T12:00:00Z"
            })
        })
        .collect::<Vec<_>>();
    let page = serde_json::json!({"data": {
        "viewer": {"login": "forge-bot"},
        "repository": {"pullRequest": {"comments": {
            "nodes": nodes,
            "pageInfo": {"hasNextPage": false, "endCursor": null}
        }}}
    }});
    gh_stub_with_head(stub, head).replace(
        r#"esac
echo "stub: unscripted gh args: $*" >&2"#,
        &format!(
            r#"  "api graphql")
    cat <<'JSON'
{page}
JSON
    exit 0
    ;;
esac
echo "stub: unscripted gh args: $*" >&2"#
        ),
    )
}

/// An empty ledger, so a genesis observation can reach a clean preflight.
fn gh_stub_with_empty_ledger(stub: &StubEnv, head: &str) -> String {
    gh_stub_with_ledger(stub, head, &[])
}

/// A stateful stub for the LIVE append: the ledger reads empty until the comment
/// POST lands, then returns `appended_body`. That ordering is what makes the
/// post-write read-back — and therefore `outcome_posted` — run for real.
fn gh_stub_that_accepts_one_append(stub: &StubEnv, head: &str, appended_body: &str) -> String {
    let posted_flag = stub.tempdir.path().join("posted.flag");
    let page = |nodes: serde_json::Value| {
        serde_json::json!({"data": {
            "viewer": {"login": "forge-bot"},
            "repository": {"pullRequest": {"comments": {
                "nodes": nodes,
                "pageInfo": {"hasNextPage": false, "endCursor": null}
            }}}
        }})
        .to_string()
    };
    let after = page(serde_json::json!([{
        "author": {"login": "forge-bot"},
        "authorAssociation": "OWNER",
        "body": appended_body,
        "createdAt": "2026-07-20T12:00:01Z"
    }]));
    let before = page(serde_json::json!([]));
    gh_stub_with_head(stub, head).replace(
        r#"esac
echo "stub: unscripted gh args: $*" >&2"#,
        &format!(
            r#"  "api graphql")
    if [ -f "{flag}" ]; then
      cat <<'AFTER'
{after}
AFTER
    else
      cat <<'BEFORE'
{before}
BEFORE
    fi
    exit 0
    ;;
esac
case "$1" in
  api)
    : > "{flag}"
    echo "https://github.com/acme/widgets/pull/7#issuecomment-9"
    exit 0
    ;;
esac
echo "stub: unscripted gh args: $*" >&2"#,
            flag = posted_flag.display(),
        ),
    )
}

/// The exact comment body a genesis `VALID_FINDINGS` observation at `head`
/// produces, plus its record digest, so a stub can seed a chain that is already
/// current and a test can assert the exact planned write.
///
/// `outcome` mirrors what `--body` would carry; `None` is the marker-only form.
fn ledger_comment(head: &str, outcome: Option<&str>) -> (String, String) {
    use forge_cli::ops::review_state::{
        ReviewFindingObservation, ReviewFindingStatus, ReviewStatePayload, ReviewStateRecord,
        observe_review_loop, render_state_comment_body,
    };

    let state = observe_review_loop(
        None,
        head,
        &[ReviewFindingObservation {
            fingerprint: "correctness:review-loop:head-cas".to_string(),
            root_cause_fingerprint: None,
            blocking: true,
            status: ReviewFindingStatus::Open,
            threads: Vec::new(),
        }],
    )
    .expect("genesis transition")
    .state;
    let record = ReviewStateRecord::new(
        "acme/widgets",
        7,
        head,
        0,
        None,
        ReviewStatePayload::ReviewLoop { state },
    )
    .expect("genesis record");
    let body = render_state_comment_body(&record, outcome).expect("rendered body");
    (body, record.record_digest)
}

fn current_ledger_comment(head: &str) -> (String, String) {
    ledger_comment(head, None)
}

/// The genesis body for an EMPTY findings envelope, optionally carrying
/// `outcome`. This is the record a clean review round appends, so it is what the
/// combined dry-run and live-append tests predict.
fn empty_findings_ledger_comment(head: &str, outcome: Option<&str>) -> (String, String) {
    use forge_cli::ops::review_state::{
        ReviewStatePayload, ReviewStateRecord, observe_review_loop, render_state_comment_body,
    };

    let state = observe_review_loop(None, head, &[])
        .expect("genesis transition")
        .state;
    let record = ReviewStateRecord::new(
        "acme/widgets",
        7,
        head,
        0,
        None,
        ReviewStatePayload::ReviewLoop { state },
    )
    .expect("genesis record");
    let body = render_state_comment_body(&record, outcome).expect("rendered body");
    (body, record.record_digest)
}

fn combined_ledger_comment(head: &str, outcome: &str) -> (String, String) {
    empty_findings_ledger_comment(head, Some(outcome))
}

fn ledger_comment_for_empty_findings(head: &str) -> (String, String) {
    empty_findings_ledger_comment(head, None)
}

#[test]
fn review_tier_is_bound_by_the_immutable_record_digest() {
    use forge_cli::ops::review_state::*;
    let head = "1111111111111111111111111111111111111111";
    let (untiered, digest) = empty_findings_ledger_comment(head, None);
    let original = parse_state_marker(&untiered).unwrap().unwrap();
    assert_eq!(original.compute_digest().unwrap(), digest);
    let mut value = serde_json::to_value(original).unwrap();
    assert!(value.get("tier").is_none());
    value["tier"] = serde_json::json!({
        "calculated":"high","effective":"high","policy_commit":head,
        "policy_digest":sha256_digest(b"policy"),"base":head,"merge_base":head,
        "production_lines":201,"reason":"protected_path"
    });
    let row: ReviewStateRecord = serde_json::from_value(value).unwrap();
    assert_ne!(
        row.compute_digest().unwrap(),
        digest,
        "tier evidence must be bound by the record digest"
    );
    let raised = row.clone().with_tier(row.tier).unwrap();
    let marker = raised.marker().unwrap();
    let make_next = |effective| {
        let mut tier = raised.tier.clone().unwrap();
        tier.calculated = tier::RiskTier::Low;
        tier.effective = effective;
        tier.reason = "docs_or_additive_tests".into();
        ReviewStateRecord::new(
            "acme/widgets",
            7,
            head,
            1,
            Some(raised.record_digest.clone()),
            raised.payload.clone(),
        )
        .unwrap()
        .with_tier(Some(tier))
        .unwrap()
        .marker()
        .unwrap()
    };
    let lower = make_next(tier::RiskTier::Low);
    assert!(parse_chain([marker.as_str(), lower.as_str()], "acme/widgets", 7).is_err());
    let retained = make_next(tier::RiskTier::High);
    let chain = parse_chain([retained.as_str(), marker.as_str()], "acme/widgets", 7).unwrap();
    assert_eq!(chain.last_tier().unwrap().effective, tier::RiskTier::High);
}

#[test]
fn stats_counts_a_merged_genesis_once_without_inventing_a_tier() {
    let stub = StubEnv::new();
    let head = "1111111111111111111111111111111111111111";
    let (body, _) = empty_findings_ledger_comment(head, None);
    let script = gh_stub_with_ledger(&stub, head, &[body])
        .replace("\"OPEN\"", "\"MERGED\"")
        .replace(
            "\"mergedAt\": \"\"",
            "\"mergedAt\": \"2026-06-01T01:00:00Z\"",
        );
    let stub = stub.gh_stub(&script);
    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "stats",
            "--pr",
            "7,7",
        ],
    );
    assert_eq!(
        out.code, 0,
        "read-only stats must accept a bounded merged cohort: {}",
        out.stderr
    );
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["selected"], 1);
    assert_eq!(data["recorded"], 0);
    assert_eq!(data["untiered"], 1);
    assert_eq!(data["rows"][0]["repair_rounds"], 0);
    assert_eq!(data["rows"][0]["source"], "untiered");
    let reads = gh_args_log(&stub);
    assert_eq!(reads.matches("pr view").count(), 1);
    assert!(!reads.contains("--method POST"));
    assert!(!reads.contains("mutation"));
}

#[test]
fn configured_documentation_review_records_a_single_repair_budget_at_round_zero() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha1::{Digest, Sha1};
    let head = "1".repeat(40);
    let base = "2".repeat(40);
    let tip = "a".repeat(40);
    let blob = "c".repeat(40);
    let policy = "docs = ['docs/**']";
    let hash = format!(
        "{:x}",
        Sha1::digest(format!("blob {}\0{}", policy.len(), policy))
    );
    let stub = StubEnv::new();
    let content = STANDARD.encode(policy);
    let posted = stub.tempdir.path().join("posted-review-comment");
    let script = gh_stub_with_head(&stub, &head).replace(
        r#"esac
echo "stub: unscripted gh args: $*" >&2"#,
        &format!(
            r#"  "api graphql")
    python3 -c 'import json, pathlib, sys; p = pathlib.Path(sys.argv[1]); nodes = [dict(author=dict(login="forge-bot"), authorAssociation="OWNER", body=p.read_text(), createdAt="2026-07-20T12:00:01Z")] if p.exists() else []; print(json.dumps(dict(data=dict(viewer=dict(login="forge-bot"), repository=dict(pullRequest=dict(comments=dict(nodes=nodes, pageInfo=dict(hasNextPage=False, endCursor=None))))))))' "{posted}"
    exit 0 ;;
  "api repos/acme/widgets/issues/7/comments")
    for field in "$@"; do
      case "$field" in body=*) printf '%s' "${{field#body=}}" > "{posted}" ;; esac
    done
    echo "https://github.com/acme/widgets/pull/7#issuecomment-9"
    exit 0 ;;
esac
echo "stub: unscripted gh args: $*" >&2"#,
            posted = posted.display()
        ),
    );
    let configured=script.replace(r#""truncated":false,"tree":[]"#,&format!(r#""truncated":false,"tree":[{{"path":".forge-review-risk.toml","type":"blob","mode":"100644","sha":"{hash}"}}]"#));
    assert!(configured.contains(&hash));
    let script=configured.replace("  \"pr view\")",&format!(r#"  "api repos/acme/widgets/contents/.forge-review-risk.toml?ref={tip}") echo '{{"type":"file","size":{size},"sha":"{hash}"}}'; exit 0 ;;
  "api repos/acme/widgets/git/blobs/{hash}") echo '{{"size":{size},"sha":"{hash}","encoding":"base64","content":"{content}"}}'; exit 0 ;;
  "api repos/acme/widgets/pulls/7")
      case "$*" in
        *"changed_files"*) echo '{{"head":"{head}","base":"{base}","author":"contributor","body":"","changed_files":1}}' ;;
        *".base.sha"*) echo '{base}' ;;
        *".head.sha"*) echo '{head}' ;;
        *) exit 99 ;;
      esac; exit 0 ;;
  "api repos/acme/widgets/pulls/7/files?per_page=100&page=1") echo '[{{"filename":"docs/rules.md","status":"added","sha":"{blob}","additions":3,"deletions":0}}]'; exit 0 ;;
  "api repos/acme/widgets/compare/{base}...{head}") echo '{{"sha":"{base}"}}'; exit 0 ;;
  "api repos/acme/widgets/git/commits/"*) id="$(basename "$2")"; echo '{{"sha":"'"$id"'","tree":{{"sha":"'"$id"'"}}}}'; exit 0 ;;
  "api repos/acme/widgets/git/trees/{base}?recursive=1") echo '{{"sha":"{base}","truncated":false,"tree":[]}}'; exit 0 ;;
  "api repos/acme/widgets/git/trees/{head}?recursive=1") echo '{{"sha":"{head}","truncated":false,"tree":[{{"path":"docs/rules.md","type":"blob","mode":"100644","sha":"{blob}"}}]}}'; exit 0 ;;
  "pr view")"#,size=policy.len()));
    let findings = write_findings(&stub, "quick.json", "[]");
    let stub = stub.gh_stub(&script);
    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            &head,
            "--findings-file",
            &findings,
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["state"]["budget"]["max_repair_rounds"], 1);
    assert_eq!(data["state"]["round"], 0);
    assert_eq!(data["tier"]["effective"], "low");
}

#[test]
fn stats_separates_absent_and_corrupt_chains_from_recorded_rounds() {
    use forge_cli::ops::review_state::*;
    let head = "1".repeat(40);
    let (untiered, _) = empty_findings_ledger_comment(&head, None);
    let old = parse_state_marker(&untiered).unwrap().unwrap();
    let evidence = tier::TierEvidence {
        calculated: tier::RiskTier::Low,
        effective: tier::RiskTier::High,
        policy_commit: head.clone(),
        policy_digest: sha256_digest(b"policy"),
        base: head.clone(),
        merge_base: head.clone(),
        production_lines: 0,
        reason: "docs_or_additive_tests".into(),
        exemption: None,
        raised: Some(tier::TierRaise {
            role: tier::RaiseRole::Author,
            actor_digest: sha256_digest(b"contributor"),
            requested: tier::RiskTier::High,
        }),
    };
    let marked = old.with_tier(Some(evidence)).unwrap().marker().unwrap();
    for (bodies, source) in [
        (vec![], "missing_ledger"),
        (vec![untiered, marked.clone()], "unavailable"),
        (vec![marked.clone(), marked], "recorded"),
    ] {
        let stub = StubEnv::new();
        let script = gh_stub_with_ledger(&stub, &head, &bodies)
            .replace("\"OPEN\"", "\"MERGED\"")
            .replace(
                "\"mergedAt\": \"\"",
                "\"mergedAt\": \"2026-06-01T01:00:00Z\"",
            );
        let stub = stub.gh_stub(&script);
        let out = run_forge_cli(
            &stub,
            &[
                "--format",
                "json",
                "--provider",
                "github",
                "--repo",
                "acme/widgets",
                "pr",
                "review-loop",
                "stats",
                "--pr",
                "7",
            ],
        );
        assert_eq!(out.code, 0, "{}", out.stderr);
        let report = &parse_envelope(&out.stdout)["data"];
        assert_eq!(report["rows"][0]["source"], source);
        if source == "recorded" {
            assert_eq!(report["by_tier"]["high"]["repair_rounds"]["0"], 1);
            assert_eq!(report["recorded"], 1);
        } else {
            assert!(report["rows"][0]["repair_rounds"].is_null());
            assert_eq!(report[source], 1);
        }
        assert!(!gh_args_log(&stub).contains("--method POST"));
    }
}

fn gh_args_log(stub: &StubEnv) -> String {
    fs::read_to_string(stub.tempdir.path().join("gh-args.log")).unwrap_or_default()
}

fn write_findings(stub: &StubEnv, name: &str, body: &str) -> String {
    let path = stub.tempdir.path().join(name);
    fs::write(&path, body).expect("write findings file");
    path.to_string_lossy().to_string()
}

fn preflight_verdict<'a>(envelope: &'a serde_json::Value, rule: &str) -> &'a serde_json::Value {
    envelope["data"]["preflight"]
        .as_array()
        .unwrap_or_else(|| panic!("data.preflight array, got: {envelope}"))
        .iter()
        .find(|verdict| verdict["rule"] == rule)
        .unwrap_or_else(|| panic!("no preflight verdict for {rule}, got: {envelope}"))
}

/// Argv fragments that would mean a provider write was attempted.
///
/// These must match the shapes this crate actually emits, not generic `curl`
/// idioms: the ledger append is
/// `gh api repos/<repo>/issues/<n>/comments --method POST --raw-field body=…`
/// (`--method`, never `-X`), so a guard listing only `-X POST` can never fail.
/// The chain read is a read-only GraphQL `query(...)`, so `mutation` is the
/// GraphQL write signal.
const PROVIDER_WRITE_MARKERS: [&str; 7] = [
    "--method POST",
    "--method PATCH",
    "--method PUT",
    "--method DELETE",
    "--raw-field body=",
    "mutation",
    "pr comment",
];

const OUTCOME_BODY: &str = "## Delivery outcome\n\nApproved: bounded review converged.";

const VALID_FINDINGS: &str = r#"[
  {
    "lifecycle_fingerprint": "correctness:review-loop:head-cas",
    "blocking": true,
    "disposition": "open"
  }
]"#;

#[test]
fn observe_dry_run_performs_the_head_cas_it_advertises() {
    let stub = StubEnv::new();
    let body = gh_stub_with_head(&stub, "provider-head");
    let findings = write_findings(&stub, "findings.json", VALID_FINDINGS);
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "stale-head",
            "--findings-file",
            &findings,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["schema_version"],
        "cli.forge-cli.pr.review-loop.observe.v1"
    );

    // The whole point: a dry run against a drifted head must predict the
    // `review_state_conflict` the real call would return, instead of reporting
    // a plan it never evaluated.
    let verdict = preflight_verdict(&envelope, "expected_head");
    assert_eq!(verdict["ok"], false, "verdict={verdict}");
    assert_eq!(verdict["code"], "review_state_conflict");
    assert_eq!(envelope["data"]["preflight_ok"], false);

    // Reads are expected — the CAS needs them. Writes are not. The chain read
    // is a read-only GraphQL `query(...)`, so the write signal is a mutating
    // HTTP verb, a GraphQL `mutation`, or a comment-posting subcommand.
    let log = gh_args_log(&stub);
    for write_marker in PROVIDER_WRITE_MARKERS {
        assert!(
            !log.contains(write_marker),
            "a dry run must not attempt a provider write ({write_marker}), log={log}"
        );
    }
}

#[test]
fn observe_dry_run_accepts_a_matching_head() {
    let stub = StubEnv::new();
    let body = gh_stub_with_head(&stub, "provider-head");
    let findings = write_findings(&stub, "findings.json", VALID_FINDINGS);
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--findings-file",
            &findings,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    let verdict = preflight_verdict(&envelope, "expected_head");
    assert_eq!(verdict["ok"], true, "verdict={verdict}");
}

#[test]
fn observe_dry_run_validates_the_findings_payload() {
    let stub = StubEnv::new();
    let body = gh_stub_with_head(&stub, "provider-head");
    // A merge-envelope row with no lifecycle fingerprint: the exact shape whose
    // rejection previously could only be discovered by a live, state-appending
    // `observe`.
    let findings = write_findings(
        &stub,
        "findings.json",
        r#"{"data": {"findings": [{"category": "correctness", "primary": {"severity": "high"}}]}}"#,
    );
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--findings-file",
            &findings,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    let verdict = preflight_verdict(&envelope, "findings_file");
    assert_eq!(verdict["ok"], false, "verdict={verdict}");
    assert_eq!(verdict["code"], "review_fingerprint_required");
}

#[test]
fn observe_dry_run_reports_the_payload_verdict_when_the_provider_is_unreachable() {
    // The sweep does not short-circuit, so the local payload check is reported
    // even when no provider call can succeed. That is what makes `--dry-run`
    // usable as a schema check without writing durable state.
    let stub = StubEnv::new();
    let findings = write_findings(&stub, "findings.json", VALID_FINDINGS);
    let stub = stub.gh_stub("#!/bin/sh\necho 'provider unreachable' >&2\nexit 99\n");

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "any-head",
            "--findings-file",
            &findings,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(preflight_verdict(&envelope, "findings_file")["ok"], true);
    assert_eq!(
        preflight_verdict(&envelope, "provider_pull_request")["ok"],
        false
    );
    // Rules that depend on a failed lookup are reported as unevaluated rather
    // than silently omitted or guessed.
    let head_rule = preflight_verdict(&envelope, "expected_head");
    assert_eq!(head_rule["ok"], false);
    assert!(
        head_rule["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("not evaluated:"),
        "verdict={head_rule}"
    );
}

#[test]
fn observe_dry_run_renders_the_exact_combined_comment_it_would_post() {
    // A marker-only ledger comment renders blank on GitHub, and the final
    // outcome used to need a second comment. The dry run must show the one
    // comment that now carries both, and still write nothing.
    let stub = StubEnv::new();
    let body = gh_stub_with_empty_ledger(&stub, "provider-head");
    let findings = write_findings(&stub, "findings.json", "[]");
    let outcome = stub.tempdir.path().join("outcome.md");
    fs::write(&outcome, format!("{OUTCOME_BODY}\n")).expect("write outcome body");
    let outcome = outcome.to_string_lossy().to_string();
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--findings-file",
            &findings,
            "--body-file",
            &outcome,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["preflight_ok"], true, "{envelope}");
    assert_eq!(envelope["data"]["would_append"], true);
    assert_eq!(preflight_verdict(&envelope, "outcome_body")["ok"], true);
    assert_eq!(
        preflight_verdict(&envelope, "state_comment_body")["ok"],
        true
    );

    let planned = &envelope["data"]["planned_comment"];
    assert_eq!(planned["includes_outcome_body"], true, "{envelope}");
    assert!(
        planned["visible_metadata"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Review closed at head")
    );
    // The reported size is the complete body that would be posted, which is what
    // the provider limit is checked against — so it must equal the byte length of
    // the exact rendered body, not the marker or the outcome alone.
    let (expected_body, _) = combined_ledger_comment("provider-head", OUTCOME_BODY);
    assert_eq!(
        planned["bytes"].as_u64().unwrap_or_default(),
        expected_body.len() as u64,
        "{envelope}"
    );
    assert!(
        envelope["data"]["plan"][0]
            .as_str()
            .unwrap_or_default()
            .contains("in one comment"),
        "{envelope}"
    );

    let log = gh_args_log(&stub);
    for write_marker in PROVIDER_WRITE_MARKERS {
        assert!(
            !log.contains(write_marker),
            "a combined dry run must not write ({write_marker}), log={log}"
        );
    }
}

#[test]
fn observe_dry_run_plans_nothing_when_the_transition_could_not_be_evaluated() {
    // With a drifted head the chain read still runs and fails, so the transition
    // is never evaluated. Nothing may be planned on the strength of a rule that
    // did not run, and the outcome body must still be validated locally.
    let stub = StubEnv::new();
    let body = gh_stub_with_head(&stub, "provider-head");
    let findings = write_findings(&stub, "findings.json", VALID_FINDINGS);
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "stale-head",
            "--findings-file",
            &findings,
            "--body",
            OUTCOME_BODY,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert!(
        envelope["data"].get("planned_comment").is_none(),
        "no write is planned, so no comment shape is reported: {envelope}"
    );
    assert!(
        envelope["data"].get("would_append").is_none(),
        "an unevaluated transition must not predict an append: {envelope}"
    );
    // The outcome body itself is still validated, independently of the provider.
    assert_eq!(preflight_verdict(&envelope, "outcome_body")["ok"], true);
}

#[test]
fn observe_dry_run_fails_the_outcome_verdict_for_a_body_a_live_run_would_reject() {
    // Delivery gates on `preflight_ok`, so a body the live run refuses must fail
    // here too. All three rules are enforced before the first provider call, which
    // is why an unreachable provider does not hide them.
    let stub = StubEnv::new();
    let findings = write_findings(&stub, "findings.json", VALID_FINDINGS);
    let missing = stub
        .tempdir
        .path()
        .join("absent-outcome.md")
        .to_string_lossy()
        .to_string();
    let stub = stub.gh_stub("#!/bin/sh\necho 'provider unreachable' >&2\nexit 99\n");

    for (label, args, expected_code) in [
        (
            "marker injection",
            vec!["--body", "<!-- forge-cli:review-state:v1 deadbeef -->"],
            Some("review_state_comment_invalid"),
        ),
        (
            "hidden html comment",
            vec!["--body", "Approved.\n\n<!--"],
            Some("review_state_comment_invalid"),
        ),
        (
            "local path leak",
            vec!["--body", "outcome at /home/operator/report.md"],
            Some("local_path_present"),
        ),
        (
            "unreadable body file",
            vec!["--body-file", missing.as_str()],
            None,
        ),
    ] {
        let mut argv = vec![
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--findings-file",
            &findings,
        ];
        argv.extend(args);

        let out = run_forge_cli(&stub, &argv);

        assert_eq!(out.code, 0, "{label}: stderr={}", out.stderr);
        let envelope = parse_envelope(&out.stdout);
        let verdict = preflight_verdict(&envelope, "outcome_body");
        assert_eq!(verdict["ok"], false, "{label}: verdict={verdict}");
        assert_eq!(envelope["data"]["preflight_ok"], false, "{label}");
        if let Some(code) = expected_code {
            assert_eq!(verdict["code"], code, "{label}: verdict={verdict}");
        }
        // The findings payload verdict still survives an unreachable provider.
        assert_eq!(
            preflight_verdict(&envelope, "findings_file")["ok"],
            true,
            "{label}"
        );
    }
}

#[test]
fn an_already_current_ledger_still_reports_a_clean_combined_preflight() {
    // Delivery gates on `preflight_ok == true` before a live append. A rerun
    // whose ledger is already current must therefore stay clean while still
    // reporting that nothing — including the outcome — would be posted.
    let stub = StubEnv::new();
    let (seeded, tip) = current_ledger_comment("provider-head");
    let body = gh_stub_with_ledger(&stub, "provider-head", &[seeded]);
    let findings = write_findings(&stub, "findings.json", VALID_FINDINGS);
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--dry-run",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--expected-state",
            &tip,
            "--findings-file",
            &findings,
            "--body",
            "## Delivery outcome",
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["preflight_ok"], true, "{envelope}");
    assert_eq!(envelope["data"]["would_append"], false, "{envelope}");
    assert_eq!(preflight_verdict(&envelope, "outcome_body")["ok"], true);
    assert_eq!(
        preflight_verdict(&envelope, "expected_state_tip")["ok"],
        true
    );
    assert_eq!(
        preflight_verdict(&envelope, "observation_transition")["ok"],
        true
    );
    // Nothing is written, so no comment shape is reported and the conditional
    // `state_comment_body` rule is absent rather than a spurious failure.
    assert!(
        envelope["data"].get("planned_comment").is_none(),
        "{envelope}"
    );
    assert!(
        envelope["data"]["preflight"]
            .as_array()
            .expect("preflight array")
            .iter()
            .all(|verdict| verdict["rule"] != "state_comment_body"),
        "{envelope}"
    );

    let log = gh_args_log(&stub);
    for write_marker in PROVIDER_WRITE_MARKERS {
        assert!(
            !log.contains(write_marker),
            "a dry run must not write ({write_marker}), log={log}"
        );
    }
}

#[test]
fn a_live_combined_observe_reports_appended_and_outcome_posted() {
    // The envelope is the delivery contract: `outcome_posted` must reflect a
    // confirmed provider write, and the posted comment must carry the visible
    // label, the exact marker, and the outcome in ONE body.
    let stub = StubEnv::new();
    let (combined, tip) = combined_ledger_comment("provider-head", OUTCOME_BODY);
    let body = gh_stub_that_accepts_one_append(&stub, "provider-head", &combined);
    let findings = write_findings(&stub, "findings.json", "[]");
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--findings-file",
            &findings,
            "--body",
            OUTCOME_BODY,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["schema_version"],
        "cli.forge-cli.pr.review-loop.observe.v1"
    );
    assert_eq!(envelope["data"]["appended"], true, "{envelope}");
    assert_eq!(envelope["data"]["outcome_posted"], true, "{envelope}");
    assert_eq!(envelope["data"]["state_tip_digest"], tip, "{envelope}");

    // Exactly one comment mutation, and its body carries all three parts.
    let log = gh_args_log(&stub);
    assert_eq!(
        log.matches("--method POST").count(),
        1,
        "one comment mutation only, log={log}"
    );
    for expected in [
        "Review ",
        "<!-- forge-cli:review-state:v1 ",
        "Approved: bounded review converged.",
    ] {
        assert!(log.contains(expected), "missing {expected:?} in log={log}");
    }
}

#[test]
fn a_live_observe_without_an_outcome_body_reports_outcome_posted_false() {
    let stub = StubEnv::new();
    let (marker_only, _) = combined_ledger_comment("provider-head", OUTCOME_BODY);
    // Seed the read-back with the marker-only body the run actually writes.
    let (appended, _) = ledger_comment_for_empty_findings("provider-head");
    assert_ne!(marker_only, appended);
    let body = gh_stub_that_accepts_one_append(&stub, "provider-head", &appended);
    let findings = write_findings(&stub, "findings.json", "[]");
    let stub = stub.gh_stub(&body);

    let out = run_forge_cli(
        &stub,
        &[
            "--format",
            "json",
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--findings-file",
            &findings,
        ],
    );

    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["appended"], true, "{envelope}");
    assert_eq!(envelope["data"]["outcome_posted"], false, "{envelope}");
    // Even with no outcome, the ledger comment is never a bare marker.
    let log = gh_args_log(&stub);
    assert!(log.contains("Review "), "{log}");
}

#[test]
fn observe_rejects_both_outcome_body_forms_at_once() {
    let stub = StubEnv::new();
    let findings = write_findings(&stub, "findings.json", VALID_FINDINGS);
    let stub = stub.gh_stub("#!/bin/sh\nexit 99\n");

    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            "provider-head",
            "--findings-file",
            &findings,
            "--body",
            "inline",
            "--body-file",
            "outcome.md",
        ],
    );

    assert_eq!(out.code, 64, "stdout={} stderr={}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("--body-file"),
        "stderr should name the conflicting flag: {}",
        out.stderr
    );
}

#[test]
fn observe_help_documents_both_findings_file_shapes_and_the_combined_outcome() {
    let stub = StubEnv::new();
    let out = run_forge_cli(&stub, &["pr", "review-loop", "observe", "--help"]);
    assert_eq!(out.code, 0, "stderr={}", out.stderr);
    for expected in [
        "lifecycle_fingerprint",
        "<category>:<component>:<invariant>",
        "disposition",
        "--dry-run",
        "--body-file",
        "checkpoint sentence",
        "outcome_posted",
        // The combined form is only correct for a single-shot outcome; a caller
        // must be able to learn that without reading the spec.
        "APPLICABILITY",
        "REFRESH",
    ] {
        assert!(
            out.stdout.contains(expected),
            "observe --help missing {expected:?}: stdout={}",
            out.stdout
        );
    }
}

#[test]
fn designated_assignment_cannot_observe_without_explicit_handoff() {
    let head = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let stub = StubEnv::new();
    let script = gh_stub_with_empty_ledger(&stub, head);
    let findings = stub.tempdir.path().join("clean.json");
    fs::write(&findings, "[]").unwrap();
    let stub = stub
        .gh_stub(&script)
        .env("AGENT_REVIEWER_SESSION", "reviewer-session")
        .env("AGENT_SESSION_ID", "worker-session");
    let output = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "--dry-run",
            "pr",
            "review-loop",
            "observe",
            "7",
            "--expected-head",
            head,
            "--auto-state",
            "--findings-file",
            findings.to_str().unwrap(),
        ],
    );
    let envelope = parse_envelope(&output.stdout);
    assert_eq!(
        envelope["data"]["preflight_ok"], false,
        "assigned delivery must stop until explicit reviewer handoff exists"
    );
    assert!(
        !fs::read_to_string(stub.tempdir.path().join("gh-args.log"))
            .unwrap()
            .contains("--method POST")
    );
}

/// A chain of three observations of one open blocking finding: the
/// no-progress ceiling.
fn ceiling_records() -> Vec<forge_cli::ops::review_state::ReviewStateRecord> {
    use forge_cli::ops::review_state::{
        ReviewFindingObservation, ReviewFindingStatus, ReviewStatePayload, ReviewStateRecord,
        observe_review_loop,
    };
    let rows = vec![ReviewFindingObservation {
        fingerprint: "correctness:review-loop:ceiling".into(),
        root_cause_fingerprint: None,
        blocking: true,
        status: ReviewFindingStatus::Open,
        threads: vec![],
    }];
    let mut previous = None;
    let mut records: Vec<ReviewStateRecord> = Vec::new();
    for head in ["head-1", "head-2", "head-3"] {
        let state = observe_review_loop(previous.as_ref(), head, &rows)
            .unwrap()
            .state;
        let record = ReviewStateRecord::new(
            "acme/widgets",
            7,
            head,
            records.len() as u64,
            records.last().map(|r| r.record_digest.clone()),
            ReviewStatePayload::ReviewLoop {
                state: state.clone(),
            },
        )
        .unwrap();
        previous = Some(state);
        records.push(record);
    }
    records
}

#[test]
fn ceiling_inspect_explains_the_supported_next_step_without_writing() {
    use forge_cli::ops::review_state::render_state_comment_body;
    let records = ceiling_records();
    let stub = StubEnv::new();
    let bodies: Vec<_> = records
        .iter()
        .map(|record| render_state_comment_body(record, None).unwrap())
        .collect();
    let body = gh_stub_with_ledger(&stub, "head-3", &bodies);
    let stub = stub.gh_stub(&body);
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
            "review-loop",
            "inspect",
            "7",
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["data"]["state"]["no_progress_rounds"], 2);
    let proposal = forge_cli::ops::review_state::extension_proposal_digest(
        &records.last().unwrap().record_digest,
        "review_no_progress",
        "max_no_progress_rounds",
        1,
    )
    .unwrap();
    assert_eq!(
        envelope["data"]["ceiling_proposal"]["proposal_digest"],
        proposal
    );
    assert_eq!(
        envelope["data"]["ceiling_proposal"]["approval_marker"],
        format!(
            "<!-- forge-cli:review-loop-extension:v1 proposal={proposal} field=max_no_progress_rounds increment=1 -->"
        )
    );
    assert_eq!(envelope["data"]["appended"], false);
    let calls = fs::read_to_string(stub.tempdir.path().join("gh-args.log")).unwrap();
    assert!(!calls.contains("--method POST"), "{calls}");
}

#[test]
fn ceiling_extend_dry_run_emits_its_own_schema_without_writing() {
    use forge_cli::ops::review_state::render_state_comment_body;
    let records = ceiling_records();
    let tip = records.last().unwrap().record_digest.clone();
    let proposal = forge_cli::ops::review_state::extension_proposal_digest(
        &tip,
        "review_no_progress",
        "max_no_progress_rounds",
        1,
    )
    .unwrap();
    let stub = StubEnv::new();
    let bodies: Vec<_> = records
        .iter()
        .map(|record| render_state_comment_body(record, None).unwrap())
        .collect();
    let body = gh_stub_with_ledger(&stub, "head-3", &bodies);
    let stub = stub.gh_stub(&body);
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "--dry-run",
            "pr",
            "review-loop",
            "extend",
            "7",
            "--expected-head",
            "head-3",
            "--expected-state",
            &tip,
            "--stop-code",
            "review_no_progress",
            "--budget-field",
            "max_no_progress_rounds",
            "--proposal-digest",
            &proposal,
            "--approval-comment",
            "42",
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(
        envelope["schema_version"],
        "cli.forge-cli.pr.review-loop.extend.v1"
    );
    let calls = fs::read_to_string(stub.tempdir.path().join("gh-args.log")).unwrap();
    assert!(!calls.contains("--method POST"), "{calls}");
    assert!(!calls.contains("issues/comments/42"), "{calls}");
}

#[test]
fn ceiling_extension_requires_fresh_exact_approval_and_preserves_history() {
    use forge_cli::ops::review_state::{
        self, ReviewFindingObservation, ReviewFindingStatus, ReviewStatePayload, ReviewStateRecord,
    };
    let rows = vec![ReviewFindingObservation {
        fingerprint: "correctness:review-loop:ceiling".into(),
        root_cause_fingerprint: None,
        blocking: true,
        status: ReviewFindingStatus::Open,
        threads: vec![],
    }];
    for case in [
        "unauthorized",
        "valid",
        "wrong-digest",
        "wrong-field",
        "wrong-increment",
        "off-ceiling",
    ] {
        let mut previous = None;
        let mut records: Vec<ReviewStateRecord> = Vec::new();
        for head in ["head-1", "head-2", "head-3"] {
            let mut state = review_state::observe_review_loop(previous.as_ref(), head, &rows)
                .unwrap()
                .state;
            if head == "head-3" && case == "off-ceiling" {
                state.budget.max_no_progress_rounds += 1;
            }
            let record = ReviewStateRecord::new(
                "acme/widgets",
                7,
                head,
                records.len() as u64,
                records.last().map(|r| r.record_digest.clone()),
                ReviewStatePayload::ReviewLoop {
                    state: state.clone(),
                },
            )
            .unwrap();
            previous = Some(state);
            records.push(record);
        }
        let tip = records.last().unwrap().record_digest.clone();
        let proposal = review_state::extension_proposal_digest(
            &tip,
            "review_no_progress",
            "max_no_progress_rounds",
            1,
        )
        .unwrap();
        let marker = format!(
            "<!-- forge-cli:review-loop-extension:v1 proposal={proposal} field=max_no_progress_rounds increment=1 -->"
        );
        let mut extended = previous.unwrap();
        extended.budget.max_no_progress_rounds += 1;
        extended.extensions.push(review_state::ReviewLoopExtension {
            proposal_digest: proposal.clone(),
            approval_reference: "https://github.com/acme/widgets/pull/7#issuecomment-21".into(),
            budget_field: "max_no_progress_rounds".into(),
            increment: 1,
        });
        let extension = ReviewStateRecord::new(
            "acme/widgets",
            7,
            "head-3",
            3,
            Some(tip.clone()),
            ReviewStatePayload::ReviewLoop { state: extended },
        )
        .unwrap();
        let page = |rows: &[ReviewStateRecord]| {
            serde_json::json!({"data":{"viewer":{"login":"forge-bot"},"repository":{"pullRequest":{"comments":{"nodes":rows.iter().map(|r|serde_json::json!({"author":{"login":"forge-bot"},"authorAssociation":"OWNER","body":r.marker().unwrap(),"createdAt":"2026-07-20T12:00:01Z"})).collect::<Vec<_>>(),"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}}).to_string()
        };
        let before = page(&records);
        let mut after_records = records.clone();
        after_records.push(extension);
        let after = page(&after_records);
        let approval = serde_json::json!({"html_url":"https://github.com/acme/widgets/pull/7#issuecomment-21","issue_url":"https://api.github.com/repos/acme/widgets/issues/7","user":{"login":"maintainer"},"author_association":if case == "unauthorized" { "NONE" } else { "MEMBER" },"created_at":"2026-07-20T12:00:02Z","body":marker}).to_string();
        let stub = StubEnv::new();
        let posts = stub.tempdir.path().join("posted");
        let script = gh_stub_with_head(&stub, "head-3").replace("esac\necho \"stub: unscripted gh args: $*\" >&2", &format!(r#"  "api graphql")
    if [ -f "{posts}" ]; then
      cat <<'AFTER'
{after}
AFTER
    else
      cat <<'BEFORE'
{before}
BEFORE
    fi
    exit 0 ;;
  "api repos/acme/widgets/issues/comments/21")
    cat <<'APPROVAL'
{approval}
APPROVAL
    exit 0 ;;
esac
case "$1" in
  api) echo post >> "{posts}"; echo "https://github.com/acme/widgets/pull/7#issuecomment-22"; exit 0 ;;
esac
echo "stub: unscripted gh args: $*" >&2"#, posts=posts.display()));
        let stub = stub.gh_stub(&script);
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
                "review-loop",
                "extend",
                "7",
                "--expected-head",
                "head-3",
                "--expected-state",
                &tip,
                "--proposal-digest",
                if case == "wrong-digest" {
                    "sha256:wrong"
                } else {
                    &proposal
                },
                "--stop-code",
                "review_no_progress",
                "--budget-field",
                if case == "wrong-field" {
                    "max_repair_rounds"
                } else {
                    "max_no_progress_rounds"
                },
                "--increment",
                if case == "wrong-increment" { "2" } else { "1" },
                "--approval-comment",
                "21",
            ],
        );
        if case == "valid" {
            assert_eq!(out.code, 0, "{} {}", out.stderr, out.stdout);
            let envelope = parse_envelope(&out.stdout);
            assert_eq!(
                envelope["data"]["state"]["budget"]["max_no_progress_rounds"],
                3
            );
            assert_eq!(envelope["data"]["state"]["no_progress_rounds"], 2);
            assert_eq!(envelope["data"]["generation"], 3);
            assert_eq!(fs::read_to_string(posts).unwrap(), "post\n");
        } else {
            assert_ne!(out.code, 0);
            assert_eq!(
                parse_envelope(&out.stdout)["error"]["code"],
                if case == "unauthorized" {
                    "review_extension_approval_invalid"
                } else {
                    "review_extension_invalid"
                }
            );
            assert!(!posts.exists());
        }
    }
}

#[test]
fn inspect_omits_ceiling_proposal_when_ceiling_conditions_do_not_hold() {
    use forge_cli::ops::review_state::{
        self, ReviewFindingObservation, ReviewFindingStatus, ReviewLoopHardStop,
        ReviewStatePayload, ReviewStateRecord,
    };
    for case in ["below-ceiling", "no-open-blocking", "durable-stop"] {
        let rows = vec![ReviewFindingObservation {
            fingerprint: "correctness:review-loop:guard".into(),
            root_cause_fingerprint: None,
            blocking: true,
            status: ReviewFindingStatus::Open,
            threads: vec![],
        }];
        let mut records: Vec<ReviewStateRecord> = vec![];
        let mut previous = None;
        for head in ["head-1", "head-2", "head-3"] {
            let mut state = review_state::observe_review_loop(previous.as_ref(), head, &rows)
                .unwrap()
                .state;
            if head == "head-3" {
                match case {
                    "below-ceiling" => state.budget.max_no_progress_rounds += 1,
                    "no-open-blocking" => {
                        state.findings.values_mut().next().unwrap().blocking = false
                    }
                    "durable-stop" => {
                        state.hard_stop = Some(ReviewLoopHardStop {
                            code: "review_no_progress".into(),
                            budget_field: "max_no_progress_rounds".into(),
                            increment: 1,
                            proposal_digest: "sha256:proposal".into(),
                            attempted_head_sha: head.into(),
                            observation_digest: "sha256:observation".into(),
                            extension_applied: false,
                        })
                    }
                    _ => unreachable!(),
                }
            }
            let record = ReviewStateRecord::new(
                "acme/widgets",
                7,
                head,
                records.len() as u64,
                records.last().map(|r| r.record_digest.clone()),
                ReviewStatePayload::ReviewLoop {
                    state: state.clone(),
                },
            )
            .unwrap();
            previous = Some(state);
            records.push(record);
        }
        let stub = StubEnv::new();
        let bodies: Vec<_> = records.iter().map(|r| r.marker().unwrap()).collect();
        let script = gh_stub_with_ledger(&stub, "head-3", &bodies);
        let stub = stub.gh_stub(&script);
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
                "review-loop",
                "inspect",
                "7",
            ],
        );
        assert_eq!(out.code, 0, "{case}: {} {}", out.stdout, out.stderr);
        assert!(
            parse_envelope(&out.stdout)["data"]
                .get("ceiling_proposal")
                .is_none(),
            "{case}: {}",
            out.stdout
        );
        let calls = fs::read_to_string(stub.tempdir.path().join("gh-args.log")).unwrap();
        assert!(!calls.contains("--method POST"), "{case}: {calls}");
    }
}
