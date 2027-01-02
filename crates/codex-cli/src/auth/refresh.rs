use anyhow::Result;
use chrono::Utc;
use nils_common::fs;
use nils_common::provider_runtime::persistence::CredentialLocks;
#[cfg(not(test))]
use reqwest::blocking::Client;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::time::Duration;

use crate::auth::output::{self, AuthRefreshResult};
use crate::auth::remote;
use crate::json;
use crate::paths;

#[derive(Copy, Clone, Eq, PartialEq)]
pub(super) enum RefreshOutputMode {
    Text,
    Json,
    Silent,
}

pub fn run(args: &[String]) -> Result<i32> {
    run_with_mode(args, RefreshOutputMode::Text, None, false)
}

pub fn run_with_json(args: &[String], discard_unsaved: bool, output_json: bool) -> Result<i32> {
    let mode = if output_json {
        RefreshOutputMode::Json
    } else {
        RefreshOutputMode::Text
    };
    run_with_mode(args, mode, None, discard_unsaved)
}

pub fn run_silent(args: &[String]) -> Result<i32> {
    run_with_mode(args, RefreshOutputMode::Silent, None, false)
}

pub(crate) fn after_unauthorized(args: &[String], silent: bool, rejected: &str) -> Result<i32> {
    let mode = if silent {
        RefreshOutputMode::Silent
    } else {
        RefreshOutputMode::Text
    };
    run_with_mode(args, mode, Some(rejected), false)
}

fn failure(mode: RefreshOutputMode, code: &str, message: String, exit: i32) -> Result<i32> {
    if mode == RefreshOutputMode::Silent {
        return Ok(exit);
    }
    output::account_output("auth refresh", mode == RefreshOutputMode::Json).fail(
        code,
        format!("codex-refresh: {message}"),
        None,
        exit,
    )
}

fn run_with_mode(
    args: &[String],
    output_mode: RefreshOutputMode,
    rejected: Option<&str>,
    discard_unsaved: bool,
) -> Result<i32> {
    let output_json = output_mode == RefreshOutputMode::Json;
    let output_text = output_mode == RefreshOutputMode::Text;

    let target_file = match resolve_target(args, output_json)? {
        Some(path) => path,
        None => return Ok(64),
    };

    if args.is_empty() {
        match remote::configured_pull_for_target_from_env(&target_file) {
            Ok(Some(config)) => {
                return run_remote_refresh(&target_file, &config, output_mode, discard_unsaved);
            }
            Ok(None) => {}
            Err(err) => {
                if output_json {
                    output::emit_error("auth refresh", err.code, err.message, Some(err.details))?;
                } else if output_text {
                    eprintln!("{}", err.message);
                }
                return Ok(64);
            }
        }
    }

    if discard_unsaved {
        return failure(
            output_mode,
            "invalid-usage",
            "--discard-unsaved requires a configured remote refresh".into(),
            64,
        );
    }
    if !target_file.is_file() {
        if output_json {
            output::emit_error(
                "auth refresh",
                "target-not-found",
                format!("codex-refresh: {} not found", target_file.display()),
                Some(serde_json::json!({
                    "target_file": target_file.display().to_string(),
                })),
            )?;
        } else if output_text {
            eprintln!("codex-refresh: {} not found", target_file.display());
        }
        return Ok(1);
    }

    let locks = match super::writer::account(&target_file, None, true) {
        Ok(locks) => locks,
        Err(err) => return failure(output_mode, "lock-failed", format!("{err:#}"), 1),
    };
    let timestamp = paths::resolve_secret_timestamp_path(&target_file);
    local(
        target_file,
        timestamp.as_deref(),
        output_mode,
        rejected,
        &locks,
        None,
    )
}

