//! Installation token request fields and the proof required before returning a token.
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::error::CommandError;

#[derive(Default, Serialize)]
pub struct TokenLimits<'a> {
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    repositories: &'a [String],
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    permissions: BTreeMap<&'a str, &'a str>,
}

impl<'a> TokenLimits<'a> {
    pub fn parse(
        repositories: &'a [String],
        permissions: &'a [String],
    ) -> Result<Self, CommandError> {
        if repositories.len() > 500 {
            return Err(CommandError::usage(
                "invalid-repository",
                "--repository accepts at most 500 repositories",
            ));
        }
        let mut seen = BTreeSet::new();
        for name in repositories {
            if matches!(name.as_str(), "" | "." | "..")
                || name.len() > 100
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
                || !seen.insert(name.to_ascii_lowercase())
            {
                return Err(CommandError::usage(
                    "invalid-repository",
                    "--repository requires a unique repository name without an owner",
                ));
            }
        }

        let mut grants = BTreeMap::new();
        for pair in permissions {
            let invalid = || {
                CommandError::usage(
                    "invalid-permission",
                    "--permission requires a unique name and valid level, for example actions=read",
                )
            };
            let (name, level) = pair.split_once('=').ok_or_else(invalid)?;
            if !name.starts_with(|c: char| c.is_ascii_lowercase())
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                || !valid_level(name, level)
                || grants.insert(name, level).is_some()
            {
                return Err(invalid());
            }
        }
        Ok(Self {
            repositories,
            permissions: grants,
        })
    }

    pub(super) fn requested(&self) -> Option<&'static str> {
        match (self.repositories.is_empty(), self.permissions.is_empty()) {
            (true, true) => None,
            (false, true) => Some("repository"),
            (true, false) => Some("permission"),
            (false, false) => Some("repository and permission"),
        }
    }

    pub(super) fn verify(&self, response: &Value) -> Result<(), CommandError> {
        if !self.repositories.is_empty() {
            let mismatch = || {
                CommandError::unavailable(
                    "repository-limit",
                    "token response does not confirm the requested repository limit",
                )
            };
            let mut remaining: BTreeSet<_> = self
                .repositories
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect();
            let repositories = response["repositories"].as_array().ok_or_else(mismatch)?;
            if response
                .get("repository_selection")
                .is_some_and(|s| s != "selected")
            {
                return Err(mismatch());
            }
            for repo in repositories {
                let name = repository_name(repo).ok_or_else(mismatch)?;
                if !remaining.remove(&name.to_ascii_lowercase()) {
                    return Err(mismatch());
                }
            }
            if !remaining.is_empty() {
                return Err(mismatch());
            }
        }
        if !self.permissions.is_empty() {
            let mismatch = || {
                CommandError::unavailable(
                    "permission-limit",
                    "token response does not confirm the requested permission limit",
                )
            };
            let granted = response["permissions"].as_object().ok_or_else(mismatch)?;
            if self
                .permissions
                .iter()
                .any(|(name, level)| granted.get(*name).and_then(Value::as_str) != Some(*level))
                || granted.iter().any(|(name, level)| {
                    !self.permissions.contains_key(name.as_str())
                        && !(name == "metadata" && level == "read")
                })
            {
                return Err(mismatch());
            }
        }
        Ok(())
    }
}

fn repository_name(repo: &Value) -> Option<&str> {
    let Some(full) = repo.get("full_name") else {
        return repo["name"].as_str();
    };
    let (owner, name) = full.as_str()?.split_once('/')?;
    if owner.is_empty()
        || (repo.get("name").is_some() && !repo["name"].as_str()?.eq_ignore_ascii_case(name))
    {
        return None;
    }
    Some(name)
}

// The installation token endpoint permits admin only on these permissions.
fn valid_level(name: &str, level: &str) -> bool {
    match level {
        "read" => !matches!(name, "workflows" | "profile"),
        "write" => !matches!(
            name,
            "organization_copilot_requests" | "organization_events" | "organization_plan"
        ),
        "admin" => matches!(
            name,
            "repository_projects"
                | "organization_projects"
                | "organization_custom_properties"
                | "organization_external_properties_for_repos"
                | "enterprise_custom_properties_for_organizations"
        ),
        _ => false,
    }
}
