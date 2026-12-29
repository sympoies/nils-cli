//! Scope is advisory. Only the default branch can supply production exclusions.
use super::*;
use crate::review_risk::{POLICY_PATH, TierPolicy};

pub(super) struct ScopeDiff {
    pub files: Vec<String>,
    pub total: u64,
    pub production: Option<u64>,
    pub high: bool,
}

fn incomplete() -> CliError {
    CliError::runtime(
        "scope-evidence-incomplete",
        "cannot verify target remote, default branch policy or complete line counts",
        None,
    )
}

fn git(repo: &Path, args: &[&str]) -> Result<String, CliError> {
    let out = ProcessCommand::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|_| incomplete())?;
    if !out.status.success() {
        return Err(incomplete());
    }
    String::from_utf8(out.stdout).map_err(|_| incomplete())
}

fn policy(repo: &Path, base: &str) -> Result<Option<TierPolicy>, CliError> {
    let remotes = git(repo, &["remote"])?;
    let mut remotes = remotes.lines();
    let Some(sole_remote) = remotes.next() else {
        return Ok(None);
    };
    let reference = git(
        repo,
        &[
            "rev-parse",
            "--symbolic-full-name",
            "--verify",
            "--end-of-options",
            base,
        ],
    )?;
    let remote = if let Some(tracking_ref) = reference.trim_end().strip_prefix("refs/remotes/") {
        let mut matches = std::iter::once(sole_remote)
            .chain(remotes)
            .filter(|remote| {
                tracking_ref
                    .strip_prefix(remote)
                    .is_some_and(|suffix| suffix.starts_with('/'))
            });
        let remote = matches.next().ok_or_else(incomplete)?;
        if matches.next().is_some() {
            return Err(incomplete());
        }
        remote
    } else if remotes.next().is_none() {
        sole_remote
    } else {
        return Err(incomplete());
    };
    let advertised = git(repo, &["ls-remote", "--exit-code", "--", remote, "HEAD"])?;
    let mut tips = advertised
        .lines()
        .filter_map(|line| line.strip_suffix("\tHEAD"));
    let sha = tips
        .next()
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(incomplete)?;
    if tips.next().is_some() {
        return Err(incomplete());
    }
    let tree = git(repo, &["ls-tree", "-z", sha, "--", POLICY_PATH])?;
    if tree.is_empty() {
        return Ok(None);
    }
    if !tree.starts_with("100644 blob ") {
        return Err(incomplete());
    }
    let source = git(repo, &["cat-file", "blob", &format!("{sha}:{POLICY_PATH}")])?;
    Ok(Some(TierPolicy::parse(&source).map_err(|_| incomplete())?))
}

// With -z, a rename has an empty third column followed by two NUL-delimited
// names. Tabs and newlines within names must survive as path bytes.
pub(super) fn read(repo: &Path, base: &str) -> Result<ScopeDiff, CliError> {
    let policy = policy(repo, base)?;
    let diff = git(
        repo,
        &[
            "diff",
            "--numstat",
            "-z",
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--end-of-options",
            base,
            "--",
        ],
    )?;
    let mut result = ScopeDiff {
        files: Vec::new(),
        total: 0,
        production: policy.as_ref().map(|_| 0),
        high: false,
    };
    let mut rows = diff.split_terminator('\0');
    while let Some(row) = rows.next() {
        let mut fields = row.splitn(3, '\t');
        let mut count = 0u64;
        let mut count_unknown = false;
        for _ in 0..2 {
            let value = fields.next().ok_or_else(incomplete)?;
            if value == "-" {
                count_unknown = true;
            } else {
                count += value.parse::<u64>().map_err(|_| incomplete())?;
            }
        }
        result.total += count;
        let path = fields.next().ok_or_else(incomplete)?;
        let (previous, current) = if path.is_empty() {
            (
                Some(rows.next().ok_or_else(incomplete)?),
                rows.next().ok_or_else(incomplete)?,
            )
        } else {
            (None, path)
        };
        if let Some(policy) = &policy {
            let mut production = false;
            for name in previous.into_iter().chain([current]) {
                let signal = policy.signals(name);
                production |= signal.production();
                result.high |= signal.high;
            }
            if production {
                // Git also reports "-" when a diff attribute hides text.
                if count_unknown {
                    return Err(incomplete());
                }
                result.production = Some(result.production.unwrap_or_default() + count);
            }
        }
        if let Some(old) = previous {
            result.files.push(old.into());
        }
        result.files.push(current.into());
    }
    Ok(result)
}

pub(super) fn trigger(
    diff_lines: u64,
    production: Option<u64>,
    high: bool,
    forced: bool,
) -> RedTeamTrigger {
    let broad = production.unwrap_or(diff_lines) > 200;
    let mut reasons = Vec::new();
    if broad {
        if let Some(lines) = production {
            reasons.push(format!("production_lines {lines} > 200"));
            if high {
                reasons.push("high-risk path".into());
            }
        } else {
            reasons.push(format!("diff_lines {diff_lines} > 200"));
        }
    }
    if forced {
        reasons.push("red-team forced".into());
    }
    RedTeamTrigger {
        required: forced || broad && (production.is_none() || high),
        suggested: production.map(|_| broad),
        reasons,
        diff_lines_gt_200: diff_lines > 200,
        critical_finding: false,
        forced,
    }
}
