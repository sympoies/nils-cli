use super::*;
use pretty_assertions::assert_eq;

fn policy() -> TierPolicy {
    TierPolicy::parse(
        r#"
        docs = ["docs/**", "*.md"]
        tests = ["**/tests/**"]
        generated = ["dist/**"]
        high = ["docs/gate.md"]
        devlog_fold = ["docs/devlog/**"]
        release_bump = ["Cargo.toml", "crates/*/Cargo.toml"]
    "#,
    )
    .unwrap()
}

fn change(path: &str) -> ChangedPath {
    ChangedPath {
        path: path.into(),
        previous_path: None,
        additions: 30,
        deletions: 0,
        old_mode: None,
        new_mode: Some("100644".into()),
    }
}

#[test]
fn highest_endpoint_wins_and_production_counts_each_change_once() {
    let policy = policy();
    let mut rename = change("docs/guide.md");
    rename.previous_path = Some("crates/forge-cli/src/ops/pr_merge.rs".into());
    rename.old_mode = Some("100644".into());
    rename.deletions = 2;
    let mut changes = [change("docs/specs/api.md"), change("src/new"), rename];
    let result = policy.classify(&changes, None).unwrap();
    assert_eq!(result.tier, RiskTier::High);
    assert_eq!(result.production_lines, 62);
    changes.reverse();
    assert_eq!(policy.classify(&changes, None).unwrap(), result);
}

#[test]
fn release_packaging_scripts_override_generated_globs() {
    let policy = TierPolicy::parse("generated = ['scripts/**']").unwrap();
    for path in [
        "scripts/workspace-bins.sh",
        "scripts/generate-third-party-artifacts.sh",
    ] {
        let mut file = change(path);
        file.old_mode = Some("100755".into());
        file.new_mode = file.old_mode.clone();
        assert_eq!(
            policy.classify(&[file], None).unwrap().tier,
            RiskTier::High,
            "release packaging stays high for {path}"
        );
    }
}

#[test]
fn high_floors_win_over_repository_exclusions() {
    for path in [
        POLICY_PATH,
        ".forge-cli.toml",
        ".github/workflows/test.yml",
        "release/plan.json",
        "scripts/release-crates-publish.py",
        "scripts/publish-crates.sh",
        "scripts/install-local-release-binaries.sh",
        "scripts/ci/check.sh",
        "docs/gate.md",
        "crates/forge-cli/src/ops/pr_review_loop.rs",
        "crates/forge-cli/src/ops/pr_hold.rs",
        "crates/forge-cli/src/ops/repo_freeze.rs",
        "crates/forge-cli/src/identity.rs",
        "crates/forge-cli/src/ops/repo_settings/access.rs",
        "crates/foo/src/credentials.rs",
        "crates/bar/src/account/token.rs",
        "crates/agent-session/src/session_record.rs",
        "crates/agent-session/src/coordination/inbox.rs",
        "crates/agent-session/src/send_guard.rs",
        "crates/agent-session/src/runtime_teardown.rs",
        "crates/agent-session/src/delete_recovery.rs",
        "crates/agent-session/src/admission.rs",
    ] {
        assert_eq!(
            policy().classify(&[change(path)], None).unwrap().tier,
            RiskTier::High,
            "{path}"
        );
    }
}

#[test]
fn additive_tests_and_docs_are_low_but_deleted_tests_and_unmatched_paths_are_medium() {
    let policy = policy();
    for (path, deletions, tier, production) in [
        ("docs/specs/contract.md", 7, RiskTier::Low, 0),
        ("tests/a.rs", 0, RiskTier::Low, 0),
        ("tests/a.rs", 1, RiskTier::Medium, 0),
        ("lib.rs", 8, RiskTier::Medium, 38),
        ("dist/example", 0, RiskTier::None, 0),
    ] {
        let mut file = change(path);
        file.old_mode = Some("100644".into());
        file.deletions = deletions;
        let result = policy.classify(&[file], None).unwrap();
        assert_eq!(result.tier, tier);
        assert_eq!(result.production_lines, production);
    }
}

#[test]
fn only_whole_verified_allowlisted_changes_qualify_for_canonical_exceptions() {
    let policy = policy();
    for (path, proof, ordinary) in [
        (
            "docs/devlog/fragment.md",
            CanonicalChange::DevlogFold,
            RiskTier::Low,
        ),
        ("Cargo.toml", CanonicalChange::ReleaseBump, RiskTier::High),
    ] {
        let mut file = change(path);
        assert_eq!(
            policy.classify(&[file.clone()], None).unwrap().tier,
            ordinary
        );
        assert_eq!(
            policy.classify(&[file.clone()], Some(proof)).unwrap().tier,
            RiskTier::None
        );
        assert_ne!(
            policy
                .classify(&[file.clone(), change("src/code")], Some(proof))
                .unwrap()
                .tier,
            RiskTier::None
        );
        file.old_mode = Some("100755".into());
        assert_ne!(
            policy.classify(&[file], Some(proof)).unwrap().tier,
            RiskTier::None
        );
    }
}

#[test]
fn renames_and_mode_changes_cannot_gain_an_exemption() {
    let mut file = change("dist/b");
    file.old_mode = Some("100644".into());
    file.previous_path = Some("dist/a".into());
    assert_eq!(
        policy().classify(&[file.clone()], None).unwrap().tier,
        RiskTier::Medium
    );
    file.previous_path = None;
    file.new_mode = Some("100755".into());
    assert_eq!(
        policy().classify(&[file.clone()], None).unwrap().tier,
        RiskTier::Medium
    );
    file.new_mode = Some("777777".into());
    assert!(policy().classify(&[file], None).is_err());
}

#[test]
fn malformed_policy_is_never_absence() {
    for text in [
        "",
        "docs = ",
        "test = []",
        "docs = ['../docs']",
        "generated = ['']",
        "high = ['/abs']",
    ] {
        assert!(TierPolicy::parse(text).is_err(), "{text}");
    }
}

#[test]
fn line_threshold_inputs_exclude_docs_tests_and_generated_output() {
    let mut code = change("src/main.rs");
    code.old_mode = Some("100644".into());
    code.additions = 150;
    code.deletions = 50;
    let mut files = [
        code,
        change("tests/a.rs"),
        change("dist/b"),
        change("docs/guide.md"),
    ];
    assert_eq!(
        policy().classify(&files, None).unwrap().production_lines,
        200
    );
    files[0].deletions += 1;
    assert_eq!(
        policy().classify(&files, None).unwrap().production_lines,
        201
    );
}
