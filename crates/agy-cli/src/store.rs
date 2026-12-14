//! Saved agy profiles and the live login they are installed over.
//!
//! agy keeps one live login per HOME: the token file under
//! `$HOME/.gemini/antigravity-cli/`, or the login Keychain item on macOS.
//! A profile is a mode-600 `<name>.json` in `AGY_SECRET_DIR` that wraps those
//! login bytes. Token bytes are never printed or logged.

use std::path::{Path, PathBuf};

use nils_common::env as shared_env;
use nils_common::fs;
use nils_common::provider_runtime::accounts::AccountStore;
use serde_json::{Value, json};

use crate::keychain::{self, KeychainError};

pub const SECRET_DIR_ENV: &str = "AGY_SECRET_DIR";
const PROFILE_SCHEMA: &str = "agy-cli.profile.v1";
/// The previous live login, kept restorable after `auth use`.
pub const PREVIOUS_FILE: &str = ".previous-login.json";

#[derive(Debug)]
pub struct StoreError {
    pub code: &'static str,
    pub message: String,
    pub exit: i32,
}

impl StoreError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit: 1,
        }
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Storage {
    File,
    Keychain,
}

impl Storage {
    pub fn current() -> Self {
        if keychain::enabled() {
            Self::Keychain
        } else {
            Self::File
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Keychain => "keychain",
        }
    }
}

/// The live login, as raw provider bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub storage: Storage,
    pub account: Option<String>,
    pub payload: Vec<u8>,
}

pub fn secret_dir() -> Option<PathBuf> {
    shared_env::env_non_empty(SECRET_DIR_ENV)
        .map(PathBuf::from)
        .or_else(|| fs::home_dir().map(|home| home.join(".config/agy_secrets")))
}

pub fn required_secret_dir() -> StoreResult<PathBuf> {
    secret_dir().ok_or_else(|| {
        StoreError::new(
            "secret-dir-not-configured",
            "AGY_SECRET_DIR is not configured and HOME is not set",
        )
    })
}

pub fn token_file() -> Option<PathBuf> {
    fs::home_dir().map(|home| home.join(".gemini/antigravity-cli/antigravity-oauth-token"))
}

/// Where the live login lives, for display: a path or `keychain:gemini`.
pub fn live_label() -> String {
    match Storage::current() {
        Storage::Keychain => "keychain:gemini".to_string(),
        Storage::File => token_file()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
    }
}

fn keychain_error(error: KeychainError) -> StoreError {
    match error {
        KeychainError::Locked => StoreError::new(
            "keychain-locked",
            "the login Keychain is locked; unlock it and retry",
        ),
        KeychainError::Failed(message) => StoreError::new("keychain-unavailable", message),
    }
}

/// Read the live login, or `None` when agy is not logged in.
pub fn read_live() -> StoreResult<Option<Login>> {
    match Storage::current() {
        Storage::Keychain => Ok(keychain::read().map_err(keychain_error)?.map(|item| Login {
            storage: Storage::Keychain,
            account: item.account,
            payload: item.secret,
        })),
        Storage::File => {
            let path =
                token_file().ok_or_else(|| StoreError::new("home-not-set", "HOME is not set"))?;
            match std::fs::read(&path) {
                Ok(payload) => Ok(Some(Login {
                    storage: Storage::File,
                    account: None,
                    payload,
                })),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(_) => Err(StoreError::new(
                    "login-read-failed",
                    "the live login could not be read",
                )),
            }
        }
    }
}

/// Install `login` as the live login, atomically for the file form.
pub fn write_live(login: &Login) -> StoreResult<()> {
    match login.storage {
        Storage::Keychain => keychain::write(&keychain::Item {
            account: login.account.clone(),
            secret: login.payload.clone(),
        })
        .map_err(keychain_error),
        Storage::File => {
            let path =
                token_file().ok_or_else(|| StoreError::new("home-not-set", "HOME is not set"))?;
            fs::write_atomic(&path, &login.payload, fs::SECRET_FILE_MODE).map_err(|_| {
                StoreError::new("login-write-failed", "the live login could not be written")
            })
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// A saved profile: the login plus the account email recorded at save time.
pub struct Profile {
    pub login: Login,
    pub email: Option<String>,
}

pub fn read_profile(path: &Path) -> StoreResult<Profile> {
    let invalid = || StoreError::new("profile-invalid", "the saved profile is not valid");
    let text = std::fs::read_to_string(path).map_err(|_| {
        StoreError::new("profile-read-failed", "the saved profile could not be read")
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|_| invalid())?;
    if value["schema"] != PROFILE_SCHEMA {
        return Err(invalid());
    }
    let storage = match value["storage"].as_str() {
        Some("file") => Storage::File,
        Some("keychain") => Storage::Keychain,
        _ => return Err(invalid()),
    };
    let payload = value["payload"]
        .as_str()
        .and_then(unhex)
        .ok_or_else(invalid)?;
    Ok(Profile {
        login: Login {
            storage,
            account: value["account"].as_str().map(str::to_string),
            payload,
        },
        email: value["email"].as_str().map(str::to_string),
    })
}

pub fn write_profile(path: &Path, profile: &Profile) -> StoreResult<()> {
    let value = json!({
        "schema": PROFILE_SCHEMA,
        "storage": profile.login.storage.name(),
        "account": profile.login.account,
        "email": profile.email,
        "payload": hex(&profile.login.payload),
    });
    let bytes = serde_json::to_vec_pretty(&value).expect("profile serializes");
    fs::write_atomic(path, &bytes, fs::SECRET_FILE_MODE)
        .map_err(|_| StoreError::new("save-write-failed", "the profile could not be written"))
}

/// Saved profile file names (`<name>.json`), excluding the restore copy.
pub fn profile_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".json") && !name.starts_with('.'))
        .collect();
    files.sort();
    files
}

pub struct ProfileStore<'a>(pub &'a Path);

impl AccountStore for ProfileStore<'_> {
    fn account_files(&self) -> Vec<String> {
        profile_files(self.0)
    }

    fn has_account(&self, file_name: &str) -> bool {
        self.0.join(file_name).is_file()
    }

    fn account_email(&self, file_name: &str) -> Option<String> {
        read_profile(&self.0.join(file_name)).ok()?.email
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MatchMode {
    Exact,
    Identity,
}

/// The saved profile the live login belongs to: identical bytes, or the same
/// account email when agy refreshed the login since it was saved.
pub fn match_live(
    dir: &Path,
    live: &Login,
    live_email: Option<&str>,
) -> Option<(String, MatchMode, Option<String>)> {
    let mut identity = None;
    for file in profile_files(dir) {
        let Ok(profile) = read_profile(&dir.join(&file)) else {
            continue;
        };
        if profile.login.storage != live.storage {
            continue;
        }
        if profile.login.payload == live.payload {
            return Some((file, MatchMode::Exact, profile.email));
        }
        if identity.is_none()
            && let (Some(a), Some(b)) = (profile.email.as_deref(), live_email)
            && a.eq_ignore_ascii_case(b)
        {
            identity = Some((file, MatchMode::Identity, profile.email));
        }
    }
    identity
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_rejects_bad_input() {
        assert_eq!(unhex(&hex(b"\x00\xffab")).unwrap(), b"\x00\xffab");
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }
}
