//! Named pulls and exact saved nickname operations. Exports never consult the live login.
use super::{AgyRemote, REFRESH_DEADLINE, remaining_seconds, sanitize, usable};
use crate::store::{self, Login, MatchMode, Profile};
use nils_common::diag_output;
use nils_common::provider_runtime::{
    accounts::{self, AccountOutput},
    remote::{self, RemoteSelector},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

type Checked<T> = Result<T, &'static str>;

fn valid(name: &str) -> bool {
    accounts::is_valid_account_nickname(name) && !name.ends_with(".json")
}

fn pull_email(value: &Value) -> Option<&str> {
    value["id_token_email"]
        .as_str()
        .filter(|email| email.contains('@') && !email.contains(char::is_whitespace))
}

/// Local identity for display only. A switch still requires provider confirmation.
pub fn retained_email(live: &Login) -> Option<String> {
    let value: Value = serde_json::from_slice(&live.payload).ok()?;
    pull_email(&value).map(str::to_owned)
}

/// Read only the selected login in a named pull. Check every directory
/// before read_in inspects the session marker and the regular token file.
fn read_pull(home: &Path) -> Option<Profile> {
    let directory = nils_common::provider_runtime::agy::directory(home);
    for path in [home, directory.parent()?, &directory] {
        if !path.symlink_metadata().ok()?.is_dir() {
            return None;
        }
    }
    let login = store::read_in(home).ok()??;
    let value = parse(&login).ok()?;
    if remaining_seconds(&value)? <= 0 || value["token"].get("refresh_token").is_some() {
        return None;
    }
    Some(Profile {
        login,
        email: pull_email(&value).map(str::to_owned),
    })
}

/// Named copies are display hints only. They cannot protect a login during a switch.
pub fn match_named(dir: &Path, live: &Login) -> Option<(String, MatchMode, Profile)> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| valid(name))
        .collect();
    names.sort();
    let profiles = names.into_iter().filter_map(|name| {
        let profile = read_pull(&dir.join(&name))?;
        Some((name, profile))
    });
    let value = parse(live).ok()?;
    store::match_profiles(profiles, live, pull_email(&value))
}

fn profile_path(name: &str) -> Checked<PathBuf> {
    if !valid(name) {
        return Err("invalid saved nickname");
    }
    let dir = store::required_secret_dir().map_err(|_| "no profile directory")?;
    let file = format!("{name}.json");
    if !store::profile_files(&dir).contains(&file) {
        return Err("saved nickname not found");
    }
    Ok(dir.join(file))
}

fn isolated_home(login: &Login) -> Checked<tempfile::TempDir> {
    store::isolated_home(login).map_err(|_| "cannot copy login")
}

fn parse(login: &Login) -> Checked<Value> {
    let value: Value =
        serde_json::from_slice(&login.payload).map_err(|_| "unsupported-login-format")?;
    if !usable(&value) {
        return Err("unsupported-login-format");
    }
    Ok(value)
}

