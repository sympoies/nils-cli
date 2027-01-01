//! `agy-cli auth remote export|pull`: access-only login distribution over the
//! shared `nils_common::provider_runtime::remote` transport.
//!
//! One host is the refresh authority. `export` prints its live login without
//! the refresh token; `pull` fetches that over SSH and installs it atomically
//! as the local live login. The selected replica login cannot renew itself.
//! Token values are never written to diagnostics.

mod named;
use anyhow::Result;
pub use named::{match_named, probe, retained_email};
use nils_common::diag_output;
use nils_common::provider_runtime::accounts::{self, AccountOutput};
use nils_common::provider_runtime::remote::{self, AccessOnlyAdapter, RemoteSelector};
use serde::Serialize;
use serde_json::{Map, Value};
use std::time::Duration;

use crate::account::AUTH_SCHEMA_VERSION;
use crate::store::{self, Login};

/// Top-level non-secret fields kept next to `token`.
const META_FIELDS: [&str; 2] = ["auth_method", "id_token_email"];

/// By default an exported access token must stay valid at least this long.
/// agy renews its login only when fewer than about 300 s remain, so the default
/// stays below that window: agy is run only when it can actually renew.
pub const DEFAULT_MARGIN_SECONDS: i64 = 240;
/// agy refreshes an expiring login when it runs a command; allow it time.
const REFRESH_DEADLINE: Duration = Duration::from_secs(30);

struct AgyRemote;

impl AccessOnlyAdapter for AgyRemote {
    fn log_prefix(&self) -> &str {
        "agy-remote-pull"
    }

    fn export_command(&self, selector: &RemoteSelector, _refresh: bool) -> Vec<String> {
        let mut args = ["agy-cli", "auth", "remote", "export", "--access-only"]
            .map(str::to_string)
            .to_vec();
        if let RemoteSelector::Name(name) = selector {
            args.extend(["--name".into(), name.clone()]);
        }
        args
    }

    fn validate_metadata(&self, value: &Value, selector: &RemoteSelector) -> bool {
        if store::login_kind(value).is_err() {
            return false;
        }
        match selector {
            RemoteSelector::Name(name) => {
                value["name"] == *name && remaining_seconds(value).is_some_and(|s| s > 0)
            }
            RemoteSelector::Current => true,
            RemoteSelector::All => false,
        }
    }

    fn sanitize_access_only(&self, value: Value) -> Value {
        let Ok(kind) = store::login_kind(&value) else {
            return Value::Null;
        };
        let mut clean = sanitize(value);
        store::tag(&mut clean, kind);
        clean
    }

    fn has_access_token(&self, value: &Value) -> bool {
        usable(value)
    }
}

/// A sanitized login is usable when it has a non-empty access token and a
/// valid expiry.
fn usable(value: &Value) -> bool {
    value
        .pointer("/token/access_token")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.is_empty())
        && remaining_seconds(value).is_some()
}

/// Keep only allowlisted fields of the expected scalar type; anything else,
/// including a refresh token nested in another field, is dropped. The expiry is
/// re-emitted from its parsed form, so no input string is echoed unparsed.
fn sanitize(value: Value) -> Value {
    let Value::Object(object) = value else {
        return Value::Object(Map::new());
    };
    let mut sanitized = Map::new();
    if let Some(token) = object.get("token").and_then(Value::as_object) {
        let mut kept = Map::new();
        for key in ["access_token", "token_type"] {
            if let Some(Value::String(text)) = token.get(key) {
                kept.insert(key.to_string(), Value::String(text.clone()));
            }
        }
        if let Some(expiry) = token
            .get("expiry")
            .and_then(Value::as_str)
            .and_then(|text| text.parse::<jiff::Timestamp>().ok())
        {
            kept.insert("expiry".to_string(), Value::String(expiry.to_string()));
        }
        if let Some(seconds) = token.get("expires_in").and_then(Value::as_i64) {
            kept.insert("expires_in".to_string(), Value::from(seconds));
        }
        sanitized.insert("token".to_string(), Value::Object(kept));
    }
    if let Some(Value::Bool(unified)) = object.get("unified") {
        sanitized.insert("unified".into(), Value::Bool(*unified));
    }
    for key in META_FIELDS {
        if let Some(Value::String(text)) = object.get(key) {
            sanitized.insert(key.to_string(), Value::String(text.clone()));
        }
    }
    Value::Object(sanitized)
}

/// Layout metadata belongs to the transport, never to the provider file.
fn imported(mut value: Value) -> anyhow::Result<Login> {
    let kind = store::login_kind(&value).map_err(|e| anyhow::anyhow!(e.code))?;
    if let Some(object) = value.as_object_mut() {
        object.remove("login_format");
    }
    Ok(Login {
        kind,
        payload: serde_json::to_vec(&value)?,
    })
}

/// Seconds until the login's access token expires, or `None` when unknown.
fn remaining_seconds(payload: &Value) -> Option<i64> {
    let expiry = payload.pointer("/token/expiry")?.as_str()?;
    let expiry = expiry.parse::<jiff::Timestamp>().ok()?;
    Some(expiry.as_second() - jiff::Timestamp::now().as_second())
}

