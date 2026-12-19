//! Bind a local agy launch to a saved nickname's access-only environment.
//!
//! `agy-cli auth remote pull --name NAME --into ROOT` installs an isolated
//! HOME at `ROOT/NAME` holding an access-only login. A launch bound to NAME
//! runs with that HOME, so it never touches the caller's own login and never
//! switches accounts. Only exact nicknames resolve; the check never prints
//! token material.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cli::provider_runtime::AgyLaunchArgs;
use crate::{CliError, SessionRecord, runtime_extra_string};

use super::LaunchProfile;

/// Directory holding one isolated HOME per bound nickname.
const ROOT_ENV: &str = "AGENT_SESSION_AGY_ACCOUNT_ROOT";
/// Runtime record field holding the bound nickname.
pub(super) const ACCOUNT_KEY: &str = "agy_account";
const TOKEN_FILE: &str = ".gemini/antigravity-cli/antigravity-oauth-token";

/// What one agy launch needs: its permission profile and optional account.
pub(crate) struct Launch {
    pub(super) profile: Option<LaunchProfile>,
    pub(super) account: Option<String>,
}

impl Launch {
    pub(crate) fn of(args: &AgyLaunchArgs) -> Self {
        Self {
            profile: args.agy_profile,
            account: args.agy_account.clone(),
        }
    }

    /// A relaunch keeps the nickname its record was bound to.
    pub(super) fn recorded(record: &SessionRecord, profile: LaunchProfile) -> Self {
        Self {
            profile: Some(profile),
            account: runtime_extra_string(record, ACCOUNT_KEY).map(str::to_string),
        }
    }
}

/// The nickname an agy session was launched under, if any.
pub(crate) fn bound(record: &SessionRecord) -> Option<&str> {
    runtime_extra_string(record, ACCOUNT_KEY)
}

/// `--agy-account` belongs to a direct local agy start.
pub(super) fn admit(args: &crate::cli::StartArgs) -> Result<(), CliError> {
    let AgyLaunchArgs { agy_account, .. } = &args.agy;
    if agy_account.is_some()
        && (args.agent != crate::AgentKind::Agy
            || args.via_console
            || args.console_operation.reconcile
            || args.agent_profile.is_some())
    {
        return Err(CliError::usage(
            "agy-account-unsupported",
            "--agy-account requires a direct local agy start",
            None,
        ));
    }
    Ok(())
}

fn refuse(code: &'static str, message: &'static str) -> CliError {
    CliError::data(code, message, None)
}

/// The isolated HOME for `nickname` under the configured root.
pub(super) fn home_for(nickname: &str) -> Result<PathBuf, CliError> {
    let root = crate::non_empty_env(ROOT_ENV).ok_or_else(|| {
        refuse(
            "agy-account-root-unset",
            "AGENT_SESSION_AGY_ACCOUNT_ROOT is not configured",
        )
    })?;
    home_in(
        Path::new(&root),
        nickname,
        nils_common::fs::home_dir().as_deref(),
    )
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
    if !root.is_absolute() {
        return Err(refuse(
            "agy-account-root-invalid",
            "AGENT_SESSION_AGY_ACCOUNT_ROOT must be an absolute path",
        ));
    }
    let home = root.join(nickname);
    let is_real_dir = fs::symlink_metadata(&home).is_ok_and(|m| m.is_dir());
    let real = home.canonicalize().map_err(|_| unusable())?;
    if !is_real_dir || caller_home.and_then(|h| h.canonicalize().ok()) == Some(real) {
        return Err(unusable());
    }
    let token = home.join(TOKEN_FILE);
    let metadata = fs::symlink_metadata(&token).map_err(|_| unusable())?;
    // SAFETY: geteuid has no preconditions.
    let user = unsafe { libc::geteuid() };
    if !metadata.is_file() || metadata.mode() & 0o077 != 0 || metadata.uid() != user {
        return Err(unusable());
    }
    let value: Value = serde_json::from_slice(&fs::read(&token).map_err(|_| unusable())?)
        .map_err(|_| unusable())?;
    let token = &value["token"];
    let has = |key: &str| token[key].as_str().is_some_and(|s| !s.is_empty());
    let unexpired = token["expiry"]
        .as_str()
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        .is_some_and(|expiry| expiry > jiff::Timestamp::now());
    // A refresh token would let the isolated launch renew and diverge from
    // the authority, so only an access-only login is admitted.
    if !has("access_token")
        || token.get("refresh_token").is_some_and(|v| !v.is_null())
        || !unexpired
    {
        return Err(unusable());
    }
    Ok(home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn install(root: &Path, name: &str, token: Value) -> PathBuf {
        let home = root.join(name);
        let file = home.join(TOKEN_FILE);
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
        fs::set_permissions(loose.join(TOKEN_FILE), fs::Permissions::from_mode(0o644)).unwrap();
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

    fn start(extra: &[&str]) -> crate::cli::StartArgs {
        use clap::Parser;
        let mut argv = vec!["agent-session", "start"];
        argv.extend_from_slice(extra);
        let crate::cli::Command::Start(args) =
            crate::cli::Cli::try_parse_from(argv).unwrap().command
        else {
            panic!("expected start command");
        };
        *args
    }

    #[test]
    fn the_flag_belongs_to_a_direct_local_agy_start() {
        assert!(admit(&start(&["--agent", "agy", "--agy-account", "first"])).is_ok());
        assert!(admit(&start(&["--agent", "agy"])).is_ok());
        for argv in [
            vec!["--agent", "codex", "--agy-account", "first"],
            vec!["--agent", "agy", "--agy-account", "first", "--via-console"],
        ] {
            assert_eq!(
                admit(&start(&argv)).unwrap_err().code(),
                "agy-account-unsupported",
                "{argv:?}"
            );
        }
    }

    #[test]
    fn a_relaunch_keeps_the_recorded_nickname() {
        let record: SessionRecord = serde_json::from_value(json!({
            "schema_version": "agent-session.session.v1",
            "id": "agy-fixture", "agent": "agy", "mode": "interactive", "cwd": "/",
            "tmux_session": "hs-agy-fixture",
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
            "runtime": {
                "kind": "tmux", "tmux_session": "hs-agy-fixture", "launch_id": "l",
                "generation": 1, "started_at": "2026-01-01T00:00:00Z",
                "agy_account": "first"
            }
        }))
        .unwrap();
        let launch = Launch::recorded(&record, LaunchProfile::Restricted);
        assert_eq!(launch.account.as_deref(), Some("first"));
        assert_eq!(bound(&record), Some("first"));
    }
}