pub(super) fn local(
    target_file: PathBuf,
    timestamp: Option<&Path>,
    output_mode: RefreshOutputMode,
    rejected: Option<&str>,
    locks: &CredentialLocks,
    auto_refusals: Option<&mut Vec<output::AuthSyncRefusal>>,
) -> Result<i32> {
    let output_json = output_mode == RefreshOutputMode::Json;
    let output_text = output_mode == RefreshOutputMode::Text;
    let value = match json::read_json(&target_file) {
        Ok(value) => value,
        Err(_) => {
            if output_json {
                output::emit_error(
                    "auth refresh",
                    "refresh-token-read-failed",
                    format!(
                        "codex-refresh: failed to read refresh token from {}",
                        target_file.display()
                    ),
                    Some(serde_json::json!({
                        "target_file": target_file.display().to_string(),
                    })),
                )?;
            } else if output_text {
                eprintln!(
                    "codex-refresh: failed to read refresh token from {}",
                    target_file.display()
                );
            }
            return Ok(2);
        }
    };

    if let Some(rejected) = rejected
        && json::string_at(&value, &["tokens", "access_token"])
            .or_else(|| json::string_at(&value, &["access_token"]))
            .as_deref()
            != Some(rejected)
    {
        return Ok(0);
    }
    let refresh_token = refresh_token_from_json(&value);
    let refresh_token = match refresh_token {
        Some(token) => token,
        None => {
            if output_json {
                output::emit_error(
                    "auth refresh",
                    "refresh-token-missing",
                    format!(
                        "codex-refresh: failed to read refresh token from {}",
                        target_file.display()
                    ),
                    Some(serde_json::json!({
                        "target_file": target_file.display().to_string(),
                    })),
                )?;
            } else if output_text {
                eprintln!(
                    "codex-refresh: failed to read refresh token from {}",
                    target_file.display()
                );
            }
            return Ok(2);
        }
    };

    let response = exchange(&refresh_token);
    let (status, body) = match response {
        Ok(resp) => resp,
        Err(_) => {
            if output_json {
                output::emit_error(
                    "auth refresh",
                    "token-endpoint-request-failed",
                    format!(
                        "codex-refresh: token endpoint request failed for {}",
                        target_file.display()
                    ),
                    Some(serde_json::json!({
                        "target_file": target_file.display().to_string(),
                    })),
                )?;
            } else if output_text {
                eprintln!(
                    "codex-refresh: token endpoint request failed for {}",
                    target_file.display()
                );
            }
            return Ok(3);
        }
    };

    if status.as_u16() != 200 {
        let summary = error_summary(&body);
        if output_json {
            output::emit_error(
                "auth refresh",
                "token-endpoint-failed",
                format!(
                    "codex-refresh: token endpoint failed (HTTP {}) for {}",
                    status.as_u16(),
                    target_file.display()
                ),
                Some(serde_json::json!({
                    "http_status": status.as_u16(),
                    "target_file": target_file.display().to_string(),
                    "summary": summary,
                })),
            )?;
        } else if output_text {
            if let Some(summary) = summary {
                eprintln!(
                    "codex-refresh: token endpoint failed (HTTP {}) for {}: {}",
                    status.as_u16(),
                    target_file.display(),
                    summary
                );
            } else {
                eprintln!(
                    "codex-refresh: token endpoint failed (HTTP {}) for {}",
                    status.as_u16(),
                    target_file.display()
                );
            }
        }
        return Ok(3);
    }

    let response_json: Value = match serde_json::from_str::<Value>(&body) {
        Ok(value)
            if value.is_object()
                && ["access_token", "refresh_token"]
                    .iter()
                    .any(|key| value[*key].as_str().is_some_and(|s| !s.trim().is_empty())) =>
        {
            value
        }
        _ => {
            if output_json {
                output::emit_error(
                    "auth refresh",
                    "token-endpoint-invalid-json",
                    "codex-refresh: token endpoint returned invalid JSON",
                    None,
                )?;
            } else if output_text {
                eprintln!("codex-refresh: token endpoint returned invalid JSON");
            }
            return Ok(4);
        }
    };

    // A nonparticipating writer may have replaced the file during HTTP.
    // Preserve unrelated updates but never apply a response to another login.
    let fresh = json::read_json(&target_file).ok().filter(|current| {
        locks.contains(&target_file)
            && crate::runtime::auth::identity_key_from_auth_json(current)
                == crate::runtime::auth::identity_key_from_auth_json(&value)
            && current["tokens"]["account_id"] == value["tokens"]["account_id"]
            && current["account_id"] == value["account_id"]
            && refresh_token_from_json(current).as_ref() == Some(&refresh_token)
    });
    let Some(fresh) = fresh else {
        return failure(
            output_mode,
            "credential-changed",
            "login changed during refresh".into(),
            5,
        );
    };
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let merged = match merge_tokens(&fresh, &response_json, &now_iso) {
        Ok(value) => value,
        Err(_) => {
            if output_json {
                output::emit_error(
                    "auth refresh",
                    "merge-failed",
                    "codex-refresh: failed to merge refreshed tokens",
                    None,
                )?;
            } else if output_text {
                eprintln!("codex-refresh: failed to merge refreshed tokens");
            }
            return Ok(5);
        }
    };

    let output = serde_json::to_vec(&merged)?;
    if let Err(err) = fs::write_atomic(&target_file, &output, fs::SECRET_FILE_MODE) {
        return failure(
            output_mode,
            "write-failed",
            format!("failed to save refreshed login: {err}"),
            5,
        );
    }
    if let Some(timestamp_path) = timestamp
        && let Err(err) = fs::write_timestamp(timestamp_path, Some(&now_iso))
    {
        return failure(
            output_mode,
            "timestamp-failed",
            format!("login saved but timestamp update failed: {err}"),
            6,
        );
    }

    let synced = is_auth_file(&target_file);
    let refused = if synced {
        match super::sync::locked(&target_file, locks) {
            Ok(result) => super::sync::refusals(&result, output_text),
            Err(err) => {
                return failure(
                    output_mode,
                    "sync-failed",
                    format!("login saved but sync failed: {err}"),
                    6,
                );
            }
        }
    } else {
        Vec::new()
    };

    if let Some(all) = auto_refusals {
        all.extend(refused);
    } else if output_json {
        output::emit_result(
            "auth refresh",
            AuthRefreshResult {
                target_file: target_file.display().to_string(),
                refused,
                refreshed: true,
                synced,
                refreshed_at: Some(now_iso),
                archived_files: Vec::new(),
                remote_sync: None,
                remote_ssh: None,
                remote_name: None,
                remote_refresh_attempted: None,
                remote_refresh_fallback: None,
                remote_refresh_error_code: None,
            },
        )?;
    } else if output_text {
        println!("codex: refreshed {} at {}", target_file.display(), now_iso);
    }
    Ok(0)
}

