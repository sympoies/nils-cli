use std::path::Path;

use serde_json::Value;

use super::accounts::{self, AccountResolution, AccountStore};
use super::error::CoreError;
use super::json;
use super::jwt;

pub fn identity_from_auth_file(path: &Path) -> Result<Option<String>, CoreError> {
    let value = json::read_json(path)?;
    let payload = decoded_payload_from_auth_json(&value);
    Ok(identity_from_auth_json(payload.as_ref()))
}

pub fn email_from_auth_file(path: &Path) -> Result<Option<String>, CoreError> {
    let value = json::read_json(path)?;
    let payload = decoded_payload_from_auth_json(&value);
    Ok(email_from_auth_json(payload.as_ref()))
}

pub fn account_id_from_auth_file(path: &Path) -> Result<Option<String>, CoreError> {
    let value = json::read_json(path)?;
    let payload = decoded_payload_from_auth_json(&value);
    Ok(account_id_from_auth_json(&value, payload.as_ref()))
}

pub fn last_refresh_from_auth_file(path: &Path) -> Result<Option<String>, CoreError> {
    let value = json::read_json(path)?;
    Ok(json::string_at(&value, &["last_refresh"]))
}

/// Refresh-token value written into an access-only document that must stay
/// usable for requests but can never renew itself.
pub const ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER: &str = "codex-remote-access-only-placeholder";

/// A real refresh token is non-empty and is not the access-only placeholder.
pub fn is_real_refresh_token(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && value != ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER
}

/// Whether the auth document carries a real refresh token, either under
/// `tokens.refresh_token` or at the top level.
pub fn auth_json_has_real_refresh_token(value: &Value) -> bool {
    real_refresh_tokens(value).next().is_some()
}

pub(super) fn real_refresh_tokens(value: &Value) -> impl Iterator<Item = &str> {
    [value.get("tokens"), Some(value)]
        .into_iter()
        .flatten()
        .filter_map(|object| object.get("refresh_token")?.as_str())
        // Keep the file reader's first-line presence check, but compare whole tokens.
        .filter(|token| is_real_refresh_token(&json::strip_newlines(token)))
}

/// Whether `stored` holds every real refresh token of `value`.
pub fn holds_refresh_tokens_of(stored: &Value, value: &Value) -> bool {
    real_refresh_tokens(value).all(|token| real_refresh_tokens(stored).any(|other| other == token))
}

/// Whether the auth file carries a real refresh token. An unreadable or
/// invalid file reports false.
pub fn auth_file_has_real_refresh_token(path: &Path) -> bool {
    json::read_json(path).is_ok_and(|value| auth_json_has_real_refresh_token(&value))
}

pub fn identity_key_from_auth_file(path: &Path) -> Result<Option<String>, CoreError> {
    let value = json::read_json(path)?;
    Ok(identity_key_from_auth_json(&value))
}

/// The same identity and account key used by auth sync, from a single snapshot.
pub fn identity_key_from_auth_json(value: &Value) -> Option<String> {
    let payload = decoded_payload_from_auth_json(value);
    let identity = identity_from_auth_json(payload.as_ref())?;
    match account_id_from_auth_json(value, payload.as_ref()) {
        Some(account) => Some(format!("{}::{}", identity, account)),
        None => Some(identity),
    }
}

pub fn resolve_secret_file_by_email(secret_dir: &Path, target: &str) -> SecretFileResolution {
    accounts::resolve_account_by_email(&JwtSecretDir::new(secret_dir), target)
}

/// A secret directory of `<name>.json` auth files whose email comes from the
/// stored JWT.
#[derive(Debug, Clone, Copy)]
pub struct JwtSecretDir<'a> {
    dir: &'a Path,
}

impl<'a> JwtSecretDir<'a> {
    pub fn new(dir: &'a Path) -> Self {
        Self { dir }
    }
}

impl AccountStore for JwtSecretDir<'_> {
    fn account_files(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
            .map(|path| file_name(&path))
            .collect()
    }

    fn has_account(&self, file_name: &str) -> bool {
        self.dir.join(file_name).is_file()
    }

    fn account_email(&self, file_name: &str) -> Option<String> {
        email_from_auth_file(&self.dir.join(file_name))
            .ok()
            .flatten()
    }
}

pub fn token_from_auth_json(value: &serde_json::Value) -> Option<String> {
    json::string_at(value, &["tokens", "id_token"])
        .or_else(|| json::string_at(value, &["id_token"]))
        .or_else(|| json::string_at(value, &["tokens", "access_token"]))
        .or_else(|| json::string_at(value, &["access_token"]))
}

fn decoded_payload_from_auth_json(value: &Value) -> Option<Value> {
    let token = token_from_auth_json(value)?;
    jwt::decode_payload_json(&token)
}

fn identity_from_auth_json(payload: Option<&Value>) -> Option<String> {
    payload.and_then(jwt::identity_from_payload)
}

fn email_from_auth_json(payload: Option<&Value>) -> Option<String> {
    payload.and_then(jwt::email_from_payload)
}

