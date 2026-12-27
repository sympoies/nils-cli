use crate::identity_fixture::Fixture;
use nils_test_support::cmd::{CmdOutput, run_with};
use pretty_assertions::{assert_eq, assert_ne};
use std::{fs, path::Path};

const WARNING: &str = "warning: forge identity: no principal asserted";
const CLI: &str = env!("CARGO_BIN_EXE_semantic-commit");
const POLICY: &str = "config/forge-cli/identity.toml";

fn configure(f: &Fixture, mode: Option<&str>) {
    let path = f.root.path().join(POLICY);
    if let Some(mode) = mode {
        let policy = fs::read_to_string(&path).unwrap().replace(
            "require_session_binding=true",
            &format!("activation='asserted-only'\nunasserted_noninteractive='{mode}'"),
        );
        fs::write(path, policy).unwrap();
    } else {
        fs::remove_file(path).unwrap();
    }
    f.git(&["config", "user.signingkey", &f.fingerprint]);
    f.git(&["config", "user.name", "Git Committer"]);
    f.git(&["config", "user.email", "git@example.invalid"]);
}

fn replay_with_git_identity(mode: Option<&str>, conflict: bool) {
    let Some(f) = Fixture::new(conflict) else {
        return;
    };
    configure(&f, mode);
    let author = || f.git(&["show", "-s", "--format=%an|%ae|%aI"]);
    let original = author();
    let mut replay = f.replay(&["main"]);
    if conflict {
        assert_ne!(replay.code, 0);
        assert_eq!(replay.stderr_text().contains(WARNING), mode == Some("warn"));
        assert!(!f.git(&["ls-files", "--unmerged"]).is_empty());
        fs::write(f.worktree.join("base"), "resolved\n").unwrap();
        f.git(&["add", "base"]);
        replay = f.replay(&["--continue"]);
    }
    assert_eq!(replay.code, 0, "{}", replay.stderr_text());
    assert_eq!(replay.stderr_text().contains(WARNING), mode == Some("warn"));
    assert_eq!(replay.stdout_text().trim(), "Replay completed");
    assert_eq!(f.git(&["rev-parse", "HEAD^"]), f.upstream);
    assert_eq!(author(), original);
    f.git(&["verify-commit", "HEAD"]);
    let signer = || f.git(&["show", "-s", "--format=%cn|%ce|%GF"]);
    let replay_signer = signer();
    let commit = run_with(
        Path::new(CLI),
        &[
            "commit",
            "--allow-empty",
            "-m",
            "test: compare signing",
            "--json",
        ],
        &f.options(&f.worktree),
    );
    assert_eq!(commit.code, 0, "{}", commit.stderr_text());
    assert_eq!(
        commit
            .stderr_text()
            .lines()
            .find(|s| s.starts_with(WARNING)),
        replay
            .stderr_text()
            .lines()
            .find(|s| s.starts_with(WARNING))
    );
    assert_eq!(signer(), replay_signer);
    assert_eq!(
        replay_signer,
        format!("Git Committer|git@example.invalid|{}", f.fingerprint)
    );
}

#[test]
fn replay_without_policy() {
    replay_with_git_identity(None, false);
    replay_with_git_identity(None, true);
}

#[test]
fn replay_without_principal_warns() {
    replay_with_git_identity(Some("warn"), false);
    replay_with_git_identity(Some("warn"), true);
}

#[test]
fn replay_without_principal_allows_silently() {
    replay_with_git_identity(Some("allow"), false);
    replay_with_git_identity(Some("allow"), true);
}

fn assert_refused(f: &Fixture, head: &str, output: CmdOutput, code: &str) {
    assert_ne!(output.code, 0);
    assert!(
        output.stderr_text().contains(code),
        "{}",
        output.stderr_text()
    );
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(f.git(&["branch", "--show-current"]), "fix/replay-fixture");
    assert!(
        !Path::new(&f.git(&["rev-parse", "--absolute-git-dir"]))
            .join("rebase-merge")
            .exists()
    );
}

#[test]
fn policy_errors_refuse_before_replay() {
    let Some(f) = Fixture::new(false) else { return };
    let head = f.git(&["rev-parse", "HEAD"]);
    configure(&f, Some("deny"));
    assert_refused(
        &f,
        &head,
        f.replay(&["main"]),
        "identity_unasserted_noninteractive",
    );
    let path = f.root.path().join(POLICY);
    let policy = fs::read_to_string(&path).unwrap();
    let asserted = |principal| {
        run_with(
            Path::new(CLI),
            &["rebase", "main"],
            &f.options(&f.worktree)
                .with_env("FORGE_IDENTITY_PRINCIPAL", principal),
        )
    };
    assert_refused(&f, &head, asserted("unknown"), "identity_principal_unknown");
    fs::write(&path, policy.replace("[\"commit\"]", "[\"git_read\"]")).unwrap();
    assert_refused(&f, &head, asserted("agent"), "identity_operation_denied");
    fs::write(&path, "activation='asserted-only'\n[").unwrap();
    assert_refused(&f, &head, f.replay(&["main"]), "identity_policy_invalid");
    fs::remove_file(&path).unwrap();
    fs::create_dir(path).unwrap();
    assert_refused(&f, &head, f.replay(&["main"]), "identity_policy_unreadable");
}

#[test]
fn replay_guards_apply_without_policy() {
    let Some(f) = Fixture::new(false) else { return };
    configure(&f, None);
    let head = f.git(&["rev-parse", "HEAD"]);
    let check = |output, code| assert_refused(&f, &head, output, code);
    check(f.replay(&["--continue"]), "rebase_merge_state_required");
    check(
        run_with(Path::new(CLI), &["rebase", "main"], &f.options(&f.repo)),
        "rebase_managed_worktree_required",
    );
    check(
        run_with(
            Path::new(CLI),
            &["rebase", "main"],
            &f.options(&f.worktree).with_env("GIT_CONFIG_COUNT", "0"),
        ),
        "identity_git_override",
    );
    fs::write(f.worktree.join("topic"), "pending\n").unwrap();
    check(f.replay(&["main"]), "rebase_clean_worktree_required");
    fs::write(f.worktree.join("topic"), "topic\n").unwrap();
    f.git(&[
        "update-ref",
        "refs/remotes/origin/fix/replay-fixture",
        "HEAD",
    ]);
    f.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/fix/replay-fixture",
    ]);
    check(
        f.replay(&["main"]),
        "identity_replay_default_branch_forbidden",
    );
}

#[test]
fn replay_without_policy_retains_state_on_signing_failure() {
    let Some(f) = Fixture::new(false) else { return };
    fs::remove_file(f.root.path().join(POLICY)).unwrap();
    // The fixture's default signing key is unavailable.
    let original = f.git(&["rev-parse", "HEAD"]);
    let failed = f.replay(&["main"]);
    assert_ne!(failed.code, 0);
    assert!(
        failed
            .stderr_text()
            .contains("rebase_stopped_state_retained")
    );
    assert_eq!(f.git(&["rev-parse", "HEAD"]), f.upstream);
    assert_eq!(f.git(&["rev-parse", "fix/replay-fixture"]), original);
    let admin = f.git(&["rev-parse", "--absolute-git-dir"]);
    assert!(Path::new(&admin).join("rebase-merge").is_dir());
}
