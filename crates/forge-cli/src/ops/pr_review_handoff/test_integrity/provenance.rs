//! Exact provider enumeration and immutable upstream blob identity for imports.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::super::valid_sha;
use super::{
    BackendRunner, ForgeError, ProviderContext, Subject, api, diff, incomplete, limit,
    sha256_digest,
};

mod declaration;
mod image_batch;
pub(crate) mod inventory;
mod ordinary;
pub(super) mod residual;
pub(super) use declaration::parse;
use declaration::{Declaration, valid_path};
pub(super) use ordinary::comparison as ordinary_comparison;

const PREFIX: &str = "provenance-import-v1\n";

fn refusal(kind: &'static str, message: &str, recovery: &str) -> ForgeError {
    ForgeError::validation_with_details(
        super::super::schema(),
        kind,
        message,
        json!({"next_action": if kind == "provenance_import_incomplete" { "retry_complete_upstream" } else { "correct_provenance_declaration" },
            "retryable": kind == "provenance_import_incomplete", "recovery": recovery}),
    )
}

fn upstream_incomplete() -> ForgeError {
    refusal(
        "provenance_import_incomplete",
        "cannot read the complete pinned upstream tree",
        "Retry with readable, non-truncated upstream commit/tree evidence. The complete upstream tree must fit provider and backend capture limits; splitting the downstream PR alone cannot repair an oversized upstream tree. No partial tree is admitted.",
    )
}

fn mismatch() -> ForgeError {
    refusal(
        "provenance_import_mismatch",
        "import does not match the declared upstream provenance",
        "Correct the upstream repository, full commit SHA and path mapping. Restore identical additions or list each changed mapped addition in adaptations, then declare and review its import-adaptation finding. List exact newly added mapped paths in additions; missing upstream blobs cannot be adapted.",
    )
}

fn read<R: BackendRunner, T: DeserializeOwned>(
    runner: &R,
    ctx: &ProviderContext,
    endpoint: String,
    failure: fn() -> ForgeError,
) -> Result<T, ForgeError> {
    let output = runner.run(&api(ctx, endpoint, &[]))?;
    serde_json::from_str(&output.stdout).map_err(|_| failure())
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct ChangedFile {
    pub(super) filename: String,
    pub(super) status: String,
    pub(super) sha: String,
    additions: usize,
    deletions: usize,
    #[serde(default)]
    previous_filename: Option<String>,
    #[serde(default)]
    patch: Option<String>,
}

#[derive(Deserialize)]
struct Object {
    sha: String,
}
#[derive(Deserialize)]
struct Commit {
    sha: String,
    tree: Object,
}
#[derive(Deserialize)]
struct Tree {
    sha: String,
    truncated: bool,
    tree: Vec<Entry>,
}
#[derive(Deserialize, PartialEq, Eq)]
struct Entry {
    path: String,
    sha: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
}

fn upstream<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    d: &Declaration,
) -> Result<BTreeMap<String, Entry>, ForgeError> {
    let _scope = crate::identity::api_read_scope(&ctx.host, &d.repository)?;
    commit_tree(
        runner,
        ctx,
        &d.repository,
        &d.commit,
        upstream_incomplete,
        mismatch,
    )
}

fn commit_tree<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repository: &str,
    sha: &str,
    unavailable: fn() -> ForgeError,
    inconsistent: fn() -> ForgeError,
) -> Result<BTreeMap<String, Entry>, ForgeError> {
    let commit: Commit = read(
        runner,
        ctx,
        format!("repos/{repository}/git/commits/{sha}"),
        unavailable,
    )?;
    if commit.sha != sha || !valid_sha(&commit.tree.sha) {
        return Err(inconsistent());
    }
    let tree: Tree = read(
        runner,
        ctx,
        format!(
            "repos/{}/git/trees/{}?recursive=1",
            repository, commit.tree.sha
        ),
        unavailable,
    )?;
    if tree.truncated {
        return Err(unavailable());
    }
    if tree.sha != commit.tree.sha {
        return Err(inconsistent());
    }
    let mut entries = BTreeMap::new();
    for entry in tree.tree {
        if !valid_sha(&entry.sha) || entries.insert(entry.path.clone(), entry).is_some() {
            return Err(unavailable());
        }
    }
    Ok(entries)
}

