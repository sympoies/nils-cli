//! `agy-cli auth remote export|pull`: access-only login distribution over the
//! shared `nils_common::provider_runtime::remote` transport.
//!
//! One host is the refresh authority. `export` prints its live login without
//! the refresh token; `pull` fetches that over SSH and installs it atomically
//! as the local live login. A replica therefore never holds a refresh token.
//! Token values are never written to diagnostics.

use anyhow::Result;
use nils_common::diag_output;
use nils_common::provider_runtime::accounts::{self, AccountOutput};
use nils_common::provider_runtime::remote::{self, AccessOnlyAdapter, RemoteSelector};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::account::AUTH_SCHEMA_VERSION;
use crate::store::{self, Login};

/// Fields of the `token` object a replica may hold: no `refresh_token`.
const TOKEN_FIELDS: [&str; 4] = ["access_token", "token_type", "expiry", "expires_in"];
/// Top-level non-secret fields kept next to `token`.
const META_FIELDS: [&str; 2] = ["auth_method", "id_token_email"];

struct AgyRemote;

impl AccessOnlyAdapter for AgyRemote {
    fn log_prefix(&self) -> &str {
        "agy-remote-pull"
    }

    fn export_command(&self, _selector: &RemoteSelector, _refresh: bool) -> Vec<String> {
        ["agy-cli", "auth", "remote", "export", "--access-only"]
            .map(str::to_string)
            .to_vec()
    }

    fn sanitize_access_only(&self, value: Value) -> Value {
        sanitize(value)
    }

    fn has_access_token(&self, value: &Value) -> bool {
        value
            .pointer("/token/access_token")
            .and_then(Value::as_str)
            .is_some_and(|token| !token.is_empty())
    }
}

/// Keep only the allowlisted access fields; everything else, including any
/// refresh token, is dropped.
fn sanitize(value: Value) -> Value {
    let Value::Object(mut object) = value else {
        return Value::Object(Map::new());
    };
    let mut sanitized = Map::new();
    if let Some(Value::Object(mut token)) = object.remove("token") {
        let kept: Map<String, Value> = TOKEN_FIELDS
            .iter()
            .filter_map(|key| token.remove(*key).map(|value| (key.to_string(), value)))
            .collect();
        sanitized.insert("token".to_string(), Value::Object(kept));
    }
    for key in META_FIELDS {
        if let Some(value) = object.remove(key) {
            sanitized.insert(key.to_string(), value);
        }
    }
    Value::Object(sanitized)
}

/// Print the live login's access-only payload for SSH transport.
pub fn export(access_only: bool) -> i32 {
    if !access_only {
        eprintln!("agy-remote-export: --access-only is required");
        return accounts::EXIT_USAGE;
    }
    let live = match store::read_live() {
        Ok(Some(live)) => live,
        Ok(None) => {
            eprintln!("agy-remote-export: agy is not logged in");
            return 1;
        }
        Err(error) => {
            eprintln!("agy-remote-export: {}", error.message);
            return error.exit;
        }
    };
    let payload = match serde_json::from_slice::<Value>(&live.payload) {
        Ok(value) => sanitize(value),
        Err(_) => {
            eprintln!("agy-remote-export: the live login is not valid JSON");
            return 1;
        }
    };
    if !AgyRemote.has_access_token(&payload) {
        eprintln!("agy-remote-export: the live login has no access token");
        return 1;
    }
    println!("{payload}");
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
pub fn pull(ssh: &str, access_only: bool, write_active: bool, output_json: bool) -> Result<i32> {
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
    if !write_active {
        return usage("write-active-required", "--write-active is required");
    }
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
    let login = Login {
        payload: serde_json::to_vec(&export.value)?,
    };
    if let Err(error) = store::write_live(&login) {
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
