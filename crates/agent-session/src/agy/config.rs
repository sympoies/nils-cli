//! Admission for the provider configuration surfaces used by agy 1.5.22.
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde::Deserialize;

use crate::{CliContext, CliError};

const WORKSPACE_CUSTOMIZATIONS: &[&str] = &[".agents", ".agent", "_agents", "_agent"];
const GLOBAL_CUSTOMIZATIONS: &[&str] = &[
    "hooks.json",
    "mcp_config.json",
    "plugins.json",
    "agents.json",
];
const GLOBAL_EXTENSION_DIRS: &[&str] = &["plugins", "agents"];
const SETTINGS_LIMIT: u64 = 64 * 1024;

pub(super) fn unverified() -> CliError {
    CliError::data(
        "agy-restricted-config-unverified",
        "agy inherited configuration could not be admitted for restricted launch",
        None,
    )
}

pub(super) fn verify(context: &CliContext, cwd: &Path, home: &Path) -> Result<(), CliError> {
    verify_workspace(context, cwd)?;
    verify_home(home)
}

fn verify_workspace(context: &CliContext, cwd: &Path) -> Result<(), CliError> {
    if cwd.canonicalize().map_err(|_| unverified())? != cwd {
        return Err(unverified());
    }
    for directory in cwd.ancestors() {
        for name in WORKSPACE_CUSTOMIZATIONS {
            require_absent(&directory.join(name))?;
        }
        if let Some(marker) = optional_metadata(&directory.join(".git"))? {
            if !(marker.is_dir() || marker.is_file()) {
                return Err(unverified());
            }
            let state = crate::runtime_environment::worktree_lifecycle_state_home(context)
                .map_err(|_| unverified())?;
            let root =
                crate::resolve_worktree_lifecycle_root(&state, cwd).map_err(|_| unverified())?;
            if root.as_deref() != Some(directory) {
                return Err(unverified());
            }
            return require_absent(&directory.join(".gemini/config.json"));
        }
    }
    require_absent(&cwd.join(".gemini/config.json"))
}

fn verify_home(home: &Path) -> Result<(), CliError> {
    require_owned_directory(home)?;
    let gemini = home.join(".gemini");
    if !optional_owned_directory(&gemini)? {
        return Ok(());
    }
    let global = gemini.join("config");
    if optional_owned_directory(&global)? {
        for name in GLOBAL_CUSTOMIZATIONS {
            require_absent(&global.join(name))?;
        }
        for name in GLOBAL_EXTENSION_DIRS {
            let path = global.join(name);
            if optional_owned_directory(&path)?
                && fs::read_dir(&path)
                    .map_err(|_| unverified())?
                    .next()
                    .is_some()
            {
                return Err(unverified());
            }
        }
    }
    let app_data = gemini.join("antigravity-cli");
    if optional_owned_directory(&app_data)? {
        verify_settings(&app_data.join("settings.json"))?;
    }
    Ok(())
}

fn optional_metadata(path: &Path) -> Result<Option<Metadata>, CliError> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(unverified()),
    }
}

fn require_absent(path: &Path) -> Result<(), CliError> {
    if optional_metadata(path)?.is_none() {
        Ok(())
    } else {
        Err(unverified())
    }
}

fn optional_owned_directory(path: &Path) -> Result<bool, CliError> {
    let Some(metadata) = optional_metadata(path)? else {
        return Ok(false);
    };
    // SAFETY: geteuid has no preconditions.
    if metadata.is_dir()
        && metadata.uid() == unsafe { libc::geteuid() }
        && metadata.mode() & 0o022 == 0
    {
        Ok(true)
    } else {
        Err(unverified())
    }
}

fn require_owned_directory(path: &Path) -> Result<(), CliError> {
    if optional_owned_directory(path)? {
        Ok(())
    } else {
        Err(unverified())
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RestrictedSettings {
    #[serde(rename = "$schema")]
    _schema: String,
    // These names belong to vendor settings input. The settings type never
    // serializes an agent-session envelope.
    #[serde(rename(deserialize = "agentMode"))]
    agent_mode: String,
    #[serde(rename(deserialize = "toolPermission"))]
    tool_permission: String,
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

fn verify_settings(path: &Path) -> Result<(), CliError> {
    // Only the vendor's owner-private settings file is opened. The shared
    // reader refuses links and non-regular files and caps input before parsing.
    let bytes = match crate::coordination::read_private_file(path, SETTINGS_LIMIT) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(unverified()),
    };
    let settings: RestrictedSettings = serde_json::from_slice(&bytes).map_err(|_| unverified())?;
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
