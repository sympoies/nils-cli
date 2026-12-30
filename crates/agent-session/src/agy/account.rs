//! Bind a local agy launch to a saved nickname's access-only environment.
//!
//! `agy-cli auth remote pull --name NAME --access-only --into ROOT` installs an isolated
//! HOME at `ROOT/NAME` holding an access-only login. A launch bound to NAME
//! runs with that HOME, so it never touches the caller's own login and never
//! switches accounts. Only exact nicknames resolve; the check never prints
//! token material.

use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use nils_common::provider_runtime::agy::{LoginKind, LoginMode};
use serde::Deserialize;
use serde_json::Value;

use crate::{CliError, SessionRecord, runtime_extra_string};

/// Directory holding one isolated HOME per bound nickname.
const ROOT_ENV: &str = "AGENT_SESSION_AGY_ACCOUNT_ROOT";
/// Runtime record field holding the bound nickname.
pub(super) const ACCOUNT_KEY: &str = "agy_account";

/// The nickname an agy session was launched under, if any.
pub(crate) fn bound(record: &SessionRecord) -> Option<&str> {
    runtime_extra_string(record, ACCOUNT_KEY)
}

/// A fresh direct agy start binds the shared `--account` here. A Console start
/// forwards it, and the destination binds it.
pub(crate) fn select(args: &mut crate::cli::StartArgs) -> Result<(), CliError> {
    if args.agent != crate::AgentKind::Agy || args.account.is_none() || args.resume.is_some() {
        return Ok(());
    }
    if args.console_operation.reconcile {
        return Err(CliError::usage(
            "invalid-account",
            "--account cannot be combined with --reconcile for agy",
            None,
        ));
    }
    if !args.via_console {
        args.agy_account = args.account.take();
    }
    Ok(())
}

fn refuse(code: &'static str, message: &'static str) -> CliError {
    CliError::data(code, message, None)
}

/// The configured account root, refusing only when unset. [`home_for`] and
/// the `agy_create_account` capability share this check, so they cannot
/// disagree about whether a root is configured.
pub(super) fn configured_root() -> Result<PathBuf, CliError> {
    crate::non_empty_env(ROOT_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| {
            refuse(
                "agy-account-root-unset",
                "AGENT_SESSION_AGY_ACCOUNT_ROOT is not configured",
            )
        })
}

/// The shared absolute-path check. [`home_in`] applies it after the nickname
/// check, and the `agy_create_account` capability applies it directly, so
/// they cannot disagree about whether a root is usable.
fn refuse_relative(root: &Path) -> Result<(), CliError> {
    if root.is_absolute() {
        Ok(())
    } else {
        Err(refuse(
            "agy-account-root-invalid",
            "AGENT_SESSION_AGY_ACCOUNT_ROOT must be an absolute path",
        ))
    }
}

/// Whether a fresh agy create may bind an account: the root is configured
/// and absolute. This reads only the environment; it never lists nicknames
/// or reads logins.
pub(crate) fn root_configured() -> bool {
    configured_root().is_ok_and(|root| refuse_relative(&root).is_ok())
}

/// Match a pinned launch home without probing any other login. A nickname
/// only identifies a home directly under this host's configured account root.
pub(super) fn nickname_for_home(home: &Path) -> Result<Option<&str>, CliError> {
    let mismatch = || crate::start_resume::refusal("resume-account-mismatch");
    if super::provider_home()?.canonicalize().ok().as_deref() == Some(home) {
        return Ok(None);
    }
    let root = crate::non_empty_env(ROOT_ENV)
        .map(PathBuf::from)
        .ok_or_else(mismatch)?;
    if !root.is_absolute()
        || Some(root.canonicalize().map_err(|_| mismatch())?.as_path()) != home.parent()
    {
        return Err(mismatch());
    }
    home.file_name()
        .and_then(|name| name.to_str())
        .map(Some)
        .ok_or_else(mismatch)
}

/// The isolated HOME for `nickname` under the configured root.
pub(super) fn home_for(nickname: &str) -> Result<PathBuf, CliError> {
    let root = configured_root()?;
    home_in(&root, nickname, nils_common::fs::home_dir().as_deref())
}

pub(super) fn home_in(
    root: &Path,
    nickname: &str,
    caller_home: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let unusable = || {
        refuse(
            "agy-account-unavailable",
            "no usable access-only agy login is installed for that nickname",
        )
    };
    if !nils_common::provider_runtime::accounts::is_valid_account_nickname(nickname)
        || nickname.ends_with(".json")
    {
        return Err(refuse(
            "agy-account-invalid",
            "agy account nickname is not an exact saved nickname",
        ));
    }
    refuse_relative(root)?;
    let home = root.join(nickname);
    let is_real_dir = fs::symlink_metadata(&home).is_ok_and(|m| m.is_dir());
    let real = home.canonicalize().map_err(|_| unusable())?;
    if !is_real_dir || caller_home.and_then(|h| h.canonicalize().ok()) == Some(real) {
        return Err(unusable());
    }
    if !access_expiry(&home).is_some_and(|expiry| expiry > Timestamp::now()) {
        return Err(unusable());
    }
    Ok(home)
}