fn account_id_from_auth_json(value: &Value, payload: Option<&Value>) -> Option<String> {
    json::string_at(value, &["tokens", "account_id"])
        .or_else(|| json::string_at(value, &["account_id"]))
        .or_else(|| {
            payload
                .and_then(|decoded| decoded.get("sub"))
                .and_then(|sub| sub.as_str())
                .map(json::strip_newlines)
        })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

pub type SecretFileResolution = AccountResolution;

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn real_refresh_token_requires_a_non_empty_non_placeholder_value() {
        assert!(is_real_refresh_token("refresh-secret"));
        assert!(!is_real_refresh_token(""));
        assert!(!is_real_refresh_token("  \t"));
        assert!(!is_real_refresh_token(
            ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER
        ));
        assert!(!is_real_refresh_token(&format!(
            " {ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER} "
        )));
    }

    #[test]
    fn auth_json_refresh_token_is_read_from_nested_or_top_level_shape() {
        let placeholder = ACCESS_ONLY_REFRESH_TOKEN_PLACEHOLDER;
        for (case, (document, expected)) in [
            (
                serde_json::json!({"tokens": {"refresh_token": "real"}}),
                true,
            ),
            (serde_json::json!({"refresh_token": "real"}), true),
            (
                serde_json::json!({"tokens": {"refresh_token": placeholder}, "refresh_token": "real"}),
                true,
            ),
            (
                serde_json::json!({"tokens": {"refresh_token": placeholder}}),
                false,
            ),
            (serde_json::json!({"tokens": {"refresh_token": ""}}), false),
            (
                serde_json::json!({"tokens": {"refresh_token": null}}),
                false,
            ),
            (serde_json::json!({"tokens": {"access_token": "a"}}), false),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                auth_json_has_real_refresh_token(&document),
                expected,
                "predicate case {case}"
            );
        }
    }

    #[test]
    fn auth_file_refresh_token_is_false_when_unreadable_or_invalid() {
        let dir = TempDir::new().expect("tempdir");
        let invalid = dir.path().join("invalid.json");
        write_auth_json(&invalid, "{not json");
        assert!(!auth_file_has_real_refresh_token(&invalid));
        assert!(!auth_file_has_real_refresh_token(
            &dir.path().join("missing.json")
        ));
        let real = dir.path().join("real.json");
        write_auth_json(&real, r#"{"tokens":{"refresh_token":"real"}}"#);
        assert!(auth_file_has_real_refresh_token(&real));
    }

    fn write_auth_json(path: &Path, contents: &str) {
        fs::write(path, contents).expect("write auth json");
    }

    fn jwt(payload: Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn account_id_falls_back_to_token_sub_when_fields_missing() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("auth.json");
        let token = jwt(serde_json::json!({"sub":"acct_123"}));

        write_auth_json(&path, &format!(r#"{{"tokens":{{"id_token":"{token}"}}}}"#));

        assert_eq!(
            account_id_from_auth_file(&path).expect("account id"),
            Some("acct_123".to_string())
        );
    }

    #[test]
    fn identity_key_prefers_account_id_from_json_over_jwt_subject() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("auth.json");
        let token = jwt(serde_json::json!({
            "sub": "sub_from_jwt",
            "https://api.openai.com/auth": {"chatgpt_user_id":"user_456"}
        }));

        write_auth_json(
            &path,
            &format!(r#"{{"tokens":{{"id_token":"{token}","account_id":"acct_999"}}}}"#),
        );

        assert_eq!(
            identity_key_from_auth_file(&path).expect("identity key"),
            Some("user_456::acct_999".to_string())
        );
    }

    #[test]
    fn identity_key_is_none_when_identity_is_missing() {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("auth.json");
        write_auth_json(&path, r#"{"tokens":{"account_id":"acct_100"}}"#);

        assert_eq!(
            identity_key_from_auth_file(&path).expect("identity key"),
            None
        );
    }

    #[test]
    fn resolve_secret_file_by_email_supports_full_and_local_part_lookup() {
        let dir = TempDir::new().expect("tempdir");
        write_auth_json(
            &dir.path().join("alpha.json"),
            &auth_json_for_email("alpha@example.com"),
        );
        write_auth_json(
            &dir.path().join("beta.json"),
            &auth_json_for_email("beta@example.com"),
        );
        write_auth_json(&dir.path().join("notes.txt"), "not json");

        assert_eq!(
            resolve_secret_file_by_email(dir.path(), "alpha@example.com"),
            SecretFileResolution::Exact("alpha.json".to_string())
        );
        assert_eq!(
            resolve_secret_file_by_email(dir.path(), "beta"),
            SecretFileResolution::Exact("beta.json".to_string())
        );
    }

    #[test]
    fn resolve_secret_file_by_email_reports_ambiguous_and_not_found() {
        let dir = TempDir::new().expect("tempdir");
        write_auth_json(
            &dir.path().join("alpha-1.json"),
            &auth_json_for_email("alpha@example.com"),
        );
        write_auth_json(
            &dir.path().join("alpha-2.json"),
            &auth_json_for_email("alpha@example.com"),
        );

        match resolve_secret_file_by_email(dir.path(), "alpha@example.com") {
            SecretFileResolution::Ambiguous { candidates } => {
                assert_eq!(
                    candidates,
                    vec!["alpha-1.json".to_string(), "alpha-2.json".to_string()]
                );
            }
            _ => panic!("expected an ambiguous account match"),
        }

        assert_eq!(
            resolve_secret_file_by_email(dir.path(), "missing@example.com"),
            SecretFileResolution::NotFound
        );
    }

    fn auth_json_for_email(email: &str) -> String {
        let token = jwt(serde_json::json!({ "email": email }));
        format!(r#"{{"tokens":{{"id_token":"{token}"}}}}"#)
    }
}
