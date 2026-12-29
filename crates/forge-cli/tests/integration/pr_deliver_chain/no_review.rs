//! Exercise explicit no-review through the delivery chain. Record the exact
//! posted provider body so the ordinary trusted-ledger reader must admit it.
use super::{
    CmdOutput, FIXTURE_CHECKS_JSON, FIXTURE_EMPTY_CHECKS_JSON, FIXTURE_FAILED_CHECKS_JSON,
    FIXTURE_PENDING_CHECKS_JSON, FULL_PR_VIEW_JSON, MERGED_PR_VIEW_JSON, StubEnv, fs,
    make_git_repo, parse_envelope, run_in_repo, write_chain_stub_with_checks,
    write_zero_required_checks_stub,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::json;
use sha1::{Digest, Sha1};

enum Scenario {
    Generated,
    MissingFlag,
    Outside,
    DeletedOutside,
    RenameIn,
    RenameOut,
    ModeChange,
    MovedHead,
}

fn run_case(policy: &str, viewer: &str, checks: &str) -> (StubEnv, CmdOutput) {
    run_scenario(policy, viewer, checks, Scenario::Generated)
}

fn run_scenario(
    policy: &str,
    viewer: &str,
    checks: &str,
    scenario: Scenario,
) -> (StubEnv, CmdOutput) {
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
    let generated = "dist/index.json";
    let outside = "src/index.json";
    let (old, new, mode, status) = match scenario {
        Scenario::Outside => (None, outside, "100644", "added"),
        Scenario::DeletedOutside => (Some(outside), outside, "100644", "removed"),
        Scenario::RenameIn => (Some(outside), generated, "100644", "renamed"),
        Scenario::RenameOut => (Some(generated), outside, "100644", "renamed"),
        Scenario::ModeChange => (Some(generated), generated, "100755", "modified"),
        _ => (None, generated, "100644", "added"),
    };
    let policy_blob =
        json!({"path":".forge-review-risk.toml","mode":"100644","type":"blob","sha":hash});
    let mut base_tree = vec![policy_blob.clone()];
    let mut file = json!({"filename":new,"status":status,"sha":blob,"additions":u8::from(old.is_none()),"deletions":0});
    if let Some(previous) = old {
        base_tree.push(json!({"path":previous,"mode":"100644","type":"blob","sha":blob}));
        if previous != new {
            file["previous_filename"] = previous.into();
        }
    }
    let base_tree = json!(base_tree);
    let head_tree = if matches!(scenario, Scenario::DeletedOutside) {
        file["deletions"] = 1.into();
        json!([policy_blob])
    } else {
        json!([policy_blob, {"path":new,"mode":mode,"type":"blob","sha":blob}])
    };
    let append_head = if matches!(scenario, Scenario::MovedHead) {
        "3".repeat(40)
    } else {
        head.clone()
    };
    let before = format!(
        r#"
case "$1 $2" in
  "api repos/{slug}") echo '{{"full_name":"{slug}","default_branch":"main"}}'; exit 0 ;;
  "api repos/{slug}/git/ref/heads/main") echo '{{"ref":"refs/heads/main","object":{{"sha":"{tip}"}}}}'; exit 0 ;;
  "api repos/{slug}/git/commits/"*) id="$(basename "$2")"; echo '{{"sha":"'"$id"'","tree":{{"sha":"'"$id"'"}}}}'; exit 0 ;;
  "api repos/{slug}/git/trees/{tip}?recursive=1") echo '{{"sha":"{tip}","truncated":false,"tree":{base_tree}}}';exit 0 ;;
  "api repos/{slug}/contents/.forge-review-risk.toml?ref={tip}") echo '{{"type":"file","size":{size},"sha":"{hash}"}}';exit 0 ;;
  "api repos/{slug}/git/blobs/{hash}") echo '{{"sha":"{hash}","size":{size},"content":"{content}","encoding":"base64"}}';exit 0 ;;
  "api repos/{slug}/pulls/123") case "$*" in
    *"changed_files"*) echo '{{"head":"{head}","base":"{base}","author":"publisher","body":"","changed_files":1}}' ;;
    *".user.login"*) echo 'publisher' ;;
    *".base.sha"*) echo '{base}' ;;
    *".head.sha"*) echo '{append_head}' ;;
    *) exit 99 ;;
    esac; exit 0 ;;
  "api repos/{slug}/collaborators/publisher/permission") echo '{{"user":{{"login":"publisher"}},"permission":"write"}}'; exit 0 ;;
  "api repos/{slug}/pulls/123/files?per_page=100&page=1") echo '[{file}]';exit 0 ;;
  "api repos/{slug}/compare/{base}...{head}") echo '{{"sha":"{base}"}}';exit 0 ;;
  "api repos/{slug}/git/trees/{head}?recursive=1") echo '{{"sha":"{head}","truncated":false,"tree":{head_tree}}}';exit 0 ;;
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
    let mut args = vec![
        "--provider",
        "github",
        "--format",
        "json",
        "pr",
        "deliver",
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
    if !matches!(scenario, Scenario::MissingFlag) {
        args.push("--no-review");
    }
    if matches!(scenario, Scenario::Generated) {
        args.push("--no-merge");
    }
    let args = args.as_slice();
    let root = repo.path().join("repo");
    let out = run_in_repo(&stub, &root, args);
    if out.code == 0 && matches!(scenario, Scenario::Generated) {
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

fn assert_refused(scenario: Scenario, code: &str) {
    let (stub, out) = run_scenario(GENERATED, "publisher", FIXTURE_CHECKS_JSON, scenario);
    assert_eq!(out.code, 65, "{} {}", out.stdout, out.stderr);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        code,
        "{}",
        out.stdout
    );
    for name in ["receipt", "ready-called", "merge-called"] {
        assert!(
            !stub.tempdir.path().join(name).exists(),
            "unexpected {name}"
        );
    }
}

#[test]
fn generated_output_without_the_flag_requires_review_evidence() {
    assert_refused(Scenario::MissingFlag, "review_tier_missing");
}

#[test]
fn a_green_reproducer_cannot_admit_an_unlisted_path() {
    assert_refused(Scenario::Outside, "review_exception_ineligible");
}

#[test]
fn renaming_into_the_allowlist_cannot_publish_an_exemption() {
    assert_refused(Scenario::RenameIn, "review_exception_ineligible");
}

#[test]
fn renaming_out_of_the_allowlist_cannot_publish_an_exemption() {
    assert_refused(Scenario::RenameOut, "review_exception_ineligible");
}

#[test]
fn a_mode_only_change_cannot_publish_an_exemption() {
    assert_refused(Scenario::ModeChange, "review_exception_ineligible");
}

#[test]
fn a_head_change_after_green_checks_prevents_publication() {
    assert_refused(Scenario::MovedHead, "review_risk_incomplete");
}

#[test]
fn deleting_an_unlisted_file_cannot_publish_an_exemption() {
    assert_refused(Scenario::DeletedOutside, "review_exception_ineligible");
}

#[test]
fn skipped_or_neutral_reproduction_is_not_a_successful_comparison() {
    for conclusion in ["skipped", "neutral"] {
        let mut checks: serde_json::Value = serde_json::from_str(FIXTURE_CHECKS_JSON).unwrap();
        let test = checks
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["name"] == "test")
            .unwrap();
        test["bucket"] = conclusion.into();
        test["conclusion"] = conclusion.into();
        let (stub, out) = run_case(GENERATED, "publisher", &checks.to_string());
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_exception_checks_required",
            "{}",
            out.stdout
        );
        assert!(!stub.tempdir.path().join("receipt").exists());
    }
}