/// Retain only the expiry. Renewable logins remain provider-managed.
pub(super) fn access_expiry(home: &Path) -> Option<Timestamp> {
    #[derive(Deserialize)]
    struct Login<'a> {
        #[serde(borrow)]
        token: Token<'a>,
    }
    #[derive(Deserialize)]
    struct Token<'a> {
        access_token: &'a str,
        refresh_token: Option<serde::de::IgnoredAny>,
        expiry: &'a str,
    }
    let selected = LoginKind::selected(home, LoginMode::FileStorage)
        .ok()?
        .file(home);
    let bytes = crate::coordination::read_private_file(&selected, 64 * 1024).ok()?;
    let Login { token } = serde_json::from_slice(&bytes).ok()?;
    if token.refresh_token.is_some() || token.access_token.is_empty() {
        return None;
    }
    token.expiry.parse().ok()
}

/// Probe the installed access-only login, never the authority's saved profile.
pub(super) fn verify_usage(
    binary: &Path,
    cwd: &Path,
    home: &Path,
    model: Option<&str>,
) -> Result<(), CliError> {
    let unverified = || {
        refuse(
            "agy-account-usage-unverified",
            "agy account usage could not be verified",
        )
    };
    let mut command = super::child_command(binary, cwd, home);
    command.args(["usage", "--json"]);
    let output = crate::run_output_with_timeout_and_strict_cap(
        command,
        nils_common::rate_limits::agy::USAGE_DEADLINE,
        256 * 1024,
    )
    .map_err(|_| unverified())?;
    if !output.status.success() {
        return Err(unverified());
    }
    let raw: Value = serde_json::from_slice(&output.stdout).map_err(|_| unverified())?;
    let (mut windows, unknown) = nils_common::rate_limits::agy::windows(&raw);
    if !raw["error"].is_null() || windows.is_empty() || unknown != 0 {
        return Err(unverified());
    }
    // Only narrow a completely parsed, grouped reply. Structured windows
    // without group labels still require capacity in every window.
    if let Some(group) = model.and_then(quota_group)
        && windows.iter().all(|window| window.model.is_some())
    {
        windows.retain(|window| window.model.as_deref() == Some(group));
        if windows.is_empty() {
            return Err(unverified());
        }
    }
    if windows.iter().any(|window| window.remaining_percent == 0) {
        return Err(refuse(
            "agy-account-exhausted",
            "an agy account usage window is exhausted",
        ));
    }
    Ok(())
}

