use std::sync::LazyLock;

use nils_common::redact::assignment_secret_regex;
use regex::Regex;
use serde_json::Value;

const MASK: &str = "[REDACTED]";

pub(super) fn redact(value: &mut Value) {
    redact_value(value, false);
}

fn redact_value(value: &mut Value, in_tokens: bool) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let key: String = key
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .collect();
                let credential_array = value.as_array().is_some_and(|items| {
                    key.strip_suffix('s').is_some_and(credential_field)
                        && !(key.ends_with("tokens") && items.iter().all(Value::is_number))
                });
                if credential_field(&key) || credential_array {
                    *value = Value::String(MASK.into());
                } else {
                    redact_value(value, in_tokens || key == "tokens");
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item, in_tokens);
            }
        }
        Value::String(text) if in_tokens => *text = MASK.into(),
        Value::String(text) => redact_text(text),
        _ => {}
    }
}

fn credential_field(key: &str) -> bool {
    [
        "token",
        "tokenvalue",
        "apikey",
        "secret",
        "secretkey",
        "password",
        "authorization",
        "cookie",
    ]
    .iter()
    .any(|suffix| key.ends_with(suffix))
        || matches!(
            key,
            "privatekey"
                | "sessionid"
                | "secretaccesskey"
                | "credential"
                | "credentials"
                | "bearer"
                | "passwd"
                | "passphrase"
                | "jwt"
                | "sessionkey"
                | "cookies"
                | "authorizationcode"
                | "codeverifier"
                | "devicecode"
        )
}

fn redact_text(text: &mut String) {
    // Match the whole bearer header before the shared assignment pattern can
    // consume just the word "Bearer" and leave its credential behind.
    static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r#"(?ix)
            (?<scheme>\b[a-z][a-z0-9+.-]*://)[^/?\#\s]+(?<at>@)
            | (?<header>\bauthorization\s*[:=]\s*)?\bbearer[\x20\t]+[a-z0-9._~+/=-]+
            | (?<param>\bkey\s*=\s*)("[^"]*"|'[^']*'|[^\s,;&\#]+)
            | {}
            "#,
            assignment_secret_regex().as_str()
        ))
        .expect("valid usage credential pattern")
    });
    if let std::borrow::Cow::Owned(masked) = CREDENTIAL.replace_all(
        text.as_str(),
        "$scheme$header$param$key$after_key[REDACTED]$at",
    ) {
        *text = masked;
    }
}