/// PR-files pagination is bounded by the provider's 3,000-file ceiling. Exact
/// page sizes, unique paths and changed_files must agree before any omission.
pub(super) fn files<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    subject: &Subject,
    metadata_only: bool,
) -> Result<Vec<ChangedFile>, ForgeError> {
    let count = subject.changed_files.ok_or_else(incomplete)?;
    if count >= 3000 {
        return Err(limit(
            "provider_file_count",
            "complete comparisons require fewer than 3,000 files",
        ));
    }
    let repo = ctx.repo.as_deref().ok_or_else(incomplete)?;
    let mut files = Vec::new();
    let mut paths = BTreeSet::new();
    let mut rename_sources = BTreeSet::new();
    for page in 1..=count.div_ceil(100) {
        let extra = if metadata_only {
            &["--jq", "map(del(.patch))"][..]
        } else {
            &[]
        };
        let output = runner.run(&api(
            ctx,
            format!("repos/{repo}/pulls/{number}/files?per_page=100&page={page}"),
            extra,
        ))?;
        let batch: Vec<ChangedFile> =
            serde_json::from_str(&output.stdout).map_err(|_| incomplete())?;
        if batch.len() != (count - files.len()).min(100) {
            return Err(incomplete());
        }
        for file in batch {
            if !valid_path(&file.filename)
                || file
                    .previous_filename
                    .as_deref()
                    .is_some_and(|p| !valid_path(p))
            {
                return Err(limit(
                    "path_bytes",
                    "provenance comparison contains unsupported paths",
                ));
            }
            if !paths.insert(file.filename.clone())
                || file
                    .previous_filename
                    .as_ref()
                    .is_some_and(|old| old == &file.filename || !rename_sources.insert(old.clone()))
                || !valid_sha(&file.sha)
                || !matches!(
                    file.status.as_str(),
                    "added" | "modified" | "removed" | "renamed" | "changed"
                )
                || (file.status == "renamed") != file.previous_filename.is_some()
            {
                return Err(incomplete());
            }
            files.push(file);
        }
    }
    if !metadata_only {
        files.sort_by(|a, b| a.filename.cmp(&b.filename));
    }
    Ok(files)
}

fn residual_patch(file: &ChangedFile) -> Result<String, ForgeError> {
    let patch = file.patch.as_deref().ok_or_else(incomplete)?;
    // Hunk counts alone cannot detect omission of an entire final hunk.
    if patch.lines().filter(|l| l.starts_with('+')).count() != file.additions
        || patch.lines().filter(|l| l.starts_with('-')).count() != file.deletions
        || patch
            .lines()
            .any(|l| !l.starts_with(['@', '+', '-', ' ', '\\']))
    {
        return Err(incomplete());
    }
    let old = file.previous_filename.as_deref().unwrap_or(&file.filename);
    let mut result = format!("diff --git a/{old} b/{}\n", file.filename);
    if file.status == "removed" {
        result.push_str("deleted file mode 100644\n");
    }
    if file.status == "renamed" {
        result.push_str(&format!("rename from {old}\nrename to {}\n", file.filename));
    }
    result.push_str(patch);
    result.push('\n');
    Ok(result)
}

