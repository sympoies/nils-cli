use super::*;
use pretty_assertions::assert_eq;

#[test]
fn reverse_roles_reserve_tool_inputs_without_folding_policy_globs() {
    use ReverseRole::{Document, Production, Test};
    let policy = TierPolicy::parse(
        "docs = ['docs/**']\ngenerated = ['generated/**']\ntests = ['**/tests/**']",
    )
    .unwrap();
    for (path, expected) in [
        ("docs/guide.md", Document),
        ("docs/read.rst", Document),
        ("generated/api.adoc", Document),
        ("Docs/guide.md", Production),
        ("generated/input.txt", Production),
        ("docs/deep/agents.override.md", Production),
        ("docs/CLAUDE.md", Production),
        ("docs/gEmInI.local.md", Production),
        ("generated/skill.md", Production),
        ("docs/Copilot-Instructions.md", Production),
        ("docs/.rules/sub/guide.md", Production),
        ("docs/sub/SCRIPTS/guide.md", Production),
        ("generated/Release/guide.md", Production),
        ("docs/scripts-guide.md", Document),
        ("docs/tests/example.txt", Test),
        ("tests/nested/.tools/example.md", Test),
        ("tests/scripts/run.sh", Test),
        ("tests/agents.MD", Production),
        ("tests/mAkEfIlE", Production),
        ("tests/BUILD.RS", Production),
        ("tests/settings.YmL", Production),
        (".GitHub/tests/run.sh", Production),
        ("Scripts/tests/run.sh", Production),
    ] {
        assert_eq!(policy.reverse_role(path), expected, "{path}");
    }
}

fn policy() -> TierPolicy {
    TierPolicy::parse(
        r#"
        docs = ["docs/**", "*.md"]
        medium = ["lib.rs", "src/**"]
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
fn tracked_ci_and_build_inputs_cannot_be_excluded() {
    let fixture = nils_test_support::fixture::Fixture::new();
    let listing = fixture
        .command("git")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "ls-files",
            "-z",
            "--full-name",
            "--",
            ":(top)scripts/",
            ":(top).config/",
            ":(top).github/",
            ":(top).cargo/",
            ":(top,glob)**/Cargo.toml",
            ":(top,glob)**/build.rs",
        ])
        .output()
        .expect("enumerate tracked CI and build inputs");
    assert!(listing.status.success());
    let listing = String::from_utf8(listing.stdout).unwrap();
    let paths = listing.split_terminator('\0').collect::<Vec<_>>();
    assert!(paths.contains(&".config/nextest.toml"));
    assert!(paths.contains(&"scripts/dev/workspace-test-stale-audit.sh"));
    assert!(paths.iter().filter(|p| p.ends_with("/build.rs")).count() >= 2);
    let exclusions =
        TierPolicy::parse("docs = ['**']\ntests = ['**']\ngenerated = ['**']\nmedium = ['**']")
            .unwrap();
    for path in paths
        .into_iter()
        .chain(["scripts/new/input", ".config/future", "build.rs"])
    {
        let mut file = change(path);
        file.old_mode = file.new_mode.clone();
        file.deletions = 1;
        for policy in [&policy(), &exclusions] {
            assert_eq!(
                policy
                    .classify(std::slice::from_ref(&file), None)
                    .unwrap()
                    .tier,
                RiskTier::High,
                "protected CI or build input: {path}"
            );
        }
    }
}

#[test]
fn unlisted_paths_default_high_and_medium_requires_an_explicit_rule() {
    let docs = TierPolicy::parse("docs = ['docs/**']").unwrap();
    for path in ["new-control", "crates/tool/untagged/input.bin"] {
        assert_eq!(
            docs.classify(&[change(path)], None).unwrap().tier,
            RiskTier::High,
            "unlisted paths must default to high"
        );
    }
    let explicit =
        TierPolicy::parse("medium = ['crates/*/src/**', 'wrappers/**', 'completions/**']").unwrap();
    for path in [
        "crates/tool/src/main.rs",
        "wrappers/test.sh",
        "completions/bash/cli",
    ] {
        assert_eq!(
            explicit.classify(&[change(path)], None).unwrap().tier,
            RiskTier::Medium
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
fn additive_tests_and_docs_are_low_but_deletions_and_listed_sources_are_medium() {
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

#[test]
fn overlapping_rules_keep_protected_paths_high_and_listed_sources_medium() {
    let policy = TierPolicy::parse("medium = ['crates/*/src/**']\ntests = ['**']").unwrap();
    let tiers = [
        "crates/forge-cli/src/config/test_first.rs",
        "crates/tool/src/tests.rs",
    ]
    .map(|path| policy.classify(&[change(path)], None).unwrap().tier);
    assert_eq!(tiers, [RiskTier::High, RiskTier::Medium]);
}
