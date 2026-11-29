//! `POST /app/installations/{id}/access_tokens` through a bounded `curl`.
//!
//! GitHub requires the `Bearer` scheme for an App JWT, which `gh` does not send, and
//! an `-H` argument would expose the JWT in the process list. The request is therefore
//! described on curl's stdin, so the JWT is never an argument or environment value.
use super::super::{Error, Profile, Result, probe, rate_limit};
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

pub(super) fn mint(
    host: &str,
    installation_id: u64,
    jwt: &str,
    profile: &Profile,
) -> Result<Minted> {
    // The JWT is base64url segments joined by dots, so it needs no quoting in curl's config syntax.
    if !jwt
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(Error::new("identity_app_key_unusable"));
    }
    let config = format!(
        "url = \"{}/app/installations/{installation_id}/access_tokens\"\nrequest = \"POST\"\nheader = \"Authorization: Bearer {jwt}\"\nheader = \"Accept: application/vnd.github+json\"\nheader = \"X-GitHub-Api-Version: 2022-11-28\"\n",
        api_base(host)
    );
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
    let output = probe::run_with_stdin(&mut command, config.as_bytes()).map_err(|error| {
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
    let token = value["token"].as_str().ok_or_else(invalid)?;
    let expires_at = value["expires_at"]
        .as_str()
        .and_then(|text| text.parse::<jiff::Timestamp>().ok())
        .ok_or_else(invalid)?;
    if !valid_token(token) || expires_at <= jiff::Timestamp::now() {
        return Err(invalid());
    }
    // The token carries whatever the installation grants, and the policy only gates it
    // on this side: refuse one with write or admin access, so a read-only profile can
    // never hold a write-capable token. The App must be installed with read permissions.
    let permissions = value["permissions"].as_object().ok_or_else(invalid)?;
    if permissions
        .values()
        .any(|level| !matches!(level.as_str(), Some("read")))
    {
        return Err(unavailable("write_permission", Some(status), false));
    }
    Ok(Minted {
        token: token.to_owned(),
        expires_at,
    })
}
