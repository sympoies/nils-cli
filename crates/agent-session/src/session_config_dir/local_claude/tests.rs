use super::*;
use nils_test_support::git::{InitRepoOptions, init_repo_at_with, worktree_add_branch};
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use std::os::unix::fs::symlink;

fn with_trusted_repo(check: impl FnOnce(&Path, &Path)) {
    let lock = GlobalStateLock::new();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let _home = EnvGuard::set(&lock, "HOME", home.to_str().unwrap());
    let repo = home.join("main");
    fs::create_dir(&repo).unwrap();
    init_repo_at_with(&repo, InitRepoOptions::new().with_initial_commit());
    let source = json!({"projects":{
        (repo.to_str().unwrap()):{"hasTrustDialogAccepted":true,"token":"synthetic-secret"},
        (home.to_str().unwrap()):{"hasTrustDialogAccepted":true}
    }});
    fs::write(home.join(".claude.json"), source.to_string()).unwrap();
    check(&home, &repo);
}

fn assert_trusted(cwd: &Path) {
    let folder = cwd.to_str().unwrap();
    assert_eq!(
        initial_state(folder),
        json!({
            "hasCompletedOnboarding":true,
            "hasSeenAutoDefaultNotice":true,
            "projects":{(folder):{"hasTrustDialogAccepted":true}}
        })
    );
}

#[test]
fn repository_trust_carries_to_a_subfolder() {
    with_trusted_repo(|_, repo| {
        let sub = repo.join("src");
        fs::create_dir(&sub).unwrap();
        assert_trusted(&sub);
    });
}

#[test]
fn repository_trust_carries_to_a_registered_worktree() {
    with_trusted_repo(|home, repo| {
        let linked = home.join("linked");
        worktree_add_branch(repo, &linked, "linked");
        assert_trusted(&linked);
    });
}

#[test]
fn repository_trust_stops_at_an_untrusted_nested_repository() {
    with_trusted_repo(|_, repo| {
        let nested = repo.join("nested");
        fs::create_dir(&nested).unwrap();
        init_repo_at_with(&nested, InitRepoOptions::new());
        assert_eq!(trusted_folder(nested.to_str().unwrap()), None);
    });
}

#[test]
fn repository_trust_rejects_copied_or_linked_git_markers() {
    with_trusted_repo(|home, repo| {
        let linked = home.join("linked");
        worktree_add_branch(repo, &linked, "linked");
        for name in ["direct", "copied", "symlink"] {
            let other = home.join(name);
            fs::create_dir(&other).unwrap();
            let marker = other.join(".git");
            match name {
                "direct" => {
                    fs::write(marker, format!("gitdir: {}/.git\n", repo.display())).unwrap()
                }
                "copied" => {
                    fs::copy(linked.join(".git"), marker).unwrap();
                }
                _ => symlink(repo.join(".git"), marker).unwrap(),
            }
            assert_eq!(trusted_folder(other.to_str().unwrap()), None, "{name}");
        }
    });
}
