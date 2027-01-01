//! `POST /app/installations/{id}/access_tokens` through a bounded `curl`.
//!
//! GitHub requires the `Bearer` scheme for an App JWT, which `gh` does not send, and
//! an `-H` argument would expose the JWT in the process list. The request is therefore
//! described on curl's stdin, so the JWT is never an argument or environment value.
use super::super::{Error, Profile, Result, probe, rate_limit};
use super::GithubApp;
use serde_json::{Value, json};
use std::process::Command;

pub(super) struct Minted {
    pub token: String,
    pub expires_at: jiff::Timestamp,
}

/// A plausible installation token: no whitespace or control characters, bounded length.
pub(super) fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 4096
        && !token
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
}

pub(super) fn api_base(host: &str) -> String {
    if host == "github.com" {
        "https://api.github.com".to_owned()
    } else {
        format!("https://{host}/api/v3")
    }
}

fn unavailable(classification: &'static str, status: Option<u16>, retryable: bool) -> Error {
    let mut cause = serde_json::json!({
        "operation": "github_app_token_exchange",
        "classification": classification,
    });
    if let Some(status) = status {
        cause["http_status"] = serde_json::json!(status);
    }
    let detail = if retryable {
        "GitHub App installation token exchange failed; retry later"
    } else {
        "GitHub App installation token exchange failed; check the App id, installation id and private key"
    };
    Error::with_detail("identity_app_token_unavailable", detail.to_owned()).with_details(
        serde_json::json!({
            "retryable": retryable,
            "next_action": if retryable { "retry_request" } else { "check_identity_configuration" },
            "cause": cause,
        }),
    )
}

fn request(
    app: &GithubApp,
    jwt: &str,
    profile: &Profile,
    method: &str,
    suffix: &str,
    body: Option<Value>,
) -> Result<(u16, Value)> {
    // The JWT is base64url segments joined by dots, so it needs no quoting in curl's config syntax.
    if !jwt
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(Error::new("identity_app_key_unusable"));
    }
    let mut config = format!(
        "url = \"{}/app/installations/{}{suffix}\"\nrequest = \"{method}\"\nheader = \"Authorization: Bearer {jwt}\"\nheader = \"Accept: application/vnd.github+json\"\nheader = \"X-GitHub-Api-Version: 2022-11-28\"\n",
        api_base(&app.host),
        app.installation_id
    );
    if let Some(body) = body {
        // Encode the JSON as a single quoted curl config value on stdin.
        config.push_str(&format!(
            "header = \"Content-Type: application/json\"\ndata = {}\n",
            Value::String(body.to_string())
        ));
    }
    let mut command = Command::new("curl");
    // The JWT is a bearer secret: do not let the environment swap the trust store,
    // log TLS session keys, or relocate curl's configuration. Proxies stay operator-owned.
    for name in [
        "SSLKEYLOGFILE",
        "CURL_CA_BUNDLE",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_HOME",
    ] {
        command.env_remove(name);
    }
    // `-q` first: ignore any curlrc. Only HTTPS, no redirects.
    command.args([
        "-q",
        "-sS",
        "--include",
        "--max-time",
        "20",
        "--proto",
        "=https",
        "--max-redirs",
        "0",
        "--suppress-connect-headers",
        "--config",
        "-",
    ]);
    let output = probe::run_provider(
        &mut command,
        super::super::provider_calls::Api::Rest,
        Some(config.as_bytes()),
    )
    .map_err(|error| {
        if error.code == "identity_probe_unavailable" {
            unavailable("curl_unavailable", None, false)
        } else {
            error
        }
    })?;
    if let Some(error) = rate_limit::classify(&output.stdout, profile) {
        return Err(error);
    }
    let (status, _, _, body) = super::super::parse_included_http_response(&output.stdout);
    let Some(status) = status else {
        return Err(unavailable("transport", None, true));
    };
    if !(200..300).contains(&status) {
        return Err(unavailable(
            match status {
                401 => "http_401",
                403 => "http_403",
                404 => "http_404",
                429 => "http_429",
                500..=599 => "http_5xx",
                _ => "http_error",
            },
            Some(status),
            status == 429 || (500..600).contains(&status),
        ));
    }
    let invalid = || unavailable("invalid_response", Some(status), false);
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| invalid())?;
    Ok((status, value))
}

pub(super) fn mint(
    app: &GithubApp,
    jwt: &str,
    profile: &Profile,
    comment_repo: Option<&str>,
) -> Result<Minted> {
    let body = if let Some(repo) = comment_repo {
        let (_, name) = repo
            .split_once('/')
            .ok_or(Error::new("identity_operation_denied"))?;
        Some(json!({"repositories":[name], "permissions":{"issues":"write"}}))
    } else if app.operations.contains(&super::Operation::CommentWrite) {
        // Preserve the installation's read coverage without minting a general write token.
        let (status, installation) = request(app, jwt, profile, "GET", "", None)?;
        let grants = installation["permissions"]
            .as_object()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| unavailable("invalid_response", Some(status), false))?;
        let permissions: serde_json::Map<_, _> = grants
            .keys()
            .map(|name| (name.clone(), json!("read")))
            .collect();
        Some(json!({"permissions": permissions}))
    } else {
        None
    };
    let (status, value) = request(app, jwt, profile, "POST", "/access_tokens", body)?;
    let invalid = || unavailable("invalid_response", Some(status), false);
    let token = value["token"].as_str().ok_or_else(invalid)?;
    let expires_at = value["expires_at"]
        .as_str()
        .and_then(|text| text.parse::<jiff::Timestamp>().ok())
        .ok_or_else(invalid)?;
    if !valid_token(token) || expires_at <= jiff::Timestamp::now() {
        return Err(invalid());
    }
    let permissions = value["permissions"].as_object().ok_or_else(invalid)?;
    if let Some(repo) = comment_repo {
        let repositories = value["repositories"].as_array().ok_or_else(invalid)?;
        if repositories.len() != 1
            || !repositories[0]["full_name"]
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(repo))
            || value["permissions"]["issues"] != "write"
            || permissions
                .iter()
                .any(|(name, level)| name != "issues" && !(name == "metadata" && level == "read"))
        {
            return Err(invalid());
        }
    } else if permissions.values().any(|level| level != "read") {
        return Err(unavailable("write_permission", Some(status), false));
    }
    Ok(Minted {
        token: token.to_owned(),
        expires_at,
    })
}
