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
                let key = normalized_key(key);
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

fn normalized_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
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
    static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
        // Start at the same position as the generic name so it cannot hide
        // a credential suffix such as the one in X-Session-Id or x.key.
        let prefix = r"(?:\b[\w.-]*[.-])?";
        Regex::new(&format!(
            r#"(?ix)
            \b[a-z][a-z0-9+.-]*://(?<userinfo>[^/?\#\s]+)@
            | (?<bearer>\bbearer[\x20\t]+[a-z0-9._~+/=-]+)
            | {prefix}{}
            | (?:{prefix}\bkey\s*=|(?<name>\b[\w.-]+)"?\s*[:=])\s*(?<param>"[^"]*"|'[^']*'|[^\s,;&\#}}\]]+)
            "#,
            assignment_secret_regex().as_str()
        ))
        .expect("valid usage credential pattern")
    });
    static SCHEME_VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:bearer|basic)[\x20\t]+[a-z0-9._~+/=-]+")
            .expect("valid authentication scheme pattern")
    });

    let mut masked = String::new();
    let mut copied = 0;
    let mut start = 0;
    while let Some(caps) = CREDENTIAL.captures_at(text, start) {
        if let Some(name) = caps.name("name")
            && !credential_field(&normalized_key(name.as_str()))
        {
            // An ordinary parameter can itself contain a URL or another assignment.
            start = name.end();
            continue;
        }
        let secret = caps
            .name("userinfo")
            .or_else(|| caps.name("bearer"))
            .or_else(|| caps.name("value"))
            .or_else(|| caps.name("param"))
            .expect("every credential pattern captures its secret");
        // An unquoted assignment otherwise ends at the space after the scheme.
        start = SCHEME_VALUE
            .find(&text[secret.start()..])
            .map_or(secret.end(), |m| secret.start() + m.end());
        masked.push_str(&text[copied..secret.start()]);
        masked.push_str(MASK);
        copied = start;
    }
    if copied != 0 {
        masked.push_str(&text[copied..]);
        *text = masked;
    }
}
