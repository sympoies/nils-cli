//! Policy TOML parsing. Failures name the table/key and a reason, never a value, and a
//! credential of a kind this version does not know is kept so that only selecting it
//! fails (`identity_credential_kind_unsupported`).
use super::policy::{Credential, Policy, identifier};
use super::{Error, Result};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_path_to_error::Segment;

/// Marks a message that is already reduced to table/key and reason.
const REDUCED: &str = "\u{1}";

pub(super) fn parse(text: &str) -> Result<Policy> {
    let deserializer = toml::Deserializer::parse(text).map_err(|e| {
        let line = e
            .span()
            .map(|span| text[..span.start.min(text.len())].matches('\n').count() + 1);
        invalid(match line {
            Some(line) => format!("invalid TOML at line {line}"),
            None => "invalid TOML".to_string(),
        })
    })?;
    serde_path_to_error::deserialize(deserializer).map_err(|e| {
        let path = path_text(e.path().iter());
        let reason = reason(e.inner().message());
        invalid(match path {
            Some(path) => format!("{path}: {reason}"),
            None => reason,
        })
    })
}

fn invalid(detail: String) -> Error {
    Error::with_detail("identity_policy_invalid", detail)
}

fn path_text<'a>(segments: impl Iterator<Item = &'a Segment>) -> Option<String> {
    let mut text = String::new();
    for segment in segments {
        match segment {
            Segment::Map { key } if identifier(key) => {
                if !text.is_empty() {
                    text.push('.');
                }
                text.push_str(key);
            }
            Segment::Map { .. } => {
                if !text.is_empty() {
                    text.push('.');
                }
                text.push_str("<key>");
            }
            Segment::Seq { index } => text.push_str(&format!("[{index}]")),
            _ => {}
        }
    }
    (!text.is_empty()).then_some(text)
}

/// Reduce a serde/TOML message to its category, keeping only a field name.
fn reason(message: &str) -> String {
    if let Some(reduced) = message.strip_prefix(REDUCED) {
        return reduced.to_string();
    }
    for prefix in ["unknown field", "missing field", "duplicate key"] {
        if message.starts_with(prefix) {
            let name = message.split('`').nth(1).filter(|n| identifier(n));
            return match name {
                Some(name) => format!("{prefix} `{name}`"),
                None => prefix.to_string(),
            };
        }
    }
    if message.starts_with("invalid type") {
        "invalid type".to_string()
    } else if message.starts_with("invalid value") || message.starts_with("invalid length") {
        "invalid value".to_string()
    } else {
        "invalid TOML".to_string()
    }
}

/// The credential kinds this version understands.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum KnownCredential {
    GlabSession { host: String },
    GhUser { user: String },
    Env { name: String },
    GithubApp(super::GithubApp),
}

impl<'de> Deserialize<'de> for Credential {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let reduced = |message: String| D::Error::custom(format!("{REDUCED}{message}"));
        let value = toml::Value::deserialize(deserializer)?;
        let kind = match value.get("kind") {
            Some(toml::Value::String(kind)) => kind.clone(),
            Some(_) => return Err(reduced("kind: invalid type".to_string())),
            None => return Err(reduced("missing field `kind`".to_string())),
        };
        if !matches!(
            kind.as_str(),
            "gh_user" | "env" | "github_app" | "glab_session"
        ) {
            // Keys of an unknown kind cannot be checked; only the kind name is kept.
            if !identifier(&kind) {
                return Err(reduced("kind: invalid value".to_string()));
            }
            return Ok(Credential::Unsupported { kind });
        }
        match serde_path_to_error::deserialize::<_, KnownCredential>(value) {
            Ok(KnownCredential::GlabSession { host }) => Ok(Credential::GlabSession { host }),
            Ok(KnownCredential::GhUser { user }) => Ok(Credential::GhUser { user }),
            Ok(KnownCredential::Env { name }) => Ok(Credential::Env { name }),
            Ok(KnownCredential::GithubApp(app)) => Ok(Credential::GithubApp(app)),
            Err(e) => {
                let reason = reason(e.inner().message());
                Err(reduced(match path_text(e.path().iter()) {
                    Some(path) => format!("{path}: {reason}"),
                    None => reason,
                }))
            }
        }
    }
}
