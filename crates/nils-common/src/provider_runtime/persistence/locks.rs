use super::{ProviderProfile, auth, paths};
use crate::secret_file_lock::{self, SecretFileLock};
use std::io;
use std::path::{Path, PathBuf};

/// The guards and the paths they cover travel together through nested writes.
pub struct CredentialLocks {
    guards: Vec<SecretFileLock>,
}

impl CredentialLocks {
    pub fn acquire(files: &[&Path]) -> io::Result<Self> {
        let locks = Self {
            guards: secret_file_lock::lock_many(files)?,
        };
        if !files.iter().all(|path| locks.contains(path)) {
            return Err(io::Error::other(
                "credential path changed while waiting for lock",
            ));
        }
        Ok(locks)
    }

    pub fn contains(&self, path: &Path) -> bool {
        secret_file_lock::lock_path(path)
            .is_ok_and(|resolved| self.guards.iter().any(|guard| guard.path == resolved))
    }
}

/// Discovery only. Eligibility and identity must be checked again under lock.
pub fn matching_credentials(profile: &ProviderProfile, key: &str) -> Vec<PathBuf> {
    paths::resolve_secret_dir(profile)
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .chain(paths::resolve_auth_file(profile))
        .filter(|p| {
            auth::identity_key_from_auth_file(p)
                .ok()
                .flatten()
                .as_deref()
                == Some(key)
        })
        .collect()
}