#[cfg(test)]
use writer_tests::exchange;

#[cfg(not(test))]
fn exchange(refresh_token: &str) -> std::result::Result<(reqwest::StatusCode, String), ()> {
    let client_id = std::env::var("CODEX_OAUTH_CLIENT_ID")
        .unwrap_or_else(|_| "app_EMoamEEZ73f0CkXaXp7hrann".to_string());

    let connect_timeout = env_timeout("CODEX_REFRESH_AUTH_CURL_CONNECT_TIMEOUT_SECONDS", 2);
    let max_time = env_timeout("CODEX_REFRESH_AUTH_CURL_MAX_TIME_SECONDS", 8);

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(connect_timeout))
        .timeout(Duration::from_secs(max_time))
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ())?;

    client
        .post("https://auth.openai.com/oauth/token")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id.as_str()),
            ("refresh_token", refresh_token),
        ])
        .send()
        .and_then(|response| {
            let status = response.status();
            response.text().map(|body| (status, body))
        })
        .map_err(|_| ())
}

fn run_remote_refresh(
    target_file: &Path,
    config: &remote::ConfiguredRemotePull,
    output_mode: RefreshOutputMode,
    discard_unsaved: bool,
) -> Result<i32> {
    let output_json = output_mode == RefreshOutputMode::Json;
    let output_text = output_mode == RefreshOutputMode::Text;

    let pull = match remote::pull_access_only_to_active(
        &config.ssh,
        &config.name,
        config.refresh,
        discard_unsaved,
    ) {
        Ok(result) => result,
        Err(err) => {
            let exit_code = err.exit_code;
            if output_json {
                let mut details = err.details.unwrap_or_else(|| serde_json::json!({}));
                if let Some(object) = details.as_object_mut() {
                    object.insert("remote_sync".to_string(), serde_json::Value::Bool(true));
                }
                output::emit_error("auth refresh", err.code, err.message, Some(details))?;
            } else if output_text {
                eprintln!("codex-refresh: remote sync failed: {}", err.message);
            }
            return Ok(exit_code);
        }
    };

    if output_json {
        output::emit_result(
            "auth refresh",
            AuthRefreshResult {
                target_file: pull.auth_file,
                refused: Vec::new(),
                refreshed: true,
                synced: false,
                refreshed_at: pull.refreshed_at,
                archived_files: pull.archived_files,
                remote_sync: Some(true),
                remote_ssh: Some(config.ssh.clone()),
                remote_name: Some(config.name.clone()),
                remote_refresh_attempted: pull.remote_refresh_attempted,
                remote_refresh_fallback: pull.remote_refresh_fallback,
                remote_refresh_error_code: pull.remote_refresh_error_code,
            },
        )?;
    } else if output_text {
        println!(
            "codex-refresh: remote-refreshed {} from {}/{}",
            target_file.display(),
            config.ssh,
            config.name
        );
    }

    Ok(0)
}

