//! Protect the login that `auth use` or the upstream `codex login` replaces.
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use nils_common::provider_runtime::active_guard::{self, OutgoingLogin, Protection, SavedCopy};
use nils_common::provider_runtime::persistence::{
    CredentialLocks, SyncRefusal, matching_credentials, sync_refusal,
};
use serde_json::Value;

use crate::auth::{output, writer};
use crate::{json, paths, provider_profile::CODEX_PROVIDER_PROFILE, runtime};

/// How the outgoing login file is replaced decides which links to it survive.
#[derive(Clone, Copy)]
pub(super) enum Replacement {
    /// This CLI renames a new file over the directory entry.
    Rename,
    /// The upstream program rewrites the file itself.
    InPlace,
}

/// The outgoing login as read under the lock.
pub(super) struct Outgoing {
    contents: Option<Vec<u8>>,
    /// Set only when this call wrote a new archive.
    pub(super) archived: Option<PathBuf>,
}

impl Outgoing {
    /// Advisory locks do not stop an outside program, so look again before
    /// the write.
    pub(super) fn ensure_unchanged(&self, target: &Path) -> Result<()> {
        ensure!(
            read(target)? == self.contents,
            "the active login changed while it was being replaced"
        );
        Ok(())
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
    }
}

/// Archive the login at `target` if replacing it would lose its refresh token.
/// Call this after any sync. `locks` must cover `target`; only profiles inside
/// the lock set count as saved.
pub(super) fn protect(
    target: &Path,
    locks: &CredentialLocks,
    replacement: Replacement,
) -> Result<Outgoing> {
    ensure!(
        locks.contains(target),
        "the active login is outside the credential lock set"
    );
    let contents = read(target)?;
    let mut archived = None;
    if let Some(contents) = &contents {
        let login: Option<Value> = serde_json::from_slice(contents).ok();
        let saved = login.as_ref().map_or_else(Vec::new, |login| {
            saved_copies(login, target, locks, replacement)
        });
        let outgoing = OutgoingLogin {
            contents,
            // A damaged file can still hold the only refresh token.
            refreshable: login.as_ref().map_or(
                !contents.trim_ascii().is_empty(),
                runtime::auth::auth_json_has_real_refresh_token,
            ),
            saved: &saved,
        };
        if outgoing.is_unsaved() {
            let secret_dir =
                paths::resolve_secret_dir().context("no secret directory for the archive")?;
            if let Protection::Archived(path) = active_guard::protect(&outgoing, &secret_dir)? {
                eprintln!(
                    "codex: archived the unsaved login {} to {}",
                    target.display(),
                    path.display()
                );
                archived = Some(path);
            }
        }
    }
    #[cfg(test)]
    if let Some(hook) = tests::AFTER_PROTECT.take() {
        hook();
    }
    Ok(Outgoing { contents, archived })
}

fn saved_copies(
    login: &Value,
    target: &Path,
    locks: &CredentialLocks,
    replacement: Replacement,
) -> Vec<SavedCopy> {
    let secret_dir = paths::resolve_secret_dir();
    let Some(key) =
        runtime::auth::identity_key_from_auth_json(login).filter(|key| !key.trim().is_empty())
    else {
        return Vec::new();
    };
    matching_credentials(&CODEX_PROVIDER_PROFILE, &key)
        .iter()
        .filter(|path| {
            path.parent() == secret_dir.as_deref()
                && locks.contains(path)
                && survives(path, target, replacement).unwrap_or(false)
        })
        .filter_map(|path| json::read_json(path).ok())
        .filter(runtime::auth::auth_json_has_real_refresh_token)
        .map(|profile| {
            if runtime::auth::holds_refresh_tokens_of(&profile, login) {
                SavedCopy::SameToken
            } else if sync_refusal(login, &profile) == Some(SyncRefusal::ActiveOlderThanSecret) {
                SavedCopy::Newer
            } else {
                SavedCopy::OlderOrUnknown
            }
        })
        .collect()
}

/// Whether `profile` still holds its login after `target` is replaced.
fn survives(profile: &Path, target: &Path, replacement: Replacement) -> io::Result<bool> {
    match replacement {
        Replacement::Rename => {
            let parent = target
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let entry = parent
                .canonicalize()?
                .join(target.file_name().unwrap_or_default());
            Ok(profile.canonicalize()? != entry)
        }
        Replacement::InPlace => {
            let (profile, target) = (fs::metadata(profile)?, fs::metadata(target)?);
            Ok((profile.dev(), profile.ino()) != (target.dev(), target.ino()))
        }
    }
}

/// Protect the configured active login and the login file of the upstream
/// program. The locks are released on return: the upstream login waits for the
/// user, and other writers wait only ten seconds.
pub(super) fn before_upstream_login() -> Result<Vec<PathBuf>> {
    let upstream = runtime::original_codex_home().join("auth.json");
    let mut archived = Vec::new();
    for target in paths::resolve_auth_file().into_iter().chain([upstream]) {
        // Without a login there is nothing to lock, and the directory of the
        // lock file can be missing too.
        if !target
            .try_exists()
            .with_context(|| format!("failed to read {}", target.display()))?
        {
            continue;
        }
        let locks = writer::account(&target, None, false)?;
        archived.extend(protect(&target, &locks, Replacement::InPlace)?.archived);
    }
    Ok(archived)
}

/// Report that the login could not be protected. Nothing was replaced or
/// started.
pub(super) fn refuse(
    command: &'static str,
    prefix: &str,
    err: &anyhow::Error,
    output_json: bool,
) -> Result<i32> {
    output::account_output(command, output_json).fail(
        "login-protection-failed",
        format!(
            "{prefix}: kept the current login: {err:#}. Fix the cause and run the command again, \
             or pass --discard-unsaved to replace the login without a copy"
        ),
        None,
        1,
    )
}

#[cfg(test)]
mod tests;
