//! Exercise explicit no-review through the delivery chain. Record the exact
//! posted provider body so the ordinary trusted-ledger reader must admit it.
use super::{
    CmdOutput, FIXTURE_CHECKS_JSON, FIXTURE_EMPTY_CHECKS_JSON, FIXTURE_FAILED_CHECKS_JSON,
    FIXTURE_PENDING_CHECKS_JSON, FULL_PR_VIEW_JSON, MERGED_PR_VIEW_JSON, StubEnv, fs,
    make_git_repo, parse_envelope, run_in_repo, write_chain_stub_with_checks,
    write_zero_required_checks_stub,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha1::{Digest, Sha1};

fn run_case(policy: &str, viewer: &str, checks: &str) -> (StubEnv, CmdOutput) {
    let repo = make_git_repo();
    let stub = StubEnv::new();
    let head = "1".repeat(40);
    let base = "2".repeat(40);
    let tip = base.clone();
    let blob = "4".repeat(40);
    let hash = format!(
        "{:x}",
        Sha1::digest(format!("blob {}\0{}", policy.len(), policy))
    );
    let content = STANDARD.encode(policy);
    let mut view: serde_json::Value = serde_json::from_str(FULL_PR_VIEW_JSON).unwrap();
    let slug = view["headRepository"]["nameWithOwner"]
        .as_str()
        .unwrap()
        .to_string();
    view["headRefOid"] = head.clone().into();
    let path = write_chain_stub_with_checks(
        &stub,
        &view.to_string(),
        MERGED_PR_VIEW_JSON,
        false,
        checks,
        checks,
    );
    let provider = fs::read_to_string(&path)
        .unwrap()
        .replace("fixture-head", &head);
    let receipt = stub.tempdir.path().join("receipt");
    let before = format!(
        r#"
case "$1 $2" in
  "api repos/{slug}") echo '{{"full_name":"{slug}","default_branch":"main"}}'; exit 0 ;;
  "api repos/{slug}/git/ref/heads/main") echo '{{"ref":"refs/heads/main","object":{{"sha":"{tip}"}}}}'; exit 0 ;;
  "api repos/{slug}/git/commits/"*) id="$(basename "$2")"; echo '{{"sha":"'"$id"'","tree":{{"sha":"'"$id"'"}}}}'; exit 0 ;;
  "api repos/{slug}/git/trees/{tip}?recursive=1") echo '{{"sha":"{tip}","truncated":false,"tree":[{{"path":".forge-review-risk.toml","mode":"100644","type":"blob","sha":"{hash}"}}]}}'; exit 0 ;;
  "api repos/{slug}/contents/.forge-review-risk.toml?ref={tip}") echo '{{"type":"file","size":{size},"sha":"{hash}"}}';exit 0 ;;
  "api repos/{slug}/git/blobs/{hash}") echo '{{"sha":"{hash}","size":{size},"content":"{content}","encoding":"base64"}}';exit 0 ;;
  "api repos/{slug}/pulls/123") case "$*" in
    *"changed_files"*) echo '{{"head":"{head}","base":"{base}","author":"publisher","body":"","changed_files":1}}' ;;
    *".user.login"*) echo 'publisher' ;;
    *".base.sha"*) echo '{base}' ;;
    *".head.sha"*) echo '{head}' ;;
    *) exit 99 ;;
    esac; exit 0 ;;
  "api repos/{slug}/collaborators/publisher/permission") echo '{{"user":{{"login":"publisher"}},"permission":"write"}}'; exit 0 ;;
  "api repos/{slug}/pulls/123/files?per_page=100&page=1") echo '[{{"filename":"dist/index.json","status":"added","sha":"{blob}","additions":1,"deletions":0}}]';exit 0 ;;
  "api repos/{slug}/compare/{base}...{head}") echo '{{"sha":"{base}"}}';exit 0 ;;
  "api repos/{slug}/git/trees/{head}?recursive=1") echo '{{"sha":"{head}","truncated":false,"tree":[{{"path":".forge-review-risk.toml","mode":"100644","type":"blob","sha":"{hash}"}},{{"path":"dist/index.json","type":"blob","mode":"100644","sha":"{blob}"}}]}}';exit 0 ;;
  "api repos/{slug}/issues/123/comments") for field in "$@"; do case "$field" in body=*) printf '%s' "$field" >> "{receipt}" ;; esac; done; echo "https://github.com/{slug}/issues/123#issuecomment-7"; exit 0 ;;
  "api graphql") case "$*" in
    *"authorAssociation body createdAt"*)
        python3 -c 'import sys,json,pathlib; p=pathlib.Path(sys.argv[1]); nodes=[dict(author=dict(login="publisher"),authorAssociation="MEMBER",body=p.read_text()[5:],createdAt="2026-06-01T01:00:00Z",lastEditedAt=None,fullDatabaseId=7)] if p.exists() else []; print(json.dumps(dict(data=dict(viewer=dict(login=sys.argv[2]),repository=dict(pullRequest=dict(comments=dict(nodes=nodes,pageInfo=dict(hasNextPage=False,endCursor=None))))))))' "{receipt}" "{viewer}"; exit 0 ;;
  esac ;;
