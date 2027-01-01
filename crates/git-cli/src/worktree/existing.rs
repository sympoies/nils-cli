use super::{
    CliError, git_output, git_stdout_trimmed_optional, linked_worktrees_by_branch,
    summarize_git_error,
};
use serde_json::json;

fn ref_head(reference: &str) -> Option<String> {
    git_stdout_trimmed_optional(&["show-ref", "--verify", "--hash", reference])
}

pub(super) fn check(branch: &str, value: &str) -> Result<String, CliError> {
    let actual = ref_head(&format!("refs/heads/{branch}")).ok_or_else(|| {
        CliError::data(
            "branch-not-found",
            format!("local branch {branch} does not exist"),
        )
    })?;
    let expected = if value.len() == actual.len() && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        value.to_ascii_lowercase()
    } else if value.contains('/') {
        ref_head(&format!("refs/remotes/{value}")).ok_or_else(|| {
            CliError::data(
                "remote-branch-not-found",
                format!("remote-tracking branch {value} does not exist locally"),
            )
        })?
    } else {
        return Err(CliError::usage(
            "invalid-existing",
            "--existing requires a full commit ID or <remote>/<branch>",
        ));
    };
    if actual != expected {
        return Err(CliError::data(
            "branch-head-mismatch",
            format!("branch {branch} is at {actual}, expected {expected}"),
        )
        .with_details(json!({"branch": branch, "expected": expected, "actual": actual})));
    }
    let holders = linked_worktrees_by_branch()
        .map_err(|err| CliError::runtime("git-worktree-list-failed", err.to_string()))?;
    if let Some(path) = holders.get(branch) {
        return Err(CliError::data(
            "branch-in-use",
            format!("branch {branch} is already checked out at {path}"),
        )
        .with_details(json!({"branch": branch, "path": path})));
    }
    Ok(expected)
}

pub(super) fn checkout(path: &str, branch: &str, expected: &str) -> Result<(), CliError> {
    // Git can create a missing explicit branch from a remote even with
    // worktree add --no-guess-remote. Only switch offers --no-guess.
    let reference = format!("refs/heads/{branch}");
    git_output(&["worktree", "add", "--detach", path, &reference]).map_err(|err| {
        CliError::runtime(
            "git-worktree-add-failed",
            summarize_git_error(&err.to_string()),
        )
    })?;
    verify_head(path, expected)?;
    git_output(&["-C", path, "switch", "--no-guess", branch]).map_err(|err| {
        CliError::runtime(
            "worktree-switch-failed",
            format!(
                "could not switch to {branch} at {path}: {}",
                summarize_git_error(&err.to_string())
            ),
        )
        .with_details(json!({"path": path, "branch": branch}))
    })?;
    verify_head(path, expected)?;
    let head = git_stdout_trimmed_optional(&["-C", path, "symbolic-ref", "--quiet", "HEAD"]);
    if head != Some(reference) {
        return Err(CliError::data(
            "worktree-branch-mismatch",
            format!("worktree at {path} is not on branch {branch}"),
        )
        .with_details(json!({"path": path, "branch": branch, "actual": head})));
    }
    Ok(())
}

fn verify_head(path: &str, expected: &str) -> Result<(), CliError> {
    let actual = git_stdout_trimmed_optional(&["-C", path, "rev-parse", "--verify", "HEAD"])
        .ok_or_else(|| {
            CliError::runtime(
                "worktree-head-unavailable",
                format!("cannot verify HEAD at {path}, expected {expected}"),
            )
        })?;
    if actual != expected {
        return Err(CliError::data(
            "worktree-head-mismatch",
            format!("worktree at {path} has HEAD {actual}, expected {expected}"),
        )
        .with_details(json!({"path": path, "expected": expected, "actual": actual})));
    }
    Ok(())
}
