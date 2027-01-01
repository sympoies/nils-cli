//! `agy-cli auth save|use|remove|current`, mirroring `codex-cli auth`.

use anyhow::Result;
use nils_common::diag_output;
use nils_common::provider_runtime::accounts::{
    self, AccountOutput, AccountResolution, ConfirmAction, Confirmation,
};
use serde::Serialize;
use serde_json::json;

use crate::store::{self, Login, MatchMode, Profile, ProfileStore, StoreError};

pub const AUTH_SCHEMA_VERSION: &str = "agy-cli.auth.v1";

#[derive(Serialize)]
struct SaveResult {
    auth_file: String,
    target_file: String,
    saved: bool,
    overwritten: bool,
}

#[derive(Serialize)]
struct UseResult {
    target: String,
    matched_secret: Option<String>,
    applied: bool,
    auth_file: String,
}

#[derive(Serialize)]
struct RemoveResult {
    target_file: String,
    removed: bool,
}

#[derive(Serialize)]
struct CurrentResult {
    auth_file: String,
    matched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    match_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
}

fn output(command: &'static str, output_json: bool) -> AccountOutput<'static> {
    AccountOutput {
        schema_version: AUTH_SCHEMA_VERSION,
        command,
        output_json,
    }
}

fn store_fail(out: &AccountOutput, error: StoreError) -> Result<i32> {
    out.fail(error.code, error.message, None, error.exit)
}

fn emit<T: Serialize>(command: &str, result: T) -> Result<()> {
    diag_output::emit_success_result(AUTH_SCHEMA_VERSION, command, result)
}

/// The account email agy reports for the live login, when it reports one.
fn login_email(copy: Option<&Login>) -> Option<String> {
    let isolated = copy
        .filter(|_| cfg!(target_os = "linux"))
        .map(store::isolated_home)
        .transpose()
        .ok()?;
    crate::invoke_in(
        &["login", "--status"],
        crate::DEADLINE,
        isolated.as_ref().map(|tmp| tmp.path()),
    )
    .ok()
    .filter(|output| output.status.success())
    .and_then(|output| crate::parse_signed_in(&crate::combined_text(&output)))
    .map(|(email, _provider)| email)
}

/// Use provider confirmation for changed bytes when protecting a login or
/// when the live login has no retained email for display.
pub fn confirmed_saved_match(
    dir: &std::path::Path,
    live: &Login,
) -> Option<(String, MatchMode, Profile)> {
    store::match_live(dir, live, None).or_else(|| {
        if store::profile_files(dir).is_empty() {
            return None;
        }
        let email = login_email(Some(live))?;
        store::match_live(dir, live, Some(&email))
    })
}

/// Prefer a saved profile even when a named pull matches byte for byte.
pub fn display_match(dir: &std::path::Path, live: &Login) -> Option<(String, MatchMode, Profile)> {
    let saved = match crate::remote::retained_email(live) {
        Some(email) => store::match_live(dir, live, Some(&email)),
        None => confirmed_saved_match(dir, live),
    };
    saved.or_else(|| crate::remote::match_named(dir, live))
}

fn invalid_name(out: &AccountOutput, target: &str, allow_email: bool) -> Option<Result<i32>> {
    let name = accounts::account_name(target);
    let invalid = if allow_email && target.contains('@') {
        accounts::is_invalid_account_target(target)
    } else {
        !accounts::is_valid_account_nickname(name)
    };
    invalid.then(|| {
        out.fail(
            "invalid-secret-name",
            format!("agy-cli: invalid profile name: {target}"),
            Some(json!({ "target": target })),
            accounts::EXIT_USAGE,
        )
    })
}

pub fn save(target: &str, yes: bool, output_json: bool) -> Result<i32> {
    let out = output("auth save", output_json);
    if let Some(result) = invalid_name(&out, target, false) {
        return result;
    }
    let dir = match store::required_secret_dir() {
        Ok(dir) => dir,
        Err(error) => return store_fail(&out, error),
    };
    let live = match store::read_interactive() {
        Ok(Some(live)) => live,
        Ok(None) => {
            return out.fail("login-not-found", "agy-cli: agy is not logged in", None, 1);
        }
        Err(error) => return store_fail(&out, error),
    };
    let target_file = dir.join(accounts::account_file_name(target));
    let overwritten = target_file.exists();
    if overwritten {
        let action = ConfirmAction::Overwrite;
        match accounts::confirm(yes, output_json, "agy-cli: profile exists. overwrite?")? {
            Confirmation::Confirmed => {}
            Confirmation::Required => {
                return out.fail(
                    action.required_error_code(),
                    format!(
                        "agy-cli: {} exists; rerun with --yes to overwrite",
                        target_file.display()
                    ),
                    Some(json!({
                        "target_file": target_file.display().to_string(),
                        "overwritten": false,
                    })),
                    action.required_exit_code(),
                );
            }
            Confirmation::Declined => {
                eprintln!("agy-cli: overwrite declined for {}", target_file.display());
                return Ok(action.declined_exit_code());
            }
        }
    }
    // Lock only after the prompt so a waiting prompt never blocks renewal.
    if let Err(error) = store::create_secret_dir(&dir) {
        return store_fail(&out, error);
    }
    let _writer = match store::writer_lock(&dir) {
        Ok(lock) => lock,
        Err(error) => return store_fail(&out, error),
    };
    if !overwritten && target_file.exists() {
        return out.fail(
            "profile-changed",
            format!(
                "agy-cli: {} appeared during save; retry",
                target_file.display()
            ),
            None,
            1,
        );
    }
    if overwritten && target_file.exists() {
        match store::read_profile(&target_file) {
            Ok(saved) if loses_renewal(&saved.login, &live) => {
                return out.fail(
                    "renewable-profile-protected",
                    "agy-cli: cannot replace a renewable profile with a login that cannot renew",
                    None,
                    1,
                );
            }
            Err(error) if error.code == "profile-read-failed" => return store_fail(&out, error),
            _ => {}
        }
    }
    let label = store::label(live.kind);
    let profile = Profile {
        email: login_email(Some(&live)),
        login: live,
    };
    if let Err(error) = store::write_profile(&target_file, &profile) {
        return store_fail(&out, error);
    }
    if output_json {
        emit(
            "auth save",
            SaveResult {
                auth_file: label,
                target_file: target_file.display().to_string(),
                saved: true,
                overwritten,
            },
        )?;
    } else {
        println!(
            "agy: saved {} to {}{}",
            label,
            target_file.display(),
            if overwritten { " (overwritten)" } else { "" }
        );
    }
    Ok(0)
}

fn loses_renewal(saved: &Login, live: &Login) -> bool {
    saved.can_renew() && !live.can_renew()
}

/// A saved access-only copy cannot restore the caller's ability to renew.
pub(crate) fn is_saved(live: &Login) -> bool {
    store::secret_dir()
        .filter(|dir| dir.is_dir())
        .and_then(|dir| confirmed_saved_match(&dir, live))
        .is_some_and(|(_, _, saved)| !loses_renewal(live, &saved.login))
}

/// An exact match is already saved. Changed bytes need a confirmed identity.
fn sync_back(dir: &std::path::Path, live: &Login, identity: Option<&str>) -> bool {
    match store::match_live(dir, live, identity) {
        Some((_, MatchMode::Exact, _)) => true,
        Some((file, MatchMode::Identity, mut saved)) => {
            // A replica can confirm the identity but cannot renew the saved login.
            if loses_renewal(&saved.login, live) {
                return true;
            }
            saved.login = live.clone();
            store::write_profile(&dir.join(file), &saved).is_ok()
        }
        None => false,
    }
}

pub fn use_profile(target: &str, output_json: bool) -> Result<i32> {
    let out = output("auth use", output_json);
    if let Some(result) = invalid_name(&out, target, true) {
        return result;
    }
    let Some(dir) = store::secret_dir().filter(|dir| dir.is_dir()) else {
        return secret_not_found(&out, target);
    };
    let _writer = match store::writer_lock(&dir) {
        Ok(lock) => lock,
        Err(error) => return store_fail(&out, error),
    };
    let file = match accounts::resolve_account(&ProfileStore(&dir), target) {
        AccountResolution::Exact(file) => file,
        AccountResolution::Ambiguous { candidates } => {
            let message = format!("agy-cli: identifier matches multiple profiles: {target}");
            if !output_json {
                eprintln!("{message}");
                eprintln!("agy-cli: candidates: {}", candidates.join(", "));
                return Ok(accounts::EXIT_UNMATCHED);
            }
            return out.fail(
                "ambiguous-secret",
                message,
                Some(json!({ "target": target, "candidates": candidates })),
                accounts::EXIT_UNMATCHED,
            );
        }
        AccountResolution::NotFound => return secret_not_found(&out, target),
    };
    let mut profile = match store::read_profile(&dir.join(&file)) {
        Ok(profile) => profile,
        Err(error) => return store_fail(&out, error),
    };
    let install = match store::prepare_live(profile.login.kind, None) {
        Ok(install) => install,
        Err(error) => return store_fail(&out, error),
    };
    let previous = install.previous.as_ref();
    let email = previous.and_then(|_| login_email(None));
    let unsaved = previous.is_some_and(|live| !sync_back(&dir, live, email.as_deref()));
    // Sync may have refreshed the target itself.
    if previous.is_some_and(|live| live.kind == profile.login.kind) {
        profile = match store::read_profile(&dir.join(&file)) {
            Ok(profile) => profile,
            Err(error) => return store_fail(&out, error),
        };
    }
    // Keep the previous login restorable, then install the new one.
    if let Some(previous) = previous {
        let kept = Profile {
            email,
            login: previous.clone(),
        };
        if let Err(error) = store::write_profile(&dir.join(store::PREVIOUS_FILE), &kept) {
            return store_fail(&out, error);
        }
    }
    if let Err(error) = install.write(&profile.login) {
        return store_fail(&out, error);
    }
    if unsaved {
        eprintln!(
            "agy-cli: warning: the previous managed login was saved in .previous-login.json."
        );
        if previous.is_some_and(Login::can_renew) {
            eprintln!(
                "Before switching away from a renewed login, run `agy-cli auth save <name> --yes` while it is active."
            );
        }
    }
    if output_json {
        emit(
            "auth use",
            UseResult {
                target: target.to_string(),
                matched_secret: Some(file),
                applied: true,
                auth_file: store::live_label(),
            },
        )?;
    } else {
        println!("agy: applied stored profile to {}", store::live_label());
    }
    Ok(0)
}

fn secret_not_found(out: &AccountOutput, target: &str) -> Result<i32> {
    out.fail(
        "secret-not-found",
        format!("agy-cli: profile not found: {target}"),
        Some(json!({ "target": target })),
        accounts::EXIT_FAILED,
    )
}

pub fn remove(target: &str, yes: bool, output_json: bool) -> Result<i32> {
    let out = output("auth remove", output_json);
    if let Some(result) = invalid_name(&out, target, false) {
        return result;
    }
    let dir = match store::required_secret_dir() {
        Ok(dir) => dir,
        Err(error) => return store_fail(&out, error),
    };
    let target_file = dir.join(accounts::account_file_name(target));
    if !target_file.is_file() {
        return out.fail(
            "secret-file-not-found",
            format!("agy-cli: profile not found: {}", target_file.display()),
            Some(json!({ "target_file": target_file.display().to_string() })),
            1,
        );
    }
    let action = ConfirmAction::Remove;
    match accounts::confirm(yes, output_json, "agy-cli: remove profile?")? {
        Confirmation::Confirmed => {}
        Confirmation::Required => {
            return out.fail(
                action.required_error_code(),
                format!(
                    "agy-cli: {} exists; rerun with --yes to remove",
                    target_file.display()
                ),
                Some(json!({ "target_file": target_file.display().to_string() })),
                action.required_exit_code(),
            );
        }
        Confirmation::Declined => {
            eprintln!("agy-cli: removal declined for {}", target_file.display());
            return Ok(action.declined_exit_code());
        }
    }
    let _writer = match store::writer_lock(&dir) {
        Ok(lock) => lock,
        Err(error) => return store_fail(&out, error),
    };
    if !target_file.is_file() {
        return out.fail(
            "secret-file-not-found",
            format!("agy-cli: profile not found: {}", target_file.display()),
            Some(json!({ "target_file": target_file.display().to_string() })),
            1,
        );
    }
    if std::fs::remove_file(&target_file).is_err() {
        return out.fail(
            "remove-failed",
            format!("agy-cli: failed to remove {}", target_file.display()),
            Some(json!({ "target_file": target_file.display().to_string() })),
            1,
        );
    }
    if output_json {
        emit(
            "auth remove",
            RemoveResult {
                target_file: target_file.display().to_string(),
                removed: true,
            },
        )?;
    } else {
        println!("agy: removed {}", target_file.display());
    }
    Ok(0)
}

pub fn current(output_json: bool) -> Result<i32> {
    let out = output("auth current", output_json);
    let live = match store::read_interactive() {
        Ok(Some(live)) => live,
        Ok(None) => return out.fail("login-not-found", "agy: agy is not logged in", None, 1),
        Err(error) => return store_fail(&out, error),
    };
    let dir = match store::required_secret_dir() {
        Ok(dir) if dir.is_dir() => dir,
        Ok(dir) => {
            return out.fail(
                "secret-dir-not-found",
                format!("agy: {} not found", dir.display()),
                Some(json!({ "secret_dir": dir.display().to_string() })),
                1,
            );
        }
        Err(error) => return store_fail(&out, error),
    };
    let label = store::label(live.kind);
    let Some((name, mode, saved)) = display_match(&dir, &live) else {
        return if output_json {
            out.fail(
                "secret-not-matched",
                format!("{label} does not match any known profile"),
                Some(json!({ "auth_file": label, "matched": false })),
                accounts::EXIT_UNMATCHED,
            )
        } else {
            println!("agy: {label} does not match any known profile");
            Ok(accounts::EXIT_UNMATCHED)
        };
    };
    let named = !name.ends_with(".json");
    let match_mode = match mode {
        MatchMode::Exact => "exact",
        MatchMode::Identity => "identity",
    };
    if output_json {
        emit(
            "auth current",
            CurrentResult {
                auth_file: label,
                matched: true,
                matched_secret: Some(name),
                match_mode: Some(match_mode.to_string()),
                email: if named { None } else { saved.email },
            },
        )?;
    } else if named {
        println!("agy: {label} matches named pull {name}");
    } else if mode == MatchMode::Exact {
        println!("agy: {label} matches a stored profile");
    } else {
        println!("agy: {label} matches a stored profile (identity match; contents differ)");
    }
    Ok(0)
}