fn resolve_target(args: &[String], output_json: bool) -> Result<Option<PathBuf>> {
    if args.is_empty() {
        return Ok(Some(
            paths::resolve_auth_file().unwrap_or_else(|| PathBuf::from("auth.json")),
        ));
    }

    let secret_name = &args[0];
    if secret_name.is_empty() || secret_name.contains('/') || secret_name.contains("..") {
        if output_json {
            output::emit_error(
                "auth refresh",
                "invalid-secret-file-name",
                "codex-refresh: invalid secret file name".to_string(),
                None,
            )?;
        } else {
            eprintln!("codex-refresh: invalid secret file name");
        }
        return Ok(None);
    }

    let secret_dir = paths::resolve_secret_dir().unwrap_or_default();
    Ok(Some(secret_dir.join(secret_name)))
}

pub(super) fn refresh_token_from_json(value: &Value) -> Option<String> {
    real_refresh_token_at(value, &["tokens", "refresh_token"])
        .or_else(|| real_refresh_token_at(value, &["refresh_token"]))
}

fn real_refresh_token_at(value: &Value, path: &[&str]) -> Option<String> {
    json::string_at(value, path)
        .filter(|value| crate::runtime::auth::is_real_refresh_token(value.trim()))
}

fn merge_tokens(base: &Value, refresh: &Value, now_iso: &str) -> Result<Value> {
    let mut root = base.as_object().cloned().unwrap_or_else(Map::new);
    let mut tokens = root
        .get("tokens")
        .and_then(|value| value.as_object())
        .cloned()
        .unwrap_or_else(Map::new);

    if let Some(refresh_obj) = refresh.as_object() {
        for (key, value) in refresh_obj {
            tokens.insert(key.clone(), value.clone());
        }
    } else {
        return Err(anyhow::anyhow!("refresh payload is not object"));
    }

    root.insert("tokens".to_string(), Value::Object(tokens));
    root.insert(
        "last_refresh".to_string(),
        Value::String(now_iso.to_string()),
    );
    Ok(Value::Object(root))
}

fn error_summary(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let mut parts = Vec::new();

    if let Some(error) = value.get("error") {
        if error.is_object() {
            if let Some(code) = error.get("code").and_then(|v| v.as_str())
                && !code.is_empty()
            {
                parts.push(code.to_string());
            }
            if let Some(message) = error.get("message").and_then(|v| v.as_str())
                && !message.is_empty()
            {
                parts.push(message.to_string());
            }
        } else if let Some(error_str) = error.as_str()
            && !error_str.is_empty()
        {
            parts.push(error_str.to_string());
        }
    }

    if let Some(desc) = value.get("error_description").and_then(|v| v.as_str())
        && !desc.is_empty()
    {
        parts.push(desc.to_string());
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(": "))
    }
}

fn env_timeout(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(default)
}

#[cfg(test)]
fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("auth.json")
        .to_string()
}

fn is_auth_file(target: &Path) -> bool {
    if let Some(auth_file) = paths::resolve_auth_file()
        && auth_file == target
    {
        return true;
    }
    false
}

