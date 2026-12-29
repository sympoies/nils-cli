use super::*;
use pretty_assertions::assert_eq;

#[test]
fn full_genesis_and_repair_scope_bind_exact_comparisons() {
    let stub = StubEnv::new().gh_stub("");
    provider(&stub, HEAD, Some(MEDIUM), Some(ENABLED));
    let out = submit(&stub, HEAD, "[]", &[]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = inspect(&stub);
    let review = &data["tier"]["review"];
    assert_eq!(review["scope"], "full");
    assert_eq!(review["head"], HEAD);
    assert_eq!(review["base"], data["tier"]["merge_base"]);
    provider(&stub, REPAIR, Some(MEDIUM), Some(ENABLED));
    let before = ledger(&stub);
    for (base, head) in [(REPAIR, REPAIR), (HEAD, HEAD)] {
        let wrong = json!({"review":{"scope":"repair_diff","base":base,"head":head},"findings":[]});
        let out = submit(&stub, REPAIR, &wrong.to_string(), &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_scope_invalid"
        );
        assert_eq!(ledger(&stub), before);
    }
    let input = json!({"review":{"scope":"repair_diff","base":HEAD,"head":REPAIR},"findings":[]});
    let out = submit(
        &stub,
        REPAIR,
        &input.to_string(),
        &["--auto-state", "--preflight"],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = inspect(&stub);
    assert_eq!(data["tier"]["review"], input["review"]);
    let out = submit(&stub, REPAIR, &input.to_string(), &["--auto-state"]);
    assert_eq!(parse_envelope(&out.stdout)["data"]["appended"], false);
}

#[test]
fn repair_diff_without_full_review_and_unassigned_reverse_claim_are_refused() {
    for (review, code) in [
        (
            json!({"scope":"repair_diff","head":HEAD,"base":REPAIR}),
            "review_scope_invalid",
        ),
        (
            json!({"scope":"full","head":HEAD,"base":"3".repeat(40),
            "reverse_check":{"head":HEAD,"test":"cargo test queue","observed_failure":"assertion failed","paths":["docs/guide.md"]}}),
            "review_reverse_writer_required",
        ),
    ] {
        let stub = StubEnv::new().gh_stub("");
        provider(&stub, HEAD, Some(HIGH), Some(ENABLED));
        let out = submit(
            &stub,
            HEAD,
            &json!({"review":review,"findings":[]}).to_string(),
            &[],
        );
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            code,
            "{}",
            out.stdout
        );
        assert!(ledger(&stub).is_empty());
    }
}

#[test]
fn high_admission_requires_reverse_proof_on_direct_and_queue_routes() {
    let fixture = StubEnv::new().gh_stub("");
    provider(&fixture, HEAD, Some(HIGH), Some(ENABLED));
    let out = submit(&fixture, HEAD, "[]", &[]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_refused(&fixture, HEAD, HIGH, &[], "review_reverse_check_required");
}

fn assert_refused(fixture: &StubEnv, head: &str, risk: &str, files: &[(&str, &str)], code: &str) {
    assert_admission(fixture, head, risk, files, Some(ENABLED), Some(code));
}

fn assert_admission(
    fixture: &StubEnv,
    head: &str,
    risk: &str,
    files: &[(&str, &str)],
    config: Option<&str>,
    refusal: Option<&str>,
) {
    use super::super::super::{
        pr_merge::{github_merge_stub_full, make_github_repo},
        support::run_forge_cli_in,
    };
    let nodes = read_records(fixture)
        .iter()
        .map(|r| {
            json!({"author":{"login":"maintainer"},"authorAssociation":"MEMBER",
            "body":r.marker().unwrap(),"createdAt":"2026-07-20T12:00:00Z"})
            .to_string()
        })
        .collect::<Vec<_>>()
        .join(",");
    for queue in [true, false]
        .into_iter()
        .filter(|q| !q || refusal.is_some())
    {
        let tmp = make_github_repo(Some("[review_convergence]\nrequire = true\n"));
        let repo = tmp.path().join("repo");
        let stub = StubEnv::new();
        let enqueued = stub.tempdir.path().join("enqueued");
        let policy = json!({"data":{"repository":{
            "mergeQueue":queue.then(||json!({"configuration":{"mergeMethod":"SQUASH"}})),
            "issues":{"nodes":[]},"pullRequest":{"id":"PR_node7","isInMergeQueue":false}
        }}});
        let script=github_merge_stub_full(&stub,"","",refusal!=Some("awaiting_designated_review"),None,
            r#"[{"name":"ci","bucket":"pass","state":"COMPLETED","isRequired":true}]"#,
            &policy.to_string(),&format!("      *\"ForgeEnqueuePullRequest\"*) touch {}; exit 98 ;;",enqueued.display()))
            .replace(r#""comments":{"nodes":[]"#,&format!(r#""comments":{{"nodes":[{nodes}]"#))
            .replace("head123",head).replace("  \"api --paginate\"",r#"  "api repos/acme/widgets") echo '{"full_name":"acme/widgets","default_branch":"stable"}' ;;
  "api --paginate""#);
        let stub = stub.gh_gate_stub(&tier_retry::with_files(
            &script,
            head,
            Some(risk),
            config,
            files,
        ));
        let out = run_forge_cli_in(
            &stub,
            &[
                "--provider",
                "github",
                "--repo",
                "acme/widgets",
                "--format",
                "json",
                "pr",
                "merge",
                "7",
                "--keep-branch",
                "--review-convergence=false",
            ],
            Some(&repo),
        );
        let Some(code) = refusal else {
            assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
            assert!(stub.tempdir.path().join("github-merged").exists());
            continue;
        };
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            code,
            "{} {}",
            out.stdout,
            out.stderr
        );
        assert!(!enqueued.exists());
        assert!(!stub.tempdir.path().join("github-merged").exists());
    }
}

#[test]
fn stats_uses_trusted_review_times_once_per_head() {
    let stub = StubEnv::new().gh_stub("");
    for head in [HEAD, REPAIR] {
        provider(&stub, head, Some(MEDIUM), Some(ENABLED));
        let out = submit(&stub, head, "[]", &["--auto-state"]);
        assert_eq!(out.code, 0, "{}", out.stdout);
    }
    let bodies = read_records(&stub)
        .iter()
        .map(|r| r.marker().unwrap())
        .collect::<Vec<_>>();
    let script = gh_stub_with_ledger(&stub, REPAIR, &bodies)
        .replace("\"OPEN\"", "\"MERGED\"")
        .replace(
            "\"mergedAt\": \"\"",
            "\"mergedAt\": \"2026-07-21T00:00:00Z\"",
        )
        .replacen("2026-07-20T12:00:00Z", "2026-07-20T11:30:00Z", 1);
    stub.write_stub("gh", &script);
    let out = run_forge_cli(&stub, &[COMMON, &["stats", "--pr", "7,7"]].concat());
    let report = &parse_envelope(&out.stdout)["data"];
    assert_eq!(report["rows"][0]["review_seconds"], 1800, "{report}");
    assert_eq!(report["by_tier"]["medium"]["repair_rounds"]["1"], 1);
    assert_eq!(report["by_tier"]["medium"]["review_seconds"], json!([1800]));
}

const RISK: &str = "tests = ['tests/**']\nmedium = ['app/**']";
const FILES: &[(&str, &str)] = &[
    ("src/queue.rs", "fixed"),
    ("tests/queue.rs", "assert"),
    ("app/read.rs", "edit"),
];

fn assigned() -> StubEnv {
    use forge_cli::ops::{
        pr_review_handoff::ReviewHandoff,
        review_state::{ReviewStatePayload, ReviewStateRecord, sha256_digest},
    };
    let stub = StubEnv::new().gh_stub("");
    let assignment = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        0,
        None,
        ReviewStatePayload::ReviewHandoff {
            handoff: ReviewHandoff {
                approval_policy: Default::default(),
                coordinator_digest: sha256_digest(b"coordinator"),
                reviewer_digest: sha256_digest(b"review-session"),
                review_author: "forge-bot".into(),
                base_sha: "3".repeat(40),
                assigned_head: HEAD.into(),
                returned_reason: None,
                assignment_generation: 1,
                surrendered: false,
                coordinator_transfer: None,
                base_ref: "main".into(),
            },
        },
    )
    .unwrap();
    fs::write(
        stub.tempdir.path().join("ledger.jsonl"),
        format!("{}\n", json!(assignment.marker().unwrap())),
    )
    .unwrap();
    let broker = stub.tempdir.path().join("broker");
    let reply = json!({"schema_version":"cli.agent-session.broker-identity.v1","ok":true,
        "data":{"schema_version":"agent-session.forge-binding.v1","session_id":"review-session",
         "session_incarnation":"current", "session_created_at":"2026-07-20T10:00:00Z",
         "root":{"machine":"source","session_id":"review-session","session_created_at":"2026-07-20T10:00:00Z"},
         "parent":null,"initiator":"operator","role":"reviewer","attested_role":null}});
    stub.write_stub(
        "broker",
        &format!("#!/bin/sh\ncat <<'JSON'\n{reply}\nJSON\n"),
    );
    stub.env("AGENT_SESSION_ID", "review-session")
        .env("AGENT_SESSION_RUNTIME_ID", "current")
        .env("FORGE_IDENTITY_AGENT_SESSION_BIN", broker.to_string_lossy())
        .env("AGENT_REVIEW_ASSIGNMENT_GENERATION", "1")
}

fn claim(paths: &[&str]) -> String {
    json!({"review":{"scope":"full","head":HEAD,"base":"3".repeat(40),
        "reverse_check":{"head":HEAD,"test":"cargo test queue","observed_failure":"assertion failed","paths":paths}},"findings":[]}).to_string()
}

#[test]
fn assigned_proof_requires_changed_code_test_and_high_path() {
    let stub = assigned();
    provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), FILES);
    let before = ledger(&stub);
    for paths in [
        vec!["src/queue.rs"],
        vec!["tests/queue.rs"],
        vec!["src/queue.rs", "tests/missing.rs"],
        vec!["app/read.rs", "tests/queue.rs"],
    ] {
        let out = submit(&stub, HEAD, &claim(&paths), &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_reverse_check_invalid",
            "{}",
            out.stdout
        );
        assert_eq!(ledger(&stub), before);
    }
    let out = submit(
        &stub,
        HEAD,
        &claim(&["src/queue.rs", "tests/queue.rs"]),
        &["--auto-state"],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let proof = &inspect(&stub)["tier"]["review"]["reverse_check"];
    assert_eq!(proof["blobs"].as_object().unwrap().len(), 2);
    assert_eq!(proof["head"], HEAD);
}

#[test]
fn unrelated_repair_keeps_proof_but_replacing_code_or_test_blocks_both_routes() {
    let stub = assigned();
    provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), FILES);
    let out = submit(
        &stub,
        HEAD,
        &claim(&["src/queue.rs", "tests/queue.rs"]),
        &["--auto-state"],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    for (index, code) in [
        (0, "review_reverse_check_stale"),
        (1, "review_reverse_check_stale"),
        (2, "awaiting_designated_review"),
    ] {
        let mut files = FILES.to_vec();
        files[index].1 = "replacement";
        provider_files(&stub, REPAIR, Some(RISK), Some(ENABLED), &files);
        let input =
            json!({"review":{"scope":"repair_diff","base":HEAD,"head":REPAIR},"findings":[]});
        let out = submit(&stub, REPAIR, &input.to_string(), &["--auto-state"]);
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
        assert_refused(&stub, REPAIR, RISK, &files, code);
    }
}

