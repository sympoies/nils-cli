//! Admission for the owner-private agy settings file.

use std::fmt;
use std::io;
use std::marker::PhantomData;
use std::path::Path;

use serde::{Deserialize, Deserializer, de};

use super::config::Reason;
use crate::CliError;

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

const SETTINGS_LIMIT: u64 = 64 * 1024;

// The fields form the allowlist. Besides the permission keys, agy 1.5.30
// writes presentation keys by default. `colorScheme` and `model` only select a
// theme and the default model. `trustedWorkspaces` only gates workspace-local
// hooks, agents, plugins and skills, whose directories the workspace check in
// `config` already requires to be absent. `statusLine.command` would run a
// command, so it must be empty. `useG1Credits` is admitted only as false:
// `agy acp` has no per-process settings override, so credits stay off by
// admission, and the absent key keeps the vendor default of off.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    #[serde(rename = "$schema")]
    _schema: String,
    #[serde(rename(deserialize = "agentMode"))]
    agent_mode: String,
    #[serde(rename(deserialize = "toolPermission"))]
    tool_permission: String,
    #[serde(deserialize_with = "deserialize_object")]
    permissions: PermissionRules,
    #[serde(rename(deserialize = "colorScheme"))]
    _color_scheme: String,
    #[serde(rename(deserialize = "model"))]
    _model: String,
    #[serde(
        rename(deserialize = "statusLine"),
        deserialize_with = "deserialize_object"
    )]
    status_line: StatusLine,
    #[serde(rename(deserialize = "trustedWorkspaces"))]
    _trusted_workspaces: Vec<String>,
    #[serde(rename(deserialize = "useG1Credits"))]
    use_g1_credits: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StatusLine {
    #[serde(rename = "type")]
    _kind: String,
    command: String,
    #[serde(rename = "enabled")]
    _enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            _schema: String::new(),
            agent_mode: String::new(),
            tool_permission: "request-review".into(),
            permissions: PermissionRules::default(),
            _color_scheme: String::new(),
            _model: String::new(),
            status_line: StatusLine::default(),
            _trusted_workspaces: Vec::new(),
            use_g1_credits: false,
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
        Err(_) => return Err(Reason::SettingsFile.error()),
    };
    let mut input = serde_json::Deserializer::from_slice(&bytes);
    let settings: Settings =
        deserialize_object(&mut input).map_err(|_| Reason::SettingsSchema.error())?;
    input.end().map_err(|_| Reason::SettingsSchema.error())?;
    if matches!(settings.agent_mode.as_str(), "" | "plan")
        && matches!(
            settings.tool_permission.as_str(),
            "request-review" | "strict" | "always-proceed"
        )
        && settings.permissions.allow.is_empty()
        && settings.status_line.command.is_empty()
        && !settings.use_g1_credits
    {
        Ok(())
    } else {
        Err(Reason::SettingsValue.error())
    }
}
