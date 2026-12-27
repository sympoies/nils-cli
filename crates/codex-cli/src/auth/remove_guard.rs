use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use nils_common::provider_runtime::persistence::refresh_is_older;
use nils_common::secret_file_lock::{self, SecretFileLock};
use serde_json::Value;

use crate::runtime::{auth, json};

/// The caller holds the target lock. Keep a qualifying stored copy locked too,
/// so two removals cannot each rely on the file the other is deleting.
pub(super) fn protect_copy(
    target: &Path,
    secret_dir: &Path,
    active: Option<&Path>,
) -> Result<Option<SecretFileLock>> {
    let login = json::read_json(target)?;
    if !auth::auth_json_has_real_refresh_token(&login) {
        return Ok(None);
    }
    let key = auth::identity_key_from_auth_json(&login)
        .filter(|key| !key.trim().is_empty())
        .context("unknown identity")?;
    let refreshed = json::string_at(&login, &["last_refresh"]);
    let qualifies = |other: &Value| {
        auth::auth_json_has_real_refresh_token(other)
            && auth::identity_key_from_auth_json(other).as_ref() == Some(&key)
            && !refresh_is_older(
                json::string_at(other, &["last_refresh"]).as_deref(),
                refreshed.as_deref(),
            )
    };

    let target = target.canonicalize()?;
    let mut backup = None;
    for entry in fs::read_dir(secret_dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "json") || path.canonicalize()? == target {
            continue;
        }
        // Parse every sibling even after finding a copy. A malformed file
        // must refuse removal regardless of directory iteration order.
        let other = json::read_json(&path)?;
        if backup.is_none() && qualifies(&other) {
            let lock = secret_file_lock::lock(&path)?;
            if qualifies(&json::read_json(&path)?) {
                backup = Some(lock);
            }
        }
    }
    if let Some(path) = active
        && path.try_exists()?
        && path.canonicalize()? != target
        && qualifies(&json::read_json(path)?)
    {
        return Ok(backup);
    }
    ensure!(backup.is_some(), "no current copy");
    Ok(backup)
}