pub(super) fn export(name: &str, margin: i64) -> Checked<Value> {
    let path = profile_path(name)?;
    let _writer = store::writer_lock(path.parent().expect("profile directory"))
        .map_err(|_| "cannot lock profiles")?;
    let mut profile = store::read_profile(&path).map_err(|error| error.code)?;
    let original = parse(&profile.login)?;
    let due = |value: &Value| remaining_seconds(value).is_none_or(|s| s < margin.max(1));
    let mut access = if due(&original) {
        let failed = "saved login renewal failed";
        let home = isolated_home(&profile.login)?;
        let output = crate::invoke_in(&["usage", "--json"], REFRESH_DEADLINE, Some(home.path()))
            .map_err(|_| failed)?;
        if !output.status.success() {
            return Err(failed);
        }
        let renewed = store::read_in(home.path())
            .map_err(|_| failed)?
            .ok_or(failed)?;
        if renewed.kind != profile.login.kind {
            return Err(failed);
        }
        let value = parse(&renewed)?;
        if due(&value)
            || original.get("id_token_email") != value.get("id_token_email")
            || original.get("unified") != value.get("unified")
            || !value["token"]["refresh_token"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            || !store::read_profile(&path).is_ok_and(|current| {
                current.login == profile.login && current.email == profile.email
            })
        {
            return Err(failed);
        }
        profile.login = renewed;
        store::write_profile(&path, &profile).map_err(|_| "cannot persist renewal")?;
        sanitize(value)
    } else {
        sanitize(original)
    };
    store::tag(&mut access, profile.login.kind);
    access["name"] = json!(name);
    Ok(access)
}

fn exhausted(name: &str) -> Checked<bool> {
    let profile = store::read_profile(&profile_path(name)?).map_err(|_| "cannot read profile")?;
    let access = sanitize(parse(&profile.login)?);
    if remaining_seconds(&access).is_none_or(|s| s <= 0) {
        return Err("saved login expired");
    }
    let home = isolated_home(&Login {
        kind: profile.login.kind,
        payload: serde_json::to_vec(&access).expect("JSON value"),
    })?;
    let usage = crate::usage_with(Some(home.path()), crate::USAGE_DEADLINE)
        .map_err(|_| "usage unavailable")?;
    let windows = usage["windows"].as_array().ok_or("no usage windows")?;
    if windows.is_empty() || usage["unknown_windows"] != 0 {
        return Err("incomplete usage");
    }
    Ok(windows.iter().any(|w| w["remaining_percent"] == 0))
}

pub fn probe(name: &str, json: bool) -> anyhow::Result<i32> {
    let out = AccountOutput {
        schema_version: "agy-cli.diag.named-rate-limits.v1",
        command: "diag rate-limits",
        output_json: json,
    };
    let exhausted = match exhausted(name) {
        Ok(value) => value,
        Err(message) => return out.fail("named-usage-unavailable", message, None, 1),
    };
    if json {
        diag_output::emit_success_result(
            out.schema_version,
            out.command,
            json!({"name":name,"exhausted":exhausted}),
        )?;
    } else {
        println!("{name} exhausted={exhausted}");
    }
    Ok(0)
}

fn destination(root: &Path, name: &str) -> Checked<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let failed = "invalid isolated profile directory";
    let home = root.join(name);
    let directory = nils_common::provider_runtime::agy::directory(&home);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(root)
        .map_err(|_| failed)?;
    for dir in [
        &home,
        directory.parent().expect("provider root"),
        &directory,
    ] {
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => (),
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    && dir.symlink_metadata().is_ok_and(|m| m.is_dir()) => {}
            Err(_) => return Err(failed),
        }
        if dir == home
            && Some(home.canonicalize().map_err(|_| failed)?)
                == nils_common::fs::home_dir().and_then(|p| p.canonicalize().ok())
        {
            return Err(failed);
        }
    }
    Ok(home)
}

pub(super) fn pull(out: &AccountOutput, ssh: &str, name: &str, dir: &Path) -> anyhow::Result<i32> {
    if !valid(name) || dir.as_os_str().is_empty() {
        return out.fail(
            "invalid-target",
            "invalid named destination",
            None,
            accounts::EXIT_USAGE,
        );
    }
    let selector = RemoteSelector::Name(name.into());
    let export = match remote::fetch_access_only(&AgyRemote, ssh, &selector, false) {
        Ok(export) => export,
        Err(e) => return out.fail(e.code, e.message, e.details, e.exit_code),
    };
    let home = match destination(dir, name) {
        Ok(path) => path,
        Err(message) => return out.fail("invalid-target", message, None, 1),
    };
    let expires_at = export.value["token"]["expiry"].clone();
    let login = super::imported(export.value)?;
    if let Err(e) = store::install(&home, &login) {
        return out.fail(e.code, e.message, None, e.exit);
    }
    if out.output_json {
        diag_output::emit_success_result(
            out.schema_version,
            out.command,
            json!({
                "ssh":ssh,"name":name,"auth_file":login.kind.file(&home),"expires_at":expires_at,"has_refresh_token":false
            }),
        )?;
    } else {
        println!("agy-remote-pull: installed access-only profile {name}");
    }
    Ok(0)
}