/// The live login reduced to its access-only fields.
fn read_live_access() -> Result<Value, &'static str> {
    let live = match store::read_live() {
        Ok(Some(live)) => live,
        Ok(None) => return Err("agy is not logged in"),
        Err(e) => return Err(e.code),
    };
    let value = serde_json::from_slice(&live.payload)
        .map_err(|_| "unsupported-login-format: invalid provider JSON")?;
    let mut access = sanitize(value);
    store::tag(&mut access, live.kind);
    if usable(&access) {
        Ok(access)
    } else {
        Err("unsupported-login-format: missing access or expiry")
    }
}

/// Print the live login's access-only payload for SSH transport.
///
/// agy refreshes the live login only when it runs, so an idle authority holds
/// an expired access token. Export therefore runs one agy command to refresh
/// a token expiring within `margin` seconds, and refuses one that stays so.
///
/// The payload carries live access tokens and stdout is its only destination,
/// so a terminal stdout is refused unless `allow_tty` says the operator means
/// it. The refusal comes before any refresh: both the live path and the named
/// path renew and persist a due login, so a refused run must change nothing.
pub fn export(access_only: bool, margin: i64, name: Option<&str>, allow_tty: bool) -> i32 {
    let fail = |message: &str| {
        eprintln!("agy-remote-export: {message}");
        1
    };
    if !access_only {
        eprintln!("agy-remote-export: --access-only is required");
        return accounts::EXIT_USAGE;
    }
    if !remote::stdout_accepts_export(allow_tty) {
        eprintln!("agy-remote-export: {}", remote::TTY_REFUSAL);
        return accounts::EXIT_USAGE;
    }
    if let Some(name) = name {
        return match named::export(name, margin) {
            Ok(value) => {
                println!("{value}");
                0
            }
            Err(message) => fail(message),
        };
    }
    let expiring = |value: &Value| remaining_seconds(value).is_some_and(|left| left < margin);
    let mut access = match read_live_access() {
        Ok(value) => value,
        Err(message) => return fail(message),
    };
    if expiring(&access) {
        let _ = crate::invoke_within(&["usage", "--json"], REFRESH_DEADLINE);
        let renewed = match read_live_access() {
            Ok(value) => value,
            Err(message) => return fail(message),
        };
        if renewed.get("login_format") != access.get("login_format")
            || renewed.get("id_token_email") != access.get("id_token_email")
            || renewed.get("unified") != access.get("unified")
        {
            return fail("the live login changed during renewal");
        }
        access = renewed;
        if expiring(&access) {
            return fail(
                "authority login expired or expiring; sign in with agy on the authority host",
            );
        }
    }
    println!("{access}");
    0
}

#[derive(Serialize)]
struct PullResult {
    ssh: String,
    auth_file: String,
    expires_at: Option<String>,
    has_refresh_token: bool,
}

/// Pull an access-only login from the authority and make it the live login.
pub fn pull(
    ssh: &str,
    access_only: bool,
    write_active: bool,
    output_json: bool,
    named: Option<(&str, &std::path::Path)>,
) -> Result<i32> {
    let command = "auth remote pull";
    let out = AccountOutput {
        schema_version: AUTH_SCHEMA_VERSION,
        command,
        output_json,
    };
    let usage = |code: &'static str, message: &str| {
        out.fail(
            code,
            format!("agy-remote-pull: {message}"),
            None,
            accounts::EXIT_USAGE,
        )
    };
    if !remote::is_valid_ssh_host(ssh) {
        return usage("invalid-ssh-host", "invalid ssh host");
    }
    if !access_only {
        return usage("access-only-required", "--access-only is required");
    }
    if let Some((name, dir)) = named {
        return named::pull(&out, ssh, name, dir);
    }
    if !write_active {
        return usage("write-active-required", "--write-active is required");
    }
    let before = match store::before_install() {
        Ok(live) => live,
        Err(error) => return out.fail(error.code, error.message, None, error.exit),
    };
    let export = match remote::fetch_access_only(&AgyRemote, ssh, &RemoteSelector::Current, false) {
        Ok(export) => export,
        Err(failure) => {
            return out.fail(
                failure.code,
                failure.message,
                failure.details,
                failure.exit_code,
            );
        }
    };
    let expires_at = export
        .value
        .pointer("/token/expiry")
        .and_then(Value::as_str)
        .map(str::to_string);
    let login = imported(export.value)?;
    if let Err(error) = store::install_if_unchanged(&login, before) {
        return out.fail(error.code, error.message, None, error.exit);
    }
    let result = PullResult {
        ssh: ssh.to_string(),
        auth_file: store::live_label(),
        expires_at,
        has_refresh_token: false,
    };
    if output_json {
        diag_output::emit_success_result(AUTH_SCHEMA_VERSION, command, result)?;
    } else {
        println!(
            "agy-remote-pull: pulled access-only login from {ssh} into {}",
            result.auth_file
        );
    }
    Ok(0)
}
