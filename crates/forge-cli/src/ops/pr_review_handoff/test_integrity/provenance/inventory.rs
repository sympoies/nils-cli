//! Read the full PR before the test-change detector selects source files.
//! File rows carry line counts and rename pairs, but not trustworthy modes.
use super::{
    BackendRunner, ForgeError, ProviderContext, commit_tree, files, read, residual, valid_sha,
};
use crate::ops::review_risk::{
    approvers::{self, Approvers},
    invalid,
};
use agent_workflow_primitives::review_risk::{ChangedPath, POLICY_PATH, TierPolicy};
use serde::Deserialize;

pub(crate) fn unavailable() -> ForgeError {
    invalid("cannot verify review policy or complete PR comparison")
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
    default_branch: String,
}

#[derive(Deserialize)]
struct Branch {
    #[serde(rename = "ref")]
    reference: String,
    object: super::Object,
}

pub(crate) fn default_tip<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
) -> Result<String, ForgeError> {
    default_branch(runner, ctx, repo).map(|(_, tip)| tip)
}

pub(crate) fn default_branch<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
) -> Result<(String, String), ForgeError> {
    let metadata: Repository = read(runner, ctx, format!("repos/{repo}"), unavailable)?;
    let branch = metadata.default_branch;
    if !metadata.full_name.eq_ignore_ascii_case(repo)
        || branch.split('/').any(|p| matches!(p, "" | "." | ".."))
    {
        return Err(unavailable());
    }
    let encoded = branch
        .split('/')
        .map(|part| url::form_urlencoded::byte_serialize(part.as_bytes()).collect::<String>())
        .collect::<Vec<_>>()
        .join("/");
    let tip: Branch = read(
        runner,
        ctx,
        format!("repos/{repo}/git/ref/heads/{encoded}"),
        unavailable,
    )?;
    if tip.reference != format!("refs/heads/{branch}") || !valid_sha(&tip.object.sha) {
        return Err(unavailable());
    }
    Ok((branch, tip.object.sha))
}

pub(crate) struct RepositoryPolicy {
    pub tiers: TierPolicy,
    pub digest: String,
    pub approvers: Option<Approvers>,
}

pub(crate) fn policy<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    tip: &str,
) -> Result<Option<RepositoryPolicy>, ForgeError> {
    let tree = commit_tree(runner, ctx, repo, tip, unavailable, unavailable)?;
    let Some(entry) = tree.get(POLICY_PATH) else {
        return Ok(None);
    };
    if entry.mode != "100644" || entry.kind != "blob" {
        return Err(invalid(
            "review policy must be a regular non-executable file",
        ));
    }
    let bytes = residual::bytes(runner, ctx, POLICY_PATH, tip, Some(&entry.sha))?;
    let source =
        std::str::from_utf8(&bytes).map_err(|_| invalid("expected UTF-8 review policy"))?;
    let tiers = TierPolicy::parse(source).map_err(invalid)?;
    let approvers = if let Some(config) = tree.get(".forge-cli.toml") {
        if config.mode != "100644" || config.kind != "blob" {
            return Err(approvers::malformed());
        }
        let bytes = residual::bytes(runner, ctx, ".forge-cli.toml", tip, Some(&config.sha))?;
        Approvers::parse(&bytes)?
    } else {
        None
    };
    Ok(Some(RepositoryPolicy {
        tiers,
        digest: super::sha256_digest(&bytes),
        approvers,
    }))
}

pub(crate) fn comparison<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    head: &str,
    base: &str,
) -> Result<(String, Vec<ChangedPath>), ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(unavailable)?;
    let subject = super::super::read_subject(runner, ctx, number)?;
    if !valid_sha(head) || !valid_sha(base) || subject.head != head || subject.base != base {
        return Err(invalid(
            "review comparison no longer matches the requested head and base",
        ));
    }
    let rows = files(runner, ctx, number, &subject, true)?;
    let merge_base = residual::merge_base(runner, ctx, &subject)?;
    let changes = checked_changes(runner, ctx, repo, head, &merge_base, rows)?;
    super::super::unchanged(runner, ctx, number, &subject)?;
    Ok((merge_base, changes))
}

/// The live PR-files endpoint cannot describe an earlier repair. Cross-check
/// the compare response against both complete trees just like the live list.
pub(crate) fn historical<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    base: &str,
    head: &str,
) -> Result<(String, Vec<ChangedPath>), ForgeError> {
    #[derive(Deserialize)]
    struct Comparison {
        base_commit: super::Object,
        merge_base_commit: super::Object,
        files: Vec<super::ChangedFile>,
    }
    let select = "{base_commit: {sha: .base_commit.sha},
                   merge_base_commit: {sha: .merge_base_commit.sha},
                   files: (.files | map(del(.patch)))}";
    let output = runner.run(&super::api(
        ctx,
        format!("repos/{repo}/compare/{base}...{head}"),
        &["--jq", select],
    ))?;
    let comparison: Comparison = serde_json::from_str(&output.stdout).map_err(|_| unavailable())?;
    let merge_base = comparison.merge_base_commit.sha;
    if comparison.base_commit.sha != base
        || !valid_sha(&merge_base)
        || comparison.files.iter().any(|row| {
            !super::valid_path(&row.filename)
                || !valid_sha(&row.sha)
                || row
                    .previous_filename
                    .as_deref()
                    .is_some_and(|path| !super::valid_path(path))
                || !matches!(
                    row.status.as_str(),
                    "modified" | "added" | "removed" | "changed" | "renamed"
                )
                || (row.status == "renamed") != row.previous_filename.is_some()
        })
    {
        return Err(unavailable());
    }
    let changes = checked_changes(runner, ctx, repo, head, &merge_base, comparison.files)?;
    Ok((merge_base, changes))
}