fn configured_command(stub: &StubEnv, extra: &[&str]) -> CmdOutput {
    let repo = make_git_repo();
    let mut args = vec!["--provider", "github", "--format", "json"];
    args.extend_from_slice(extra);
    run_in_repo(stub, &repo.path().join("repo"), &args)
}

const DELIVER: &[&str] = &[
    "pr",
    "deliver",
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

fn record_ordinary_observation(stub: &StubEnv) -> CmdOutput {
    let f = stub.tempdir.path().join("clean.json");
    fs::write(&f, "[]").unwrap();
    let head = "1".repeat(40);
    configured_command(
        stub,
        &[
            "pr",
            "review-loop",
            "observe",
            "123",
            "--expected-head",
            &head,
            "--auto-state",
            "--findings-file",
            &f.to_string_lossy(),
        ],
    )
}

#[test]
fn ordinary_configured_no_merge_returns_before_review_admission() {
    let mut args = DELIVER.to_vec();
    args.push("--no-merge");
    for policy in ["docs = ['dist/**']", "medium = ['dist/**']"] {
        let (stub, _) = run_scenario(
            policy,
            "publisher",
            FIXTURE_CHECKS_JSON,
            Scenario::MissingFlag,
        );
        let out = configured_command(&stub, &args);
        assert_eq!(out.code, 0, "{}", out.stdout);
        for name in ["receipt", "ready-called", "merge-called"] {
            assert!(!stub.tempdir.path().join(name).exists());
        }
    }
}

#[test]
fn generated_change_with_ordinary_review_can_merge() {
    let (stub, _) = run_scenario(
        GENERATED,
        "publisher",
        FIXTURE_CHECKS_JSON,
        Scenario::MissingFlag,
    );
    let seen = record_ordinary_observation(&stub);
    assert_eq!(seen.code, 0, "{}", seen.stdout);
    let observation = parse_envelope(&seen.stdout);
    assert_eq!(observation["data"]["tier"]["effective"], "none");
    assert!(observation["data"]["tier"].get("exemption").is_none());
    let out = configured_command(&stub, DELIVER);
    assert_eq!(out.code, 0, "{}", out.stdout);
    assert_eq!(parse_envelope(&out.stdout)["data"]["pr"]["merged"], true);
}

#[test]
fn ordinary_review_survives_an_unrelated_default_branch_advance() {
    for changed_comparison in [false, true] {
        let (stub, _) = run_scenario(
            "docs = ['dist/**']",
            "publisher",
            FIXTURE_CHECKS_JSON,
            Scenario::MissingFlag,
        );
        let seen = record_ordinary_observation(&stub);
        assert_eq!(seen.code, 0, "{}", seen.stdout);
        let gh = fs::read_dir(stub.tempdir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                fs::read_to_string(path).is_ok_and(|script| {
                    script.starts_with("#!") && script.contains("git/ref/heads/main")
                })
            })
            .unwrap();
        let body = fs::read_to_string(&gh).unwrap();
        let (old, new) = ("2".repeat(40), "5".repeat(40));
        // Move the default tip and PR base without changing the policy bytes.
        let moved: String = body
            .lines()
            .flat_map(|line| {
                if line.contains("git/ref/heads/main\")")
                    || line.contains(".base.sha")
                    || line.contains("changed_files")
                {
                    vec![line.replace(&old, &new)]
                } else if line.contains(&format!("git/trees/{old}?"))
                    || line.contains(&format!("?ref={old}"))
                {
                    vec![line.replace(&old, &new), line.to_string()]
                } else if line.contains(&format!("compare/{old}...")) {
                    vec![if changed_comparison {
                        line.replace(&old, &new)
                    } else {
                        line.replacen(&old, &new, 1)
                    }]
                } else {
                    vec![line.to_string()]
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(&gh, moved).unwrap();
        let out = configured_command(&stub, DELIVER);
        let response = parse_envelope(&out.stdout);
        if changed_comparison {
            assert_eq!(
                response["error"]["code"], "review_tier_stale",
                "{}",
                out.stdout
            );
            assert!(!stub.tempdir.path().join("merge-called").exists());
        } else {
            assert_eq!(out.code, 0, "{}", out.stdout);
            assert_eq!(response["data"]["pr"]["merged"], true);
        }
    }
}
