//! Admission for the owner-private agy settings file.

use std::fmt;
use std::io;
use std::marker::PhantomData;
use std::path::Path;

use serde::{Deserialize, Deserializer, de};

use super::config::unverified;
use crate::CliError;

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

const SETTINGS_LIMIT: u64 = 64 * 1024;

// The fields form the allowlist. No presentation keys have been admitted.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RestrictedSettings {
    #[serde(rename = "$schema")]
    _schema: String,
    #[serde(rename(deserialize = "agentMode"))]
    agent_mode: String,
    #[serde(rename(deserialize = "toolPermission"))]
    tool_permission: String,
    #[serde(deserialize_with = "deserialize_object")]
    permissions: PermissionRules,
}

impl Default for RestrictedSettings {
    fn default() -> Self {
        Self {
            _schema: String::new(),
            agent_mode: String::new(),
            tool_permission: "request-review".into(),
            permissions: PermissionRules::default(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PermissionRules {
    allow: Vec<String>,
    #[serde(rename = "ask")]
    _ask: Vec<String>,
    #[serde(rename = "deny")]
    _deny: Vec<String>,
}

// Stream object entries into the derived struct so duplicate fields are still
// rejected. Collecting entries in a JSON map would discard duplicates first.
fn deserialize_object<'de, D, T>(input: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ObjectVisitor<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for ObjectVisitor<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<M: de::MapAccess<'de>>(self, entries: M) -> Result<T, M::Error> {
            T::deserialize(de::value::MapAccessDeserializer::new(entries))
        }
    }

    input.deserialize_map(ObjectVisitor(PhantomData))
}

pub(super) fn verify(path: &Path) -> Result<(), CliError> {
    // The shared reader refuses links and non-regular files and caps input.
    let bytes = match crate::coordination::read_private_file(path, SETTINGS_LIMIT) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(unverified()),
    };
    let mut input = serde_json::Deserializer::from_slice(&bytes);
    let settings: RestrictedSettings = deserialize_object(&mut input).map_err(|_| unverified())?;
    input.end().map_err(|_| unverified())?;
    if matches!(settings.agent_mode.as_str(), "" | "plan")
        && matches!(
            settings.tool_permission.as_str(),
            "request-review" | "strict"
        )
        && settings.permissions.allow.is_empty()
    {
        Ok(())
    } else {
        Err(unverified())
    }
}
