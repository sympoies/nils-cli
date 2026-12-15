//! Admission for the provider configuration surfaces used by agy 1.5.30.
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::settings;
use crate::{CliContext, CliError};

const WORKSPACE_CUSTOMIZATIONS: &[&str] = &[".agents", ".agent", "_agents", "_agent"];
const GLOBAL_CUSTOMIZATIONS: &[&str] = &["hooks.json", "plugins.json", "agents.json"];
const GLOBAL_EXTENSION_DIRS: &[&str] = &["plugins", "agents"];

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
        // agy 1.5.30 writes an empty default mcp_config.json on every run
        // (#4756): admit only that exact default shape, never a declared server.
        require_empty_default(&global.join("mcp_config.json"))?;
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
        settings::verify(&app_data.join("settings.json"))?;
    }
    Ok(())
}

/// Admit the settings file again while a bridge runs, before each prompt.
/// agy rewrites it itself, and `useG1Credits: true` must never reach a prompt.
pub(super) fn reverify_settings(home: &Path) -> Result<(), CliError> {
    settings::verify(&home.join(".gemini/antigravity-cli/settings.json"))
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

/// Admit the empty default `mcp_config.json` agy 1.5.30 writes on every run
/// (#4756): a 0-byte regular file the calling user owns and nobody else can
/// write. Any other shape or content, including `{}`, stays refused.
fn require_empty_default(path: &Path) -> Result<(), CliError> {
    let Some(metadata) = optional_metadata(path)? else {
        return Ok(());
    };
    // SAFETY: geteuid has no preconditions.
    if metadata.is_file()
        && metadata.len() == 0
        && metadata.uid() == unsafe { libc::geteuid() }
        && metadata.mode() & 0o022 == 0
    {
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