pub(super) fn comparison<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    subject: &Subject,
    d: &Declaration,
) -> Result<(String, diff::Inspection), ForgeError> {
    let files = files(runner, ctx, number, subject, false)?;
    let tree = upstream(runner, ctx, d)?;
    let mut merge_base = if files
        .iter()
        .any(|file| file.patch.is_none() && file.status != "added")
    {
        Some(residual::merge_base(runner, ctx, subject)?)
    } else {
        None
    };
    let mut manifest = Vec::new();
    let mut residual = String::new();
    let mut adaptations = BTreeSet::new();
    let mut additions = BTreeSet::new();
    for file in &files {
        if file.status == "added"
            && let Some(mapping) = d
                .mappings
                .iter()
                .find(|m| file.filename.starts_with(&m.destination))
        {
            let path = format!(
                "{}{}",
                mapping.source,
                &file.filename[mapping.destination.len()..]
            );
            if d.additions.contains(&file.filename) {
                if tree.contains_key(&path) {
                    return Err(mismatch());
                }
                additions.insert(file.filename.clone());
            } else {
                let blob = tree.get(&path).ok_or_else(mismatch)?;
                if blob.kind != "blob" || !matches!(blob.mode.as_str(), "100644" | "100755") {
                    return Err(mismatch());
                }
                if blob.sha == file.sha {
                    manifest.push((&file.filename, path, &blob.sha));
                    continue;
                }
                if !d.adaptations.contains(&file.filename) {
                    return Err(mismatch());
                }
                adaptations.insert(file.filename.clone());
            }
        }
        if file.patch.is_some() {
            residual.push_str(&residual_patch(file)?);
        } else {
            residual.push_str(&residual::patch(
                runner,
                ctx,
                subject,
                merge_base.as_deref().unwrap_or(&subject.base),
                file,
            )?);
        }
    }
    if adaptations != d.adaptations.iter().cloned().collect()
        || additions != d.additions.iter().cloned().collect()
    {
        return Err(mismatch());
    }
    let mut inspection = inspect(runner, ctx, subject, &files, &mut merge_base, &residual)?;
    inspection
        .findings
        .extend(adaptations.iter().map(|path| diff::Finding {
            path: path.clone(),
            kind: "import-adaptation".into(),
        }));
    inspection
        .findings
        .extend(additions.iter().map(|path| diff::Finding {
            path: path.clone(),
            kind: "import-addition".into(),
        }));
    inspection.findings.sort();
    let mut binding = json!({"repository":d.repository, "commit":d.commit,
        "file_count":files.len(), "verified_files":manifest.len(),
        "manifest_digest":sha256_digest(&serde_json::to_vec(&manifest).unwrap()),
        "comparison_digest":sha256_digest(&serde_json::to_vec(&files).unwrap()),
        "mappings":d.mappings, "adaptations":d.adaptations, "additions":d.additions,
        "declaration_digest":sha256_digest(subject.body.as_bytes())});
    if let Some(base) = merge_base {
        binding["merge_base"] = json!(base);
    }
    Ok((format!("{PREFIX}{binding}"), inspection))
}

fn inspect<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    subject: &Subject,
    files: &[ChangedFile],
    merge_base: &mut Option<String>,
    patch: &str,
) -> Result<diff::Inspection, ForgeError> {
    let by_path: BTreeMap<_, _> = files
        .iter()
        .map(|file| (file.filename.as_str(), file))
        .collect();
    // Validate the entire patch before any batched image read.
    let mut wanted = Vec::new();
    let mut bind_base = false;
    for path in diff::paths(patch)? {
        let file = *by_path.get(path.as_str()).ok_or_else(incomplete)?;
        if matches!(file.status.as_str(), "added" | "removed") {
            continue;
        }
        let old = file.previous_filename.as_deref().unwrap_or(&path);
        let scoped = diff::scoped_source(old) || diff::scoped_source(&path);
        if scoped || old.ends_with("_test.go") || path.ends_with("_test.go") {
            // Additional evidence reads must not change the confirmation digest.
            bind_base |= scoped && (file.additions != 0 || file.deletions != 0);
            if file.status == "renamed" || file.additions != 0 || file.deletions != 0 {
                wanted.push(file);
            }
        }
    }
    let mut base = merge_base.clone();
    let mut prefetched = image_batch::Images::new();
    if !wanted.is_empty() {
        if base.is_none() {
            base = Some(residual::merge_base(runner, ctx, subject)?);
        }
        if bind_base {
            *merge_base = base.clone();
        }
        prefetched =
            image_batch::prefetch(runner, ctx, subject, base.as_deref().unwrap(), &wanted)?;
    }
    let wanted: BTreeSet<_> = wanted.iter().map(|file| file.filename.as_str()).collect();
    diff::detect_with_images(patch, |path| {
        let file = by_path.get(path).ok_or_else(incomplete)?;
        match file.status.as_str() {
            "added" => return Ok(diff::Images::Added),
            "removed" => return Ok(diff::Images::Removed),
            _ if !wanted.contains(path) => return Ok(diff::Images::PatchOnly),
            _ => {}
        }
        let (before, after) = match prefetched.remove(path) {
            Some(images) => images,
            None => residual::images(runner, ctx, subject, base.as_deref().unwrap(), file)?,
        };
        let text = |bytes: Vec<u8>| {
            if bytes.contains(&0) {
                return Err(incomplete());
            }
            String::from_utf8(bytes).map_err(|_| incomplete())
        };
        Ok(diff::Images::Both(text(before)?, text(after)?))
    })
}

pub(super) fn summary(binding: &str) -> Option<Value> {
    serde_json::from_str(binding.strip_prefix(PREFIX)?).ok()
}
