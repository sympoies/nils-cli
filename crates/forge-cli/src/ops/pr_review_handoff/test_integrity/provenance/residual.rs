//! Reconstruct omitted residual text patches from immutable provider blobs.
use super::diff;
use std::{collections::BTreeMap, process::Command, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::json;
use sha1::{Digest, Sha1};

use super::{
    BackendRunner, ChangedFile, ForgeError, ProviderContext, Subject, incomplete, limit, read,
};

#[derive(Deserialize)]
struct Content {
    sha: String,
    size: usize,
    #[serde(rename = "type")]
    kind: String,
}
#[derive(Deserialize)]
struct Blob {
    sha: String,
    size: usize,
    encoding: String,
    content: String,
}

pub(in crate::ops::pr_review_handoff::test_integrity) fn bytes<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    path: &str,
    commit: &str,
    expected: Option<&str>,
) -> Result<Vec<u8>, ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(incomplete)?;
    let path = path
        .split('/')
        .map(|part| url::form_urlencoded::byte_serialize(part.as_bytes()).collect::<String>())
        .collect::<Vec<_>>()
        .join("/");
    let content: Content = read(
        runner,
        ctx,
        format!("repos/{repo}/contents/{path}?ref={commit}"),
        incomplete,
    )?;
    if content.kind != "file"
        || !super::super::super::valid_sha(&content.sha)
        || expected.is_some_and(|sha| sha != content.sha)
    {
        return Err(incomplete());
    }
    let blob: Blob = read(
        runner,
        ctx,
        format!("repos/{repo}/git/blobs/{}", content.sha),
        incomplete,
    )?;
    if blob.sha != content.sha || blob.size != content.size || blob.encoding != "base64" {
        return Err(incomplete());
    }
    let encoded: String = blob
        .content
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let bytes = STANDARD.decode(encoded).map_err(|_| incomplete())?;
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", bytes.len()));
    hash.update(&bytes);
    if bytes.len() != content.size || format!("{:x}", hash.finalize()) != content.sha {
        return Err(incomplete());
    }
    Ok(bytes)
}

pub(super) fn merge_base<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    subject: &Subject,
) -> Result<String, ForgeError> {
    let repo = ctx.repo.as_deref().ok_or_else(incomplete)?;
    let _scope = crate::identity::api_read_scope(&ctx.host, repo)?;
    // Only metadata is read here; the capped compare file list is never used.
    let output = runner.run(&super::api(
        ctx,
        format!("repos/{repo}/compare/{}...{}", subject.base, subject.head),
        &["--jq", "{sha: .merge_base_commit.sha}"],
    ))?;
    let base: super::Object = serde_json::from_str(&output.stdout).map_err(|_| incomplete())?;
    if !super::super::super::valid_sha(&base.sha) {
        return Err(incomplete());
    }
    Ok(base.sha)
}

pub(super) fn images<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    subject: &Subject,
    comparison_base: &str,
    file: &ChangedFile,
) -> Result<(Vec<u8>, Vec<u8>), ForgeError> {
    // A write-capable PR command must still authorize these reads as api_read.
    let _scope =
        crate::identity::api_read_scope(&ctx.host, ctx.repo.as_deref().ok_or_else(incomplete)?)?;
    let before = if file.status == "added" {
        Vec::new()
    } else {
        bytes(
            runner,
            ctx,
            file.previous_filename.as_deref().unwrap_or(&file.filename),
            comparison_base,
            (file.status == "removed").then_some(file.sha.as_str()),
        )?
    };
    let after = if file.status == "removed" {
        Vec::new()
    } else {
        bytes(runner, ctx, &file.filename, &subject.head, Some(&file.sha))?
    };
    Ok((before, after))
}

/// Provider hunks do not always distinguish a missing final newline. Try
/// both exact byte strings, preserving carriage returns on every line.
fn verified_side(patch: &str, prefix: char, expected: &str) -> Result<String, ForgeError> {
    let mut source = patch
        .split_terminator('\n')
        .filter_map(|line| line.strip_prefix(prefix))
        .collect::<Vec<_>>()
        .join("\n");
    for _ in 0..2 {
        let mut hash = Sha1::new();
        hash.update(format!("blob {}\0", source.len()));
        hash.update(source.as_bytes());
        if format!("{:x}", hash.finalize()) == expected {
            return Ok(source);
        }
        source.push('\n');
    }
    Err(incomplete())
}

pub(super) fn patch<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    subject: &Subject,
    comparison_base: &str,
    file: &ChangedFile,
    whole: &mut BTreeMap<String, diff::Images>,
) -> Result<String, ForgeError> {
    let added = file.status == "added";
    let one_sided = (added || file.status == "removed") && diff::source(&file.filename);
    let mut save = |text| {
        let image = if added {
            diff::Images::Added(text)
        } else {
            diff::Images::Removed(text)
        };
        whole.insert(file.filename.clone(), image);
    };
    if let Some(patch) = &file.patch {
        let result = super::residual_patch(file)?;
        if one_sided {
            save(verified_side(
                patch,
                if added { '+' } else { '-' },
                &file.sha,
            )?);
        }
        return Ok(result);
    }
    let (before, after) = images(runner, ctx, subject, comparison_base, file)?;
    if [&before, &after]
        .iter()
        .any(|bytes| bytes.contains(&0) || std::str::from_utf8(bytes).is_err())
    {
        return Err(ForgeError::validation_with_details(
            super::super::super::schema(),
            "test_changes_incomplete",
            "provider omitted the residual binary patch; map identical upstream assets",
            json!({"cause":{"code":"residual_binary_patch_unavailable","path":file.filename},
                "next_action":"correct_provenance_declaration", "retryable":false,
                "recovery":"Keep upstream-identical binary additions mapped to their pinned blobs. A residual binary file without an inspectable provider patch is not admitted."}),
        ));
    }
    let dir = tempfile::tempdir().map_err(|_| incomplete())?;
    std::fs::write(dir.path().join("before"), &before).map_err(|_| incomplete())?;
    std::fs::write(dir.path().join("after"), &after).map_err(|_| incomplete())?;
    let output = crate::backend::output_with_limits(
        Command::new("git")
            .args([
                "diff",
                "--no-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-renames",
                "--text",
                "--diff-algorithm=myers",
                "--unified=3",
                "--",
                "before",
                "after",
            ])
            .current_dir(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_DIFF_OPTS")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null"),
        Some(Duration::from_secs(15)),
        4 * 1024 * 1024,
    )
    .map_err(|error| match error {
        crate::backend::ProcessOutputError::OutputLimit { .. } => {
            limit("diff_bytes", "reconstructed diff exceeds 4 MiB")
        }
        _ => incomplete(),
    })?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(incomplete());
    }
    let output = String::from_utf8(output.stdout).map_err(|_| incomplete())?;
    // Replace temporary Git paths with the provider's validated repository paths.
    let hunks = output
        .lines()
        .skip_while(|line| !line.starts_with("@@ "))
        .collect::<Vec<_>>()
        .join("\n");
    if before != after && hunks.is_empty() {
        return Err(incomplete());
    }
    let mut reconstructed = file.clone();
    reconstructed.additions = hunks.lines().filter(|line| line.starts_with('+')).count();
    reconstructed.deletions = hunks.lines().filter(|line| line.starts_with('-')).count();
    reconstructed.patch = Some(hunks);
    if one_sided {
        let bytes = if added { after } else { before };
        save(String::from_utf8(bytes).map_err(|_| incomplete())?);
    }
    super::residual_patch(&reconstructed)
}
