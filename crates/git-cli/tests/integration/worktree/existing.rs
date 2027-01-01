use super::{RemovalFixture, git, git_config_optional, parse_json, run_with_agent_home};
use nils_test_support::git::commit_file;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::Value;
use std::fs;
use std::path::Path;

#[test]
fn opens_free_branch_at_expected_commit_and_removes_only_the_worktree() {
    let fixture = RemovalFixture::new();
    let repo = fixture.repo.path();
    let head = git(repo, &["rev-parse", "HEAD"]).trim().to_owned();
    git(repo, &["branch", "fix/topic"]);
    let add = run_with_agent_home(
        &fixture.harness,
        repo,
        fixture.home.path(),
        &[
            "worktree",
            "add",
            "topic",
            "--kind",
            "bug",
            "--existing",
            &head,
            "--format",
            "json",
        ],
    );
    assert_eq!(add.code, 0, "{}", add.stdout_text());
    let json = parse_json(&add);
    assert_eq!(json["schema_version"], "cli.git-cli.worktree.add.v1");
    let data = &json["data"];
    assert_eq!(data["branch"], "fix/topic");
    assert_eq!(data["kind"], "bug");
    assert_eq!(data["slug"], "topic");
    assert_eq!(data["base_ref"], head);
    let path = Path::new(data["path"].as_str().unwrap());
    assert_eq!(path, Path::new(&fixture.target).with_file_name("topic"));
    assert_eq!(
        git(path, &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/fix/topic"
    );
    assert_eq!(git(path, &["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(git_config_optional(repo, "branch.fix/topic.merge"), None);
    let go = run_with_agent_home(
        &fixture.harness,
        repo,
        fixture.home.path(),
        &["worktree", "go", "topic", "--format", "json"],
    );
    assert_eq!(go.code, 0, "{}", go.stdout_text());
    let resolved = parse_json(&go);
    for key in ["path", "build_dir", "build_env"] {
        assert!(data[key].is_string());
        assert_eq!(data[key], resolved["data"][key]);
    }
    let remove = fixture.remove("topic");
    assert_eq!(remove.code, 0, "{}", remove.stdout_text());
    assert!(!path.exists());
    assert_eq!(
        git(repo, &["rev-parse", "refs/heads/fix/topic"]).trim(),
        head
    );
}

#[test]
fn matches_remote_tracking_branch_and_pushes_to_own_name() {
    let fixture = RemovalFixture::new();
    let repo = fixture.repo.path();
    git(repo, &["branch", "--track", "feat/topic", "origin/main"]);
    git(repo, &["push", "origin", "feat/topic"]);
    let add = run_with_agent_home(
        &fixture.harness,
        repo,
        fixture.home.path(),
        &[
            "worktree",
            "add",
            "topic",
            "--existing=origin/feat/topic",
            "--format",
            "json",
        ],
    );
    assert_eq!(add.code, 0, "{}", add.stdout_text());
    let json = parse_json(&add);
    assert_eq!(json["data"]["base_ref"], "origin/feat/topic");
    let path = Path::new(json["data"]["path"].as_str().unwrap());
    assert_eq!(
        git(path, &["rev-parse", "--symbolic-full-name", "@{upstream}"]).trim(),
        "refs/remotes/origin/main"
    );
    let head = commit_file(path, "topic", "change", "update topic");
    let push = run_with_agent_home(
        &fixture.harness,
        path,
        fixture.home.path(),
        &["push", "--format", "json"],
    );
    assert_eq!(push.code, 0, "{}", push.stdout_text());
    assert_eq!(
        git(
            fixture._remote.path(),
            &["rev-parse", "refs/heads/feat/topic"]
        )
        .trim(),
        head
    );
    assert_eq!(
        git(fixture._remote.path(), &["rev-parse", "main"]),
        git(repo, &["rev-parse", "main"])
    );
}

pub(super) fn snapshot(repo: &Path) -> (String, String) {
    (
        git(repo, &["show-ref"]),
        git(repo, &["worktree", "list", "--porcelain"]),
    )
}

fn refused(fixture: &RemovalFixture, args: &[&str], code: &str) -> Value {
    let repo = fixture.repo.path();
    let before = snapshot(repo);
    let mut command = vec!["worktree", "add", "--format", "json"];
    command.extend_from_slice(args);
    let output = run_with_agent_home(&fixture.harness, repo, fixture.home.path(), &command);
    assert_eq!(snapshot(repo), before, "{args:?}");
    let json = parse_json(&output);
    assert_ne!(output.code, 0, "{json}");
    assert_eq!(json["error"]["code"], code, "{json}");
    json["error"].clone()
}

#[test]
fn refuses_ahead_behind_and_diverged_branches_with_both_commits() {
    let fixture = RemovalFixture::new();
    let repo = fixture.repo.path();
    let base = git(repo, &["rev-parse", "main"]).trim().to_owned();
    git(repo, &["branch", "feat/behind"]);
    let next = commit_file(repo, "next", "next", "advance main");
    git(repo, &["branch", "feat/ahead"]);
    git(repo, &["push", "origin", "main:other"]);
    let divergent = commit_file(Path::new(&fixture.target), "side", "side", "side change");
    git(repo, &["branch", "feat/diverged", &divergent]);
    for (slug, remote, expected, actual) in [
        ("ahead", "origin/main", &base, &next),
        ("behind", "origin/other", &next, &base),
        ("diverged", "origin/other", &next, &divergent),
    ] {
        let error = refused(
            &fixture,
            &[slug, "--existing", remote],
            "branch-head-mismatch",
        );
        assert_eq!(error["details"]["expected"], *expected);
        assert_eq!(error["details"]["actual"], *actual);
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(expected) && message.contains(actual));
    }
}

#[test]
fn refuses_missing_refs_invalid_expectations_and_conflicting_options() {
    let fixture = RemovalFixture::new();
    let repo = fixture.repo.path();
    git(repo, &["push", "origin", "main:feat/topic"]);
    refused(
        &fixture,
        &["topic", "--existing", "origin/feat/topic"],
        "branch-not-found",
    );
    git(repo, &["branch", "feat/topic"]);
    refused(
        &fixture,
        &["topic", "--existing", "origin/missing"],
        "remote-branch-not-found",
    );
    for input in ["main", "HEAD", "abc1234", ""] {
        refused(
            &fixture,
            &["topic", "--existing", input],
            "invalid-existing",
        );
    }
    refused(&fixture, &["topic", "--existing"], "missing-existing");
    refused(
        &fixture,
        &[
            "topic",
            "--existing",
            "origin/main",
            "--existing=origin/main",
        ],
        "duplicate-argument",
    );
    refused(
        &fixture,
        &["topic", "--existing", "origin/main", "--from", "main"],
        "conflicting-arguments",
    );
    refused(
        &fixture,
        &["other/topic", "--existing", "origin/main"],
        "invalid-slug",
    );
    refused(
        &fixture,
        &["topic", "--kind", "other", "--existing", "origin/main"],
        "invalid-kind",
    );
}

#[test]
fn names_holder_and_preserves_occupied_path() {
    let fixture = RemovalFixture::new();
    let error = refused(
        &fixture,
        &["safe", "--existing", "origin/main"],
        "branch-in-use",
    );
    assert!(error["message"].as_str().unwrap().contains(&fixture.target));
    git(fixture.repo.path(), &["branch", "feat/topic"]);
    let path = Path::new(&fixture.target).with_file_name("topic");
    fs::create_dir(&path).unwrap();
    let marker = path.join("keep");
    fs::write(&marker, "preserve").unwrap();
    refused(
        &fixture,
        &["topic", "--existing", "origin/main"],
        "worktree-path-exists",
    );
    assert_eq!(fs::read_to_string(marker).unwrap(), "preserve");
}

#[test]
fn reports_checkout_drift_and_leaves_worktree_for_inspection() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = RemovalFixture::new();
    let repo = fixture.repo.path();
    let expected = git(repo, &["rev-parse", "main"]).trim().to_owned();
    git(repo, &["branch", "feat/topic"]);
    let actual = commit_file(repo, "next", "next", "advance main");
    let hook = repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\ngit update-ref refs/heads/feat/topic refs/heads/main\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let add = run_with_agent_home(
        &fixture.harness,
        repo,
        fixture.home.path(),
        &[
            "worktree",
            "add",
            "topic",
            "--existing",
            &expected,
            "--format",
            "json",
        ],
    );
    assert_eq!(add.code, 65, "{}", add.stdout_text());
    let json = parse_json(&add);
    let error = &json["error"];
    assert_eq!(error["code"], "worktree-head-mismatch");
    let path = Path::new(&fixture.target).with_file_name("topic");
    let message = error["message"].as_str().unwrap();
    for value in [path.to_str().unwrap(), &expected, &actual] {
        assert!(message.contains(value), "{message}");
    }
    assert_eq!(git(&path, &["rev-parse", "HEAD"]).trim(), actual);
    assert!(git(repo, &["worktree", "list", "--porcelain"]).contains(path.to_str().unwrap()));
}

#[test]
fn does_not_recreate_a_branch_that_disappears_before_checkout() {
    use nils_test_support::cmd::run_with;
    let fixture = RemovalFixture::new();
    let repo = fixture.repo.path();
    git(repo, &["push", "origin", "main:feat/topic"]);
    let before = snapshot(repo);
    git(repo, &["branch", "feat/topic"]);
    fixture.probes.write_exe(
        "git",
        r#"#!/bin/sh
PATH=${PATH#*:}
case "$*" in
    *"worktree add "*) git update-ref -d refs/heads/feat/topic || exit 1 ;;
esac
exec git "$@"
"#,
    );
    let add = run_with(
        &fixture.harness.git_cli_bin(),
        &[
            "worktree",
            "add",
            "topic",
            "--existing",
            "origin/feat/topic",
            "--format",
            "json",
        ],
        &fixture.options(repo),
    );
    assert_ne!(add.code, 0, "{}", add.stdout_text());
    assert_eq!(snapshot(repo), before);
}
