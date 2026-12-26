//! Filesystem-only resolution of a checkout's root, git dir and common dir.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct GitLayout {
    pub(crate) root: PathBuf,
    pub(crate) git_dir: PathBuf,
    pub(crate) common_dir: PathBuf,
}

pub(crate) fn git_layout(start: &Path) -> Option<GitLayout> {
    let start = if start.is_file() {
        start.parent()?
    } else {
        start
    };
    let root = start.ancestors().find(|path| path.join(".git").exists())?;
    let root = fs::canonicalize(root).ok()?;
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        fs::canonicalize(dot_git).ok()?
    } else {
        let text = fs::read_to_string(dot_git).ok()?;
        let value = text.strip_prefix("gitdir:")?.trim();
        let path = PathBuf::from(value);
        fs::canonicalize(if path.is_absolute() {
            path
        } else {
            root.join(path)
        })
        .ok()?
    };
    let common_dir = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(value) => {
            let path = PathBuf::from(value.trim());
            fs::canonicalize(if path.is_absolute() {
                path
            } else {
                git_dir.join(path)
            })
            .ok()?
        }
        Err(_) => git_dir.clone(),
    };
    Some(GitLayout {
        root,
        git_dir,
        common_dir,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use pretty_assertions::assert_eq;
    use tempfile::TempDir;

    use super::{GitLayout, git_layout};

    fn canonical(path: &Path) -> PathBuf {
        fs::canonicalize(path).expect("canonical fixture path")
    }

    fn paths(layout: GitLayout) -> (PathBuf, PathBuf, PathBuf) {
        (layout.root, layout.git_dir, layout.common_dir)
    }

    /// A primary checkout with one linked worktree whose `.git` file holds `pointer`.
    fn linked_worktree(temp: &Path, pointer: impl Fn(&Path) -> String) -> (PathBuf, PathBuf) {
        let common = temp.join("primary/.git");
        let admin = common.join("worktrees/linked");
        let linked = temp.join("linked");
        fs::create_dir_all(&admin).expect("admin directory");
        fs::create_dir_all(&linked).expect("linked checkout");
        fs::write(admin.join("commondir"), "../..\n").expect("commondir");
        fs::write(linked.join(".git"), pointer(&admin)).expect("gitdir pointer");
        (linked, admin)
    }

    #[test]
    fn normal_checkout_resolves_from_the_root_a_subdirectory_and_a_file() {
        let temp = TempDir::new().expect("temporary directory");
        let root = temp.path().join("checkout");
        fs::create_dir_all(root.join(".git")).expect("git directory");
        fs::create_dir_all(root.join("nested/deeper")).expect("nested directory");
        fs::write(root.join("nested/file.txt"), "x\n").expect("nested file");
        let root = canonical(&root);
        let expected = (root.clone(), root.join(".git"), root.join(".git"));

        for start in ["", "nested/deeper", "nested/file.txt"] {
            let layout = git_layout(&root.join(start)).expect("layout");
            assert_eq!(paths(layout), expected, "start {start:?}");
        }
    }

    #[test]
    fn linked_worktree_resolves_an_absolute_gitdir_and_its_common_dir() {
        let temp = TempDir::new().expect("temporary directory");
        let (linked, admin) = linked_worktree(temp.path(), |admin| {
            format!("gitdir: {}\n", admin.display())
        });

        let layout = git_layout(&linked).expect("layout");

        assert_eq!(
            paths(layout),
            (
                canonical(&linked),
                canonical(&admin),
                canonical(&temp.path().join("primary/.git")),
            )
        );
    }

    #[test]
    fn linked_worktree_resolves_a_relative_gitdir_against_the_checkout_root() {
        let temp = TempDir::new().expect("temporary directory");
        let (linked, admin) = linked_worktree(temp.path(), |_| {
            "gitdir: ../primary/.git/worktrees/linked\n".to_string()
        });

        let layout = git_layout(&linked).expect("layout");

        assert_eq!(
            paths(layout),
            (
                canonical(&linked),
                canonical(&admin),
                canonical(&temp.path().join("primary/.git")),
            )
        );
    }

    #[test]
    fn missing_or_unresolvable_repository_has_no_layout() {
        let temp = TempDir::new().expect("temporary directory");
        assert!(git_layout(temp.path()).is_none(), "no repository");

        for marker in ["not-a-gitdir-marker\n", "gitdir: missing-admin\n"] {
            fs::write(temp.path().join(".git"), marker).expect("git marker");
            assert!(git_layout(temp.path()).is_none(), "marker {marker:?}");
        }
    }
}