fn checked_changes<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    head: &str,
    merge_base: &str,
    rows: Vec<super::ChangedFile>,
) -> Result<Vec<ChangedPath>, ForgeError> {
    let before = commit_tree(runner, ctx, repo, merge_base, unavailable, unavailable)?;
    let after = commit_tree(runner, ctx, repo, head, unavailable, unavailable)?;
    // Prove the file set independently of pagination and rename detection.
    let mut changed = before
        .keys()
        .chain(after.keys())
        .filter(|path| {
            let old = before.get(*path);
            let new = after.get(*path);
            old != new && old.into_iter().chain(new).any(|entry| entry.kind != "tree")
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut changes = Vec::with_capacity(rows.len());
    for row in rows {
        let old_path = row.previous_filename.as_ref().unwrap_or(&row.filename);
        let old = before.get(old_path);
        let new = after.get(&row.filename);
        if !changed.remove(&row.filename)
            || old.into_iter().chain(new).any(|entry| {
                !matches!(
                    (entry.kind.as_str(), entry.mode.as_str()),
                    ("blob", "100644" | "100755" | "120000") | ("commit", "160000")
                )
            })
            || (row.status == "added") != old.is_none()
            || (row.status == "removed") != new.is_none()
            || new.or(old).is_none_or(|entry| entry.sha != row.sha)
            || row.previous_filename.is_some()
                && (!changed.remove(old_path)
                    || after.contains_key(old_path)
                    || before.contains_key(&row.filename))
        {
            return Err(unavailable());
        }
        changes.push(ChangedPath {
            path: row.filename,
            previous_path: row.previous_filename,
            additions: row.additions as u64,
            deletions: row.deletions as u64,
            old_mode: old.map(|entry| entry.mode.clone()),
            new_mode: new.map(|entry| entry.mode.clone()),
        });
    }
    if !changed.is_empty() {
        return Err(unavailable());
    }
    Ok(changes)
}

/// The subject author may request the exception only when that provider
/// principal can publish and maintain review evidence in this repository.
pub(crate) fn authenticated_owner<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    viewer: &str,
) -> Result<String, ForgeError> {
    #[derive(Deserialize)]
    struct Rights {
        user: Login,
        permission: String,
    }
    #[derive(Deserialize)]
    struct Login {
        login: String,
    }
    let repo = ctx.repo.as_deref().ok_or_else(unavailable)?;
    let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
    let subject = super::super::read_subject(runner, ctx, number)?;
    if viewer.is_empty()
        || !subject.author.eq_ignore_ascii_case(viewer)
        || !viewer
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'[' | b']'))
    {
        return Err(invalid(
            "no-review requires the authenticated delivery owner",
        ));
    }
    let permission: Rights = read(
        runner,
        ctx,
        format!("repos/{repo}/collaborators/{viewer}/permission"),
        unavailable,
    )?;
    if !permission.user.login.eq_ignore_ascii_case(viewer)
        || !matches!(
            permission.permission.as_str(),
            "admin" | "maintain" | "write"
        )
    {
        return Err(invalid(
            "no-review requires an owner with repository write permission",
        ));
    }
    Ok(super::sha256_digest(viewer.to_ascii_lowercase().as_bytes()))
}

/// Resolve regular files through the immutable tree, then verify the bytes.
pub(crate) fn reverse_blobs<'a, R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    head: &str,
    paths: impl Iterator<Item = &'a str>,
    absent: impl Iterator<Item = &'a str>,
) -> Result<std::collections::BTreeMap<String, String>, ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(unavailable)?;
    let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
    let tree = commit_tree(runner, ctx, repo, head, unavailable, unavailable)?;
    // Only a successful, complete immutable tree can establish absence.
    for path in absent {
        if tree.contains_key(path) {
            return Err(unavailable());
        }
    }
    let mut blobs = std::collections::BTreeMap::new();
    for path in paths {
        let entry = tree
            .get(path)
            .filter(|entry| {
                entry.kind == "blob" && matches!(entry.mode.as_str(), "100644" | "100755")
            })
            .ok_or_else(unavailable)?;
        residual::bytes(runner, ctx, path, head, Some(&entry.sha))?;
        blobs.insert(path.to_owned(), format!("{}:{}", entry.mode, entry.sha));
    }
    Ok(blobs)
}