#[cfg(test)]
mod writer_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    struct EnvVarGuard {
        key: String,
        previous: Option<std::ffi::OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &str, value: &str) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: tests mutate process env only in scoped guard usage.
            unsafe { std::env::set_var(key, value) };
            Self {
                key: key.to_string(),
                previous,
            }
        }

        fn remove(key: &str) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: tests mutate process env only in scoped guard usage.
            unsafe { std::env::remove_var(key) };
            Self {
                key: key.to_string(),
                previous,
            }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            if let Some(previous) = self.previous.take() {
                // SAFETY: tests restore process env only in scoped guard usage.
                unsafe { std::env::set_var(&self.key, previous) };
            } else {
                // SAFETY: tests restore process env only in scoped guard usage.
                unsafe { std::env::remove_var(&self.key) };
            }
        }
    }

    #[test]
    fn auth_refresh_error_summary() {
        let body = r#"{"error":{"code":"invalid_grant","message":"Bad token"}}"#;
        let summary = error_summary(body).expect("summary");
        assert_eq!(summary, "invalid_grant: Bad token");
    }

    #[test]
    fn auth_refresh_merge_tokens() {
        let base: Value = serde_json::from_str(r#"{"tokens":{"access_token":"old"}}"#).unwrap();
        let refresh: Value =
            serde_json::from_str(r#"{"access_token":"new","refresh_token":"r1"}"#).unwrap();
        let merged = merge_tokens(&base, &refresh, "2025-01-20T00:00:00Z").unwrap();
        let tokens = merged.get("tokens").unwrap();
        assert_eq!(tokens.get("access_token").unwrap(), "new");
        assert_eq!(tokens.get("refresh_token").unwrap(), "r1");
        assert_eq!(merged.get("last_refresh").unwrap(), "2025-01-20T00:00:00Z");
    }

    #[test]
    fn auth_refresh_resolve_target_defaults_when_no_args() {
        let args: Vec<String> = Vec::new();
        let target = resolve_target(&args, false).unwrap().expect("target");
        assert!(!target.as_os_str().is_empty());
    }

    #[test]
    fn auth_refresh_resolve_target_rejects_invalid_secret_names() {
        for secret in ["", "a/b", "a..b", "../x"] {
            let args = vec![secret.to_string()];
            let target = resolve_target(&args, false).unwrap();
            assert!(target.is_none(), "expected None for invalid secret input");
        }
    }

    #[test]
    fn auth_refresh_resolve_target_joins_secret_name() {
        let secret_name = "my-secret.json";
        let args = vec![secret_name.to_string()];
        let target = resolve_target(&args, false).unwrap().expect("target");
        assert!(target.ends_with(secret_name));
    }

    #[test]
    fn auth_refresh_refresh_token_from_json_prefers_nested() {
        let value = serde_json::json!({
            "refresh_token": "top",
            "tokens": { "refresh_token": "nested" }
        });
        let token = refresh_token_from_json(&value).expect("token");
        assert_eq!(token, "nested");
    }

    #[test]
    fn auth_refresh_refresh_token_from_json_falls_back_to_top_level() {
        let value = serde_json::json!({ "refresh_token": "top" });
        let token = refresh_token_from_json(&value).expect("token");
        assert_eq!(token, "top");
    }

    #[test]
    fn auth_refresh_refresh_token_from_json_none_when_missing() {
        let value = serde_json::json!({ "tokens": { "access_token": "a1" } });
        assert!(refresh_token_from_json(&value).is_none());
    }

    #[test]
    fn auth_refresh_refresh_token_from_json_ignores_access_only_placeholder() {
        let value = serde_json::json!({
            "tokens": {
                "refresh_token": crate::runtime::auth::ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER
            }
        });
        assert!(refresh_token_from_json(&value).is_none());
    }

    #[test]
    fn auth_refresh_refresh_token_from_json_falls_back_after_nested_placeholder() {
        let value = serde_json::json!({
            "refresh_token": "top",
            "tokens": {
                "refresh_token": crate::runtime::auth::ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER
            }
        });
        let token = refresh_token_from_json(&value).expect("top-level fallback token");
        assert_eq!(token, "top");
    }

    #[test]
    fn auth_refresh_env_timeout_uses_default_when_missing_or_invalid() {
        let key = "CODEX_TEST_ENV_TIMEOUT_SECONDS_DEFAULT";
        let _guard = EnvVarGuard::remove(key);
        assert_eq!(env_timeout(key, 123), 123);

        let _guard = EnvVarGuard::set(key, "not-a-number");
        assert_eq!(env_timeout(key, 456), 456);

        let _guard = EnvVarGuard::set(key, "-1");
        assert_eq!(env_timeout(key, 789), 789);
    }

    #[test]
    fn auth_refresh_env_timeout_parses_value() {
        let key = "CODEX_TEST_ENV_TIMEOUT_SECONDS_PARSE";
        let _guard = EnvVarGuard::set(key, "42");
        assert_eq!(env_timeout(key, 1), 42);
    }

    #[test]
    fn auth_refresh_file_name_returns_basename() {
        let path = Path::new("my-auth.json");
        assert_eq!(file_name(path), "my-auth.json");
    }

    #[test]
    fn auth_refresh_file_name_defaults_when_missing() {
        let path = Path::new("");
        assert_eq!(file_name(path), "auth.json");
    }

    #[cfg(unix)]
    #[test]
    fn auth_refresh_file_name_defaults_when_non_utf8() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let path = PathBuf::from(OsString::from_vec(vec![0xFF]));
        assert_eq!(file_name(&path), "auth.json");
    }
}
