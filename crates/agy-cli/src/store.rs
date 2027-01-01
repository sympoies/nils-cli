//! Saved agy profiles and the live login they are installed over.
//!
//! The session marker in agy's private directory selects the live login.
//! Invocations force file storage on every platform. A profile is a mode-600
//! `<name>.json` in `AGY_SECRET_DIR` that wraps those login bytes. Token bytes
//! are never printed or logged.

use std::path::{Path, PathBuf};

use nils_common::env as shared_env;
use nils_common::fs;
use nils_common::provider_runtime::accounts::AccountStore;
use nils_common::provider_runtime::agy::{self, LoginKind, LoginMode};
use serde_json::{Value, json};

pub const SECRET_DIR_ENV: &str = "AGY_SECRET_DIR";
const PROFILE_SCHEMA: &str = "agy-cli.profile.v2";
/// The schema that could hold a Keychain login; it is refused with a re-save hint.
const OUTDATED_PROFILE_SCHEMA: &str = "agy-cli.profile.v1";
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

/// The provider layout and its unmodified bytes form a single login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub kind: LoginKind,
    pub payload: Vec<u8>,
}

impl Login {
    pub fn can_renew(&self) -> bool {
        serde_json::from_slice::<Value>(&self.payload).is_ok_and(|value| {
            value["token"]["refresh_token"]
                .as_str()
                .is_some_and(nils_common::provider_runtime::auth::is_real_refresh_token)
        })
    }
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

mod install;
pub use install::{install, install_if_unchanged, prepare_live};

fn unsupported() -> StoreError {
    StoreError::new("unsupported-login-format", "agy: unsupported login format")
}

/// The saved profile and SSH payload carry only a closed layout tag. The
/// original agy file layout has no marker or tag.
pub fn login_kind(value: &Value) -> StoreResult<LoginKind> {
    match value.get("login_format") {
        None => Ok(LoginKind::Original),
        Some(Value::String(tag)) if tag == "unified" => Ok(LoginKind::Unified),
        _ => Err(unsupported()),
    }
}

pub fn tag(value: &mut Value, kind: LoginKind) {
    if kind == LoginKind::Unified {
        value["login_format"] = json!("unified");
    }
}

fn home() -> StoreResult<PathBuf> {
    fs::home_dir().ok_or_else(|| StoreError::new("home-not-set", "HOME is not set"))
}

pub fn label(kind: LoginKind) -> String {
    home()
        .map(|home| kind.file(&home).display().to_string())
        .unwrap_or_default()
}

pub fn live_label() -> String {
    home()
        .and_then(|home| selected(&home).map(|kind| kind.file(&home).display().to_string()))
        .unwrap_or_default()
}

// agy 1.6.4 bypasses the marker for a nonempty override other than
// true or 1. Temporary provider homes run with a clean override.
fn original_only(home: &Path) -> bool {
    fs::home_dir().as_deref() == Some(home)
        && std::env::var("AGY_UNIFIED_LOGIN")
            .is_ok_and(|v| !v.is_empty() && v != "1" && !v.eq_ignore_ascii_case("true"))
}

fn selected(home: &Path) -> StoreResult<LoginKind> {
    let mode = if !cfg!(target_os = "linux") && original_only(home) {
        LoginMode::OriginalOnly
    } else {
        LoginMode::FileStorage
    };
    LoginKind::selected(home, mode).map_err(|_| unsupported())
}

/// Interactive commands describe the caller's agy, before agy-cli forces file storage.
fn caller_kind(home: &Path) -> StoreResult<LoginKind> {
    if !cfg!(target_os = "linux") {
        return selected(home);
    }
    let forced = std::env::var(agy::FORCE_FILE_STORAGE)
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let ssh = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()));
    let mode = if original_only(home) {
        LoginMode::OriginalOnly
    } else if ssh || forced {
        LoginMode::FileStorage
    } else {
        LoginMode::Local
    };
    LoginKind::selected(home, mode).map_err(|_| unsupported())
}

fn interactive_kind(home: &Path) -> StoreResult<LoginKind> {
    let kind = caller_kind(home)?;
    if !cfg!(target_os = "linux") {
        return Ok(kind);
    }
    let managed = selected(home)?;
    if managed != LoginKind::selected(home, LoginMode::Local).map_err(|_| unsupported())? {
        eprintln!(
            "agy-cli: warning: the parent and inner login markers disagree. This command uses the {kind:?} login. Managed sessions use the {managed:?} login."
        );
    }
    Ok(kind)
}

pub fn read_interactive() -> StoreResult<Option<Login>> {
    let home = home()?;
    Ok(read_kind(&home, interactive_kind(&home)?, ReadPurpose::Inspect)?.login)
}

fn empty_home() -> StoreResult<tempfile::TempDir> {
    tempfile::tempdir().map_err(|_| StoreError::new("login-copy-failed", "cannot isolate login"))
}

pub fn isolated_home(login: &Login) -> StoreResult<tempfile::TempDir> {
    let tmp = empty_home()?;
    install(tmp.path(), login)?;
    Ok(tmp)
}

/// When forced storage would select the other login, probe only a private
/// copy. Never change the caller's markers to obtain provider status.
pub fn status_home() -> StoreResult<Option<tempfile::TempDir>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    let home = home()?;
    let kind = interactive_kind(&home)?;
    if kind == selected(&home)? {
        return Ok(None);
    }
    // A missing selected login must yield provider signed-out status, never
    // a probe of the inactive credential.
    if !kind.file(&home).try_exists().map_err(|_| unsupported())? {
        return empty_home().map(Some);
    }
    let login = read_kind(&home, kind, ReadPurpose::Inspect)?
        .login
        .ok_or_else(unsupported)?;
    isolated_home(&login).map(Some)
}