#[test]
fn stats_counts_a_stop_once_and_excludes_the_later_approval_time() {
    let (stub, stop) = stopped(MEDIUM);
    assert_eq!(extend(&stub, &stop, "maintainer")["ok"], true);
    let bodies = read_records(&stub)
        .iter()
        .map(|r| r.marker().unwrap())
        .collect::<Vec<_>>();
    let script = gh_stub_with_ledger(&stub, REPAIR, &bodies)
        .replace("\"OPEN\"", "\"MERGED\"")
        .replace(
            "\"mergedAt\": \"\"",
            "\"mergedAt\": \"2026-07-21T00:00:00Z\"",
        )
        .replacen("2026-07-20T12:00:00Z", "2026-07-20T11:30:00Z", 1)
        .replacen("2026-07-20T12:00:00Z", "2026-07-20T11:45:00Z", 1);
    stub.write_stub("gh", &script);
    let out = run_forge_cli(&stub, &[COMMON, &["stats", "--pr", "7"]].concat());
    let report = &parse_envelope(&out.stdout)["data"];
    assert_eq!(report["rows"][0]["review_seconds"], 900, "{report}");
    assert_eq!(
        report["by_tier"]["medium"]["stops_by_day"],
        json!({"2026-07-20":1})
    );
}

#[test]
fn only_a_manual_raise_allows_proof_without_a_high_path() {
    let stub = assigned();
    provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), &FILES[1..]);
    let out = submit(
        &stub,
        HEAD,
        &claim(&["app/read.rs", "tests/queue.rs"]),
        &["--auto-state", "--raise-tier", "high"],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let tier = &inspect(&stub)["tier"];
    assert_eq!(tier["calculated"], "medium");
    assert_eq!(tier["effective"], "high");
}

#[test]
fn high_admission_grandfathers_old_reviews_and_respects_policy_removal() {
    for (initial, current) in [(None, Some(ENABLED)), (Some(ENABLED), None)] {
        let fixture = StubEnv::new().gh_stub("");
        provider(&fixture, HEAD, Some(HIGH), initial);
        let out = submit(&fixture, HEAD, "[]", &[]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        assert_admission(&fixture, HEAD, HIGH, &[], current, None);
    }
}

#[test]
fn matching_writer_environment_without_live_broker_identity_cannot_attest() {
    let stub = assigned().env("AGENT_SESSION_RUNTIME_ID", "different");
    provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), FILES);
    let before = ledger(&stub);
    let out = submit(
        &stub,
        HEAD,
        &claim(&["src/queue.rs", "tests/queue.rs"]),
        &["--auto-state"],
    );
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_reverse_writer_required",
        "{}",
        out.stdout
    );
    assert_eq!(ledger(&stub), before);
}