fn quota_group(model: &str) -> Option<&'static str> {
    match model.split_once('-')?.0 {
        "gemini" => Some("Gemini Models"),
        "claude" | "gpt" => Some("Claude and GPT models"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn install(root: &Path, name: &str, token: Value) -> PathBuf {
        let home = root.join(name);
        let file = LoginKind::Original.file(&home);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            serde_json::to_vec(&json!({ "token": token })).unwrap(),
        )
        .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        home
    }

    fn usable() -> Value {
        json!({"access_token": "fixture-access", "expiry": "2099-01-01T00:00:00Z"})
    }

    fn code(result: Result<PathBuf, CliError>) -> String {
        result.unwrap_err().code().to_string()
    }

    #[test]
    fn unified_selection_checks_only_the_selected_private_login() {
        let dir = tempfile::tempdir().unwrap();
        let home = install(dir.path(), "slot", usable());
        let original = LoginKind::Original.file(&home);
        let unified = LoginKind::Unified.file(&home);
        let marker = nils_common::provider_runtime::agy::marker(&home);
        fs::write(&marker, []).unwrap();
        assert!(access_expiry(&home).is_none());
        fs::rename(&original, &unified).unwrap();
        assert!(home_in(dir.path(), "slot", None).is_ok());
        install(dir.path(), "slot", usable());
        fs::set_permissions(&unified, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(access_expiry(&home).is_none());
        fs::remove_file(&unified).unwrap();
        std::os::unix::fs::symlink(&original, &unified).unwrap();
        assert!(access_expiry(&home).is_none());
        fs::remove_file(&unified).unwrap();
        for field in ["expiry", "refresh_token"] {
            let mut token = usable();
            token[field] = json!("2000-01-01T00:00:00Z");
            let source = tempfile::tempdir().unwrap();
            let path = install(source.path(), "slot", token);
            fs::copy(LoginKind::Original.file(&path), &unified).unwrap();
            assert!(home_in(dir.path(), "slot", None).is_err());
        }
        fs::remove_file(marker).unwrap();
        assert!(access_expiry(&home).is_some());
    }

    #[test]
    fn two_nicknames_bind_to_their_own_homes() {
        let dir = tempfile::tempdir().unwrap();
        let first = install(dir.path(), "first", usable());
        let second = install(dir.path(), "second", usable());
        assert_eq!(home_in(dir.path(), "first", None).unwrap(), first);
        assert_eq!(home_in(dir.path(), "second", None).unwrap(), second);
    }

    #[test]
    fn only_exact_saved_nicknames_resolve() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path(), "first", usable());
        for name in ["", "../first", "a/b", "first.json", "fir", "first/."] {
            assert_ne_ok(home_in(dir.path(), name, None), name);
        }
        assert_eq!(
            code(home_in(dir.path(), "../first", None)),
            "agy-account-invalid"
        );
        assert_eq!(
            code(home_in(dir.path(), "fir", None)),
            "agy-account-unavailable"
        );
    }

    fn assert_ne_ok(result: Result<PathBuf, CliError>, name: &str) {
        assert!(result.is_err(), "{name} must not resolve");
    }

    #[test]
    fn a_relative_root_is_refused() {
        assert_eq!(
            code(home_in(Path::new("relative"), "first", None)),
            "agy-account-root-invalid"
        );
    }

    #[test]
    fn a_login_agy_could_renew_or_not_use_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            (
                "renewable",
                json!({"access_token": "a", "refresh_token": "r", "expiry": "2099-01-01T00:00:00Z"}),
            ),
            (
                "expired",
                json!({"access_token": "a", "expiry": "2000-01-01T00:00:00Z"}),
            ),
            (
                "empty",
                json!({"access_token": "", "expiry": "2099-01-01T00:00:00Z"}),
            ),
            ("noexpiry", json!({"access_token": "a"})),
        ];
        for (name, token) in cases {
            install(dir.path(), name, token);
            assert_eq!(
                code(home_in(dir.path(), name, None)),
                "agy-account-unavailable",
                "{name}"
            );
        }
    }

    #[test]
    fn a_missing_loose_or_linked_environment_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            code(home_in(dir.path(), "missing", None)),
            "agy-account-unavailable"
        );
        fs::create_dir_all(dir.path().join("bare")).unwrap();
        assert_eq!(
            code(home_in(dir.path(), "bare", None)),
            "agy-account-unavailable"
        );
        let loose = install(dir.path(), "loose", usable());
        fs::set_permissions(
            LoginKind::Original.file(&loose),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_eq!(
            code(home_in(dir.path(), "loose", None)),
            "agy-account-unavailable"
        );
        let target = install(dir.path(), "real", usable());
        std::os::unix::fs::symlink(&target, dir.path().join("linked")).unwrap();
        assert_eq!(
            code(home_in(dir.path(), "linked", None)),
            "agy-account-unavailable"
        );
    }

    #[test]
    fn the_callers_own_home_is_never_a_binding() {
        let dir = tempfile::tempdir().unwrap();
        let home = install(dir.path(), "self", usable());
        assert_eq!(
            code(home_in(dir.path(), "self", Some(&home))),
            "agy-account-unavailable"
        );
        assert!(home_in(dir.path(), "self", Some(dir.path())).is_ok());
    }

    #[test]
    fn an_unset_root_is_refused() {
        let lock = nils_test_support::GlobalStateLock::new();
        let _unset = nils_test_support::EnvGuard::remove(&lock, ROOT_ENV);
        assert_eq!(code(home_for("first")), "agy-account-root-unset");
    }

    #[test]
    fn a_relative_root_with_a_malformed_nickname_reports_the_nickname() {
        let lock = nils_test_support::GlobalStateLock::new();
        let _relative = nils_test_support::EnvGuard::set(&lock, ROOT_ENV, "relative");
        assert_eq!(code(home_for("../bound")), "agy-account-invalid");
    }

    #[test]
    fn a_usage_read_slower_than_the_other_probes_still_admits_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("agy");
        fs::write(
            &binary,
            r#"#!/bin/sh
[ "$*" = "usage --json" ] || exit 9
sleep 4
printf '%s\n' '{"windows":[{"label":"Weekly","used_percent":20,"remaining_percent":80}]}'
"#,
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let admitted = verify_usage(&binary, dir.path(), dir.path(), None);
        assert_eq!(admitted.map_err(|error| error.code().to_owned()), Ok(()));
    }
}
