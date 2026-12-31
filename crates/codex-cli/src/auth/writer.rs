//! Lock the target and its matching profiles in one ordered acquisition.
//! Never extend a live lock set, including during a nested sync.
use anyhow::{Context, Result, ensure};
use nils_common::provider_runtime::persistence::{CredentialLocks, matching_credentials};
use std::path::{Path, PathBuf};

use crate::{auth, json, provider_profile::CODEX_PROVIDER_PROFILE};

fn identity(path: &Path) -> Option<String> {
    auth::identity_key_from_auth_file(path).ok().flatten()
}

pub(super) fn token(path: &Path) -> Option<String> {
    auth::refresh::refresh_token_from_json(&json::read_json(path).ok()?)
}

pub(super) fn acquire(files: &[&Path]) -> Result<CredentialLocks> {
    CredentialLocks::acquire(files).context("failed to acquire credential lock")
}

pub(super) fn account(
    target: &Path,
    extra: Option<&Path>,
    refreshing: bool,
) -> Result<CredentialLocks> {
    let key = identity(target);
    let source = extra.and_then(identity);
    let matches = key
        .as_deref()
        .map(|k| matching_credentials(&CODEX_PROVIDER_PROFILE, k))
        .unwrap_or_default();
    let mut files = vec![target];
    files.extend(extra);
    files.extend(matches.iter().map(PathBuf::as_path));

    // A named refresh can rotate a shared token without updating the active
    // login, and sync may refuse a copy with an ambiguous timestamp.
    let initial = refreshing.then(|| token(target)).flatten();
    let shared: Vec<_> = matches
        .iter()
        .filter(|p| initial.is_some() && token(p) == initial)
        .collect();
    #[cfg(test)]
    if let Some(hook) = BEFORE_LOCK.take() {
        hook();
    }
    let locks = acquire(&files)?;
    ensure!(
        identity(target) == key && extra.and_then(identity) == source,
        "credential identity changed while waiting for lock"
    );
    if let Some(key) = key {
        ensure!(
            matching_credentials(&CODEX_PROVIDER_PROFILE, &key)
                .iter()
                .all(|path| locks.contains(path)),
            "matching credentials changed while waiting for lock"
        );
    }
    if initial.is_some() && token(target) == initial {
        ensure!(
            shared.iter().all(|path| token(path) == initial),
            "a matching login rotated while waiting for lock"
        );
    }
    Ok(locks)
}

#[cfg(test)]
thread_local! {
    pub(super) static BEFORE_LOCK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
