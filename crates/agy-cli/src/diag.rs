//! `diag rate-limits --all`: usage for every saved profile and the live login.
//!
//! A profile that is not the live login is read from a private temporary HOME
//! that holds a copy of its login, so no stored login is ever written. The copy
//! lives inside `AGY_SECRET_DIR` (0700, dot-prefixed) and is removed before the
//! command returns. Results carry fixed messages only: no token, email, path or
//! provider text.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nils_common::cli_contract::OutputFormat;
use nils_common::fs as shared_fs;
use nils_common::provider_usage::ProviderUsageReason;
use nils_common::rate_limits::driver::collect_async_items;
use nils_common::rate_limits::schema::{RateLimitResult, TargetIdentity};
use serde_json::{Value, json};

use crate::store;

const SCHEMA: &str = "agy-cli.diag.rate-limits.v1";
const JOBS: usize = 16;
const PROFILE_SUFFIX: &str = ".json";

type Failure = (&'static str, &'static str, i32);

pub fn run_all(format: OutputFormat) -> i32 {
    // Reads that wait for a free job share the limit with the reads before them.
    let started = Instant::now();
    let dir = store::secret_dir();
    let files = dir.as_deref().map(store::profile_files).unwrap_or_default();
    let names: Vec<String> = files.iter().map(|file| profile_name(file)).collect();
    let live = store::read_live().ok().flatten();
    let current = match (&dir, &live, files.is_empty()) {
        (Some(dir), Some(live), false) => crate::account::profile_name_for(dir, live),
        _ => None,
    };
    let active =
        (current.is_none() && (live.is_some() || files.is_empty())).then(|| active_name(&names));

    let mut targets: Vec<PathBuf> = files
        .iter()
        .map(|file| dir.as_deref().unwrap_or(Path::new("")).join(file))
        .collect();
    targets.extend(active.iter().map(PathBuf::from));
    let mut items = collect_async_items(&targets, JOBS, None, |path, key| {
        read_target(
            dir.as_deref(),
            &path,
            &key,
            active.as_deref(),
            current.as_deref(),
            crate::USAGE_DEADLINE.saturating_sub(started.elapsed()),
        )
    });

    let keys = files.iter().chain(active.iter());
    let results: Vec<Value> = keys.filter_map(|key| items.remove(key)).collect();
    let ok = results.iter().all(|result| result["ok"] == true);
    if format.is_json() {
        let envelope = json!({
            "schema_version": SCHEMA,
            "command": "diag rate-limits",
            "mode": "all",
            "ok": ok,
            "results": results,
        });
        println!("{envelope}");
    } else {
        for result in &results {
            println!("{}", text_line(result));
        }
    }
    i32::from(!ok)
}

fn profile_name(file: &str) -> String {
    file.strip_suffix(PROFILE_SUFFIX)
        .unwrap_or(file)
        .to_string()
}

/// `active`, or `active-login` and `active-login-N` when a profile uses the name.
fn active_name(profile_names: &[String]) -> String {
    let taken = |name: &str| profile_names.iter().any(|existing| existing == name);
    if !taken("active") {
        return "active".into();
    }
    if !taken("active-login") {
        return "active-login".into();
    }
    (2..)
        .map(|n| format!("active-login-{n}"))
        .find(|name| !taken(name))
        .expect("an unused name exists")
}

fn read_target(
    dir: Option<&Path>,
    path: &Path,
    key: &str,
    active: Option<&str>,
    current: Option<&str>,
    deadline: Duration,
) -> Value {
    let is_active = active == Some(key);
    let name = if is_active {
        key.to_string()
    } else {
        profile_name(key)
    };
    let target_file = if is_active {
        String::new()
    } else {
        key.to_string()
    };
    let is_current = !is_active && current == Some(name.as_str());
    let usage = if is_active || is_current {
        crate::usage_with(None, deadline)
    } else {
        dir.ok_or(("provider-failed", "could not read the saved profile", 1))
            .and_then(|dir| usage_from_copy(dir, path, deadline))
    };
    finish(name, target_file, is_current, usage)
}

/// Usage for the profile at `path`, read from a throwaway HOME holding its login.
fn usage_from_copy(dir: &Path, path: &Path, deadline: Duration) -> Result<Value, Failure> {
    let failed: Failure = ("provider-failed", "could not read the saved profile", 1);
    let profile = store::read_profile(path).map_err(|_| failed)?;
    let tmp = tempfile::Builder::new()
        .prefix(".usage-")
        .tempdir_in(dir)
        .map_err(|_| failed)?;
    let token = store::token_file_in(tmp.path());
    let token_dir = token.parent().expect("token file has a parent");
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
        .recursive(true)
        .create(token_dir)
        .map_err(|_| failed)?;
    shared_fs::write_atomic(&token, &profile.login.payload, shared_fs::SECRET_FILE_MODE)
        .map_err(|_| failed)?;
    crate::usage_with(Some(tmp.path()), deadline)
}

fn finish(
    name: String,
    target_file: String,
    current: bool,
    usage: Result<Value, Failure>,
) -> Value {
    let identity = TargetIdentity {
        provider: "agy".into(),
        name,
        target_file,
    };
    match usage {
        Ok(mut value) => {
            value["name"] = json!(identity.name);
            value["target_file"] = json!(identity.target_file);
            if let Some(map) = value.as_object_mut() {
                map.remove("raw_usage");
                map.remove("unknown_windows");
                if current {
                    map.insert("current".into(), json!(true));
                }
            }
            value
        }
        Err((code, message, _)) => {
            let reason = match code {
                "logged-out" => ProviderUsageReason::AuthRequired,
                "upstream-timeout" => ProviderUsageReason::Timeout,
                _ => ProviderUsageReason::ServiceUnavailable,
            };
            let result = RateLimitResult::error(
                identity,
                "agy",
                code,
                message.to_string(),
                None,
                Some(reason),
            );
            serde_json::to_value(result).expect("result serializes")
        }
    }
}

fn text_line(result: &Value) -> String {
    let name = result["name"].as_str().unwrap_or("");
    let marker = if result["current"] == true { " *" } else { "" };
    if result["ok"] != true {
        let code = result["error"]["code"].as_str().unwrap_or("error");
        return format!("{name}: {code}");
    }
    let percent = |label: &str| {
        result["windows"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|window| window["label"] == label)
            .map_or("-".to_string(), |window| {
                format!("{}%", window["remaining_percent"])
            })
    };
    format!(
        "{name}{marker}: 5h:{} W:{}",
        percent("5h"),
        percent("Weekly")
    )
}
