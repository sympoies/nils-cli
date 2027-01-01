use anyhow::Result;
use serde_json::json;
use std::path::{Path, PathBuf};

use crate::auth;
use crate::auth::active_guard::Replacement;
use crate::auth::output::{self, AuthUseResult};
use crate::paths;
use nils_common::fs;
use nils_common::provider_runtime::accounts::{self, AccountResolution};
use nils_common::provider_runtime::auth::JwtSecretDir;

pub fn run(target: &str) -> Result<i32> {
    run_with_json(target, false, false)
}

pub fn run_with_json(target: &str, discard_unsaved: bool, output_json: bool) -> Result<i32> {
    let out = output::account_output("auth use", output_json);
    if target.is_empty() {
        return out.fail(
            "invalid-usage",
            "codex-use: usage: codex-use <name|name.json|email>",
            None,
            accounts::EXIT_USAGE,
        );
    }

    if auth::is_invalid_secret_target(target) {
        return out.fail(
            "invalid-secret-name",
            format!("codex-use: invalid secret name: {target}"),
            Some(json!({
                "target": target,
            })),
            accounts::EXIT_USAGE,
        );
    }

    let not_found = || {
        out.fail(
            "secret-not-found",
            format!("codex-use: secret not found: {target}"),
            Some(json!({
                "target": target,
            })),
            accounts::EXIT_FAILED,
        )
    };

    let Some(secret_dir) = paths::resolve_secret_dir() else {
        return not_found();
    };

    match accounts::resolve_account(&JwtSecretDir::new(&secret_dir), target) {
        AccountResolution::Exact(name) => {
            apply_secret(&secret_dir, &name, target, discard_unsaved, output_json)
        }
        AccountResolution::Ambiguous { candidates } => {
            let message = format!("codex-use: identifier matches multiple secrets: {target}");
            if !output_json {
                eprintln!("{message}");
                eprintln!("codex-use: candidates: {}", candidates.join(", "));
                return Ok(accounts::EXIT_UNMATCHED);
            }
            out.fail(
                "ambiguous-secret",
                message,
                Some(json!({
                    "target": target,
                    "candidates": candidates,
                })),
                accounts::EXIT_UNMATCHED,
            )
        }
        AccountResolution::NotFound => not_found(),
    }
}

fn apply_secret(
    secret_dir: &Path,
    secret_name: &str,
    target: &str,
    discard_unsaved: bool,
    output_json: bool,
) -> Result<i32> {
    let source_file = secret_dir.join(secret_name);
    if !source_file.is_file() {
        if !output_json {
            eprintln!("codex: requested secret file not found");
        }
        return Ok(1);
    }

    let auth_file = match paths::resolve_auth_file() {
        Some(path) => path,
        None => return Ok(1),
    };

    let fail = |message: String| {
        output::account_output("auth use", output_json).fail("apply-failed", message, None, 1)
    };
    if let Some(parent) = auth_file.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return fail(format!(
            "codex-use: failed to prepare credential lock directory: {err}"
        ));
    }
    let locks = match auth::writer::account(&auth_file, Some(&source_file), false) {
        Ok(locks) => locks,
        Err(err) => return fail(format!("codex-use: {err:#}")),
    };
    if accounts::resolve_account(&JwtSecretDir::new(secret_dir), target)
        != AccountResolution::Exact(secret_name.into())
    {
        return fail("codex-use: secret selection changed while waiting for lock".into());
    }
    let refused = if auth_file.is_file() {
        match auth::sync::locked(&auth_file, &locks) {
            Ok(result) => auth::sync::refusals(&result, !output_json),
            Err(err) => return fail(format!("codex-use: failed to sync current auth: {err:#}")),
        }
    } else {
        Vec::new()
    };

    // Look after the sync: it can save a rotated token in a matching profile.
    let outgoing = if discard_unsaved {
        None
    } else {
        match auth::active_guard::protect(&auth_file, &locks, Replacement::Rename) {
            Ok(outgoing) => Some(outgoing),
            Err(err) => {
                return auth::active_guard::refuse("auth use", "codex-use", &err, output_json);
            }
        }
    };

    let contents = std::fs::read(&source_file)?;
    if let Some(outgoing) = &outgoing
        && let Err(err) = outgoing.ensure_unchanged(&auth_file)
    {
        return fail(format!("codex-use: {err:#}"));
    }
    fs::write_atomic(&auth_file, &contents, fs::SECRET_FILE_MODE)?;

    let iso = auth::last_refresh_from_auth_file(&auth_file).unwrap_or(None);
    let timestamp_path = secret_timestamp_path(&auth_file)?;
    fs::write_timestamp(&timestamp_path, iso.as_deref())?;

    if output_json {
        output::emit_result(
            "auth use",
            AuthUseResult {
                target: target.to_string(),
                matched_secret: Some(secret_name.to_string()),
                applied: true,
                auth_file: auth_file.display().to_string(),
                refused,
                archived_files: outgoing
                    .and_then(|outgoing| outgoing.archived)
                    .map(|path| path.display().to_string())
                    .into_iter()
                    .collect(),
            },
        )?;
    } else {
        println!("codex: applied stored secret to {}", auth_file.display());
    }
    Ok(0)
}

fn secret_timestamp_path(target_file: &Path) -> Result<PathBuf> {
    paths::resolve_secret_timestamp_path(target_file)
        .ok_or_else(|| anyhow::anyhow!("CODEX_SECRET_CACHE_DIR not resolved"))
}

#[cfg(test)]
mod tests {
    use super::secret_timestamp_path;
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::assert_eq;
    use std::path::Path;

    #[test]
    fn secret_timestamp_path_uses_cache_dir_and_default_file_name() {
        let lock = GlobalStateLock::new();
        let dir = tempfile::TempDir::new().expect("tempdir");
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).expect("cache");
        let cache_value = cache.to_string_lossy().to_string();
        let _guard = EnvGuard::set(&lock, "CODEX_SECRET_CACHE_DIR", &cache_value);

        let with_name =
            secret_timestamp_path(Path::new("/tmp/demo-auth.json")).expect("timestamp path");
        assert_eq!(with_name, cache.join("demo-auth.json.timestamp"));

        let without_name = secret_timestamp_path(Path::new("")).expect("timestamp path");
        assert_eq!(without_name, cache.join("auth.json.timestamp"));
    }
}