pub fn read_live() -> StoreResult<Option<Login>> {
    read_in(&home()?)
}

#[derive(PartialEq, Eq)]
pub struct InstallState {
    // A marker change matters even when both selected files are absent.
    kind: LoginKind,
    pub login: Option<Login>,
}

pub fn before_install() -> StoreResult<InstallState> {
    read_selection(&home()?, ReadPurpose::Install)
}

#[derive(Clone, Copy)]
enum ReadPurpose {
    Inspect,
    Install,
}

fn has_unrecognized_login(home: &Path, purpose: ReadPurpose) -> std::io::Result<bool> {
    let entries = match std::fs::read_dir(agy::directory(home)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let original = LoginKind::Original.file(home);
    let prefix = original
        .file_name()
        .expect("login filename")
        .to_string_lossy();
    let unified = LoginKind::Unified.file(home);
    let marker = agy::marker(home);
    for entry in entries {
        let entry = entry?;
        if matches!(purpose, ReadPurpose::Install) {
            let path = entry.path();
            if path == original || path == unified || path == marker {
                continue;
            }
        }
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(prefix.as_ref())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn read_in(home: &Path) -> StoreResult<Option<Login>> {
    Ok(read_selection(home, ReadPurpose::Inspect)?.login)
}

fn read_selection(home: &Path, purpose: ReadPurpose) -> StoreResult<InstallState> {
    read_kind(home, selected(home)?, purpose)
}

fn read_kind(home: &Path, kind: LoginKind, purpose: ReadPurpose) -> StoreResult<InstallState> {
    let path = kind.file(home);
    let failed = || StoreError::new("login-read-failed", "the live login could not be read");
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => (),
        Ok(_) => return Err(unsupported()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if (matches!(purpose, ReadPurpose::Inspect) && kind == LoginKind::Unified)
                || has_unrecognized_login(home, purpose).map_err(|_| failed())?
            {
                return Err(unsupported());
            }
            return Ok(InstallState { kind, login: None });
        }
        Err(_) => return Err(failed()),
    }
    let payload = std::fs::read(&path).map_err(|_| failed())?;
    if payload.is_empty() {
        return Err(unsupported());
    }
    Ok(InstallState {
        kind,
        login: Some(Login { kind, payload }),
    })
}

pub fn hex(bytes: &[u8]) -> String {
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
    if value["schema"] == OUTDATED_PROFILE_SCHEMA {
        return Err(StoreError::new(
            "profile-outdated",
            "the saved profile uses an old format; sign in with agy and run `agy-cli auth save` again",
        ));
    }
    if value["schema"] != PROFILE_SCHEMA {
        return Err(invalid());
    }
    let payload = value["payload"]
        .as_str()
        .and_then(unhex)
        .ok_or_else(invalid)?;
    if payload.is_empty() {
        return Err(unsupported());
    }
    Ok(Profile {
        login: Login {
            kind: login_kind(&value)?,
            payload,
        },
        email: value["email"].as_str().map(str::to_string),
    })
}

pub fn write_profile(path: &Path, profile: &Profile) -> StoreResult<()> {
    let mut value = json!({
        "schema": PROFILE_SCHEMA,
        "email": profile.email,
        "payload": hex(&profile.login.payload),
    });
    tag(&mut value, profile.login.kind);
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
        .filter(|name| dir.join(name).is_file())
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

/// Within one layout, match the saved profile by identical bytes, or the same
/// account email when agy refreshed the login since it was saved.
pub fn match_live(
    dir: &Path,
    live: &Login,
    live_email: Option<&str>,
) -> Option<(String, MatchMode, Profile)> {
    match_profiles(saved_profiles(dir), live, live_email)
}

pub fn saved_profiles(dir: &Path) -> impl Iterator<Item = (String, Profile)> {
    profile_files(dir).into_iter().filter_map(|file| {
        let profile = read_profile(&dir.join(&file)).ok()?;
        Some((file, profile))
    })
}

pub fn match_profiles(
    profiles: impl Iterator<Item = (String, Profile)>,
    live: &Login,
    live_email: Option<&str>,
) -> Option<(String, MatchMode, Profile)> {
    let mut identity = None;
    for (file, profile) in profiles {
        if profile.login.kind != live.kind {
            continue;
        }
        if profile.login.payload == live.payload {
            return Some((file, MatchMode::Exact, profile));
        }
        if identity.is_none()
            && let (Some(a), Some(b)) = (profile.email.as_deref(), live_email)
            && a.eq_ignore_ascii_case(b)
        {
            identity = Some((file, MatchMode::Identity, profile));
        }
    }
    identity
}

/// Create the saved-profile directory (private); only `auth save` creates it.
pub fn create_secret_dir(dir: &Path) -> StoreResult<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)
        .map_err(|_| StoreError::new("profile-lock-failed", "cannot create saved profiles"))
}

/// Serialize saved-profile mutations across refresh, save, use and removal.
/// Never creates the directory.
pub fn writer_lock(dir: &Path) -> StoreResult<std::fs::File> {
    let failed = |_| StoreError::new("profile-lock-failed", "cannot lock saved profiles");
    let file = std::fs::File::open(dir).map_err(failed)?;
    file.lock().map_err(failed)?;
    Ok(file)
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