esac
"#,
        size = policy.len(),
        receipt = receipt.display()
    );
    let (first, rest) = provider.split_once('\n').unwrap();
    fs::write(&path, format!("{first}\n{before}\n{rest}")).unwrap();
    let stub = stub.env("FORGE_CLI_GH_BIN", path.to_string_lossy());
    let args = &[
        "--provider",
        "github",
        "--format",
        "json",
        "pr",
        "deliver",
        "--no-review",
        "--no-merge",
        "--kind",
        "feature",
        "--title",
        "feat: publish generated index",
        "--body",
        "## Summary\n\nRebuild the index.\n\n## Test plan\n\nCI reproduction.\n",
        "--head",
        "feat/sample",
        "--base",
        "main",
        "--timeout",
        "1s",
    ];
    let root = repo.path().join("repo");
    let out = run_in_repo(&stub, &root, args);
    if out.code == 0 {
        let first = fs::read(&receipt).expect("successful delivery records an exemption");
        let retry = run_in_repo(&stub, &root, args);
        assert_eq!(retry.code, 0, "{} {}", retry.stdout, retry.stderr);
        assert_eq!(
            fs::read(&receipt).unwrap(),
            first,
            "a repeated delivery cannot publish a second observation"
        );
        let original = fs::read_to_string(&path).unwrap();
        for tampered in [
            original.replace(
                r#"author=dict(login="publisher")"#,
                r#"author=dict(login="other")"#,
            ),
            original.replace(
                "lastEditedAt=None",
                r#"lastEditedAt="2026-06-01T01:01:00Z""#,
            ),
        ] {
            fs::write(&path, tampered).unwrap();
            let denied = run_in_repo(&stub, &root, args);
            assert_ne!(denied.code, 0);
            assert_eq!(
                parse_envelope(&denied.stdout)["error"]["code"],
                "review_exception_writer_mismatch",
                "{}",
                denied.stdout
            );
            assert_eq!(fs::read(&receipt).unwrap(), first);
        }
    }
    (stub, out)
}

const GENERATED: &str = "generated = ['dist/**']\ngenerated_check = 'test'\n";

#[test]
fn verified_owner_records_one_exact_head_exception_across_retries_without_promotion() {
    let (stub, out) = run_case(GENERATED, "publisher", FIXTURE_CHECKS_JSON);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let marker = fs::read_to_string(stub.tempdir.path().join("receipt")).unwrap();
    let row = forge_cli::ops::review_state::parse_state_marker(&marker)
        .unwrap()
        .unwrap();
    assert_eq!(row.expected_head, "1".repeat(40));
    assert!(row.tier.unwrap().exemption.is_some());
    assert!(!stub.tempdir.path().join("ready-called").exists());
    assert!(!stub.tempdir.path().join("merge-called").exists());
}

#[test]
fn unqualified_delivery_never_publishes_an_exemption() {
    for (policy, viewer, code) in [
        (GENERATED, "observer", "review_risk_incomplete"),
        (
            "docs = ['dist/**']",
            "publisher",
            "review_exception_ineligible",
        ),
        (
            "generated = ['dist/**']",
            "publisher",
            "generated_output_unverified",
        ),
    ] {
        let (stub, out) = run_case(policy, viewer, FIXTURE_CHECKS_JSON);
        assert_ne!(out.code, 0);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            code,
            "{}",
            out.stdout
        );
        assert!(!stub.tempdir.path().join("receipt").exists());
        assert!(!stub.tempdir.path().join("ready-called").exists());
        assert!(!stub.tempdir.path().join("merge-called").exists());
    }
}

#[test]
fn no_review_delivery_needs_default_branch_policy_even_if_all_visible_checks_pass() {
    let repo = make_git_repo();
    let stub = StubEnv::new();
    let gh = write_zero_required_checks_stub(&stub, FIXTURE_CHECKS_JSON);
    let stub = stub.env("FORGE_CLI_GH_BIN", gh.to_string_lossy());
    let out = run_in_repo(
        &stub,
        &repo.path().join("repo"),
        &[
            "--provider",
            "github",
            "--format",
            "json",
            "pr",
            "deliver",
            "--no-review",
            "--kind",
            "feature",
            "--title",
            "feat: publish generated output",
            "--body",
            "## Summary\n\nRegenerate the index.\n\n## Test plan\n\nReproduced.\n",
            "--head",
            "feat/sample",
            "--base",
            "main",
            "--timeout",
            "20s",
        ],
    );
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_policy_required"
    );
    for name in ["ready-called", "merge-called"] {
        assert!(!stub.tempdir.path().join(name).exists());
    }
}

#[test]
fn a_reproduction_name_alone_cannot_pass_failed_absent_or_pending_ci() {
    for checks in [
        FIXTURE_EMPTY_CHECKS_JSON,
        FIXTURE_PENDING_CHECKS_JSON,
        FIXTURE_FAILED_CHECKS_JSON,
    ] {
        let (stub, out) = run_case(GENERATED, "publisher", checks);
        assert_ne!(out.code, 0);
        assert!(!stub.tempdir.path().join("receipt").exists());
        assert!(!stub.tempdir.path().join("ready-called").exists());
        assert!(!stub.tempdir.path().join("merge-called").exists());
    }
}

#[test]
fn required_success_must_include_the_pinned_reproducer_name() {
    let (stub, out) = run_case(
        "generated = ['dist/**']\ngenerated_check = 'rebuild-and-compare'",
        "publisher",
        FIXTURE_CHECKS_JSON,
    );
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "generated_output_unverified",
        "{}",
        out.stdout
    );
    assert!(!stub.tempdir.path().join("receipt").exists());
}
