//! Admission for the provider configuration surfaces used by agy 1.5.30.
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::{LaunchProfile, settings};
use crate::{CliContext, CliError};

const WORKSPACE_CUSTOMIZATIONS: &[&str] = &[".agents", ".agent", "_agents", "_agent"];
const GLOBAL_CUSTOMIZATIONS: &[&str] = &[
    "hooks.json",
    "mcp_config.json",
    "plugins.json",
    "agents.json",
];
const GLOBAL_EXTENSION_DIRS: &[&str] = &["plugins", "agents"];

pub(super) fn unverified() -> CliError {
    CliError::data(
        "agy-restricted-config-unverified",
        "agy inherited configuration could not be admitted for restricted launch",
        None,
    )
}

pub(super) fn profile_unverified(profile: LaunchProfile) -> CliError {
    match profile {
        LaunchProfile::Restricted => unverified(),
        LaunchProfile::Autonomous => CliError::data(
            "agy-autonomous-config-unverified",
            "agy inherited configuration could not be admitted for autonomous launch",
            None,
        ),
    }
}

pub(super) fn verify<'a>(
    context: &CliContext,
    cwd: &'a Path,
    home: &Path,
    profile: LaunchProfile,
) -> Result<&'a Path, CliError> {
    let workspace = verify_workspace(context, cwd).map_err(|_| profile_unverified(profile))?;
    if profile == LaunchProfile::Autonomous
        && workspace.is_none_or(|workspace| home.starts_with(workspace))
    {
        return Err(profile_unverified(profile));
    }
    verify_home(home, profile).map_err(|_| profile_unverified(profile))?;
    Ok(workspace.unwrap_or(cwd))
}

fn verify_workspace<'a>(context: &CliContext, cwd: &'a Path) -> Result<Option<&'a Path>, CliError> {
    if cwd.canonicalize().map_err(|_| unverified())? != cwd {
        return Err(unverified());
    }
    for directory in cwd.ancestors() {
        for name in WORKSPACE_CUSTOMIZATIONS {
            verify_customization_dir(&directory.join(name), directory)?;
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
            require_absent(&directory.join(".gemini/config.json"))?;
            return Ok(Some(directory));
        }
    }
    require_absent(&cwd.join(".gemini/config.json"))?;
    Ok(None)
}

/// Nesting and entry caps for the customization scan; a larger tree is not
/// admitted rather than scanned.
const MAX_DEPTH: usize = 6;
const MAX_ENTRIES: usize = 4096;

/// A workspace customization directory may hold what agy reads as
/// instructions (`AGENTS.md`, `rules/`, `skills/`, and other files it ignores).
/// It must not hold what adds hooks, MCP servers, plugins or agents, at any
/// depth. The empty MCP default is allowed only in the personal configuration.
/// Links must be files that stay inside `boundary`.
fn verify_customization_dir(path: &Path, boundary: &Path) -> Result<(), CliError> {
    let Some(metadata) = optional_metadata(path)? else {
        return Ok(());
    };
    if !metadata.is_dir() {
        return Err(unverified());
    }
    for name in GLOBAL_EXTENSION_DIRS {
        require_empty_or_absent_dir(&path.join(name))?;
    }
    let boundary = boundary.canonicalize().map_err(|_| unverified())?;
    let mut seen = 0;
    scan_customization(path, &boundary, 0, &mut seen)
}

fn scan_customization(
    dir: &Path,
    boundary: &Path,
    depth: usize,
    seen: &mut usize,
) -> Result<(), CliError> {
    if depth > MAX_DEPTH {
        return Err(unverified());
    }
    for entry in fs::read_dir(dir).map_err(|_| unverified())? {
        let entry = entry.map_err(|_| unverified())?;
        *seen += 1;
        if *seen > MAX_ENTRIES {
            return Err(unverified());
        }
        let name = entry.file_name();
        if GLOBAL_CUSTOMIZATIONS.iter().any(|exec| name == **exec) {
            return Err(unverified());
        }
        let path = entry.path();
        let metadata = path.symlink_metadata().map_err(|_| unverified())?;
        if metadata.is_dir() {
            scan_customization(&path, boundary, depth + 1, seen)?;
        } else if metadata.file_type().is_symlink() {
            let target = path.canonicalize().map_err(|_| unverified())?;
            if !target.starts_with(boundary)
                || !target.is_file()
                || names_refused_entry(&target, boundary)
            {
                return Err(unverified());
            }
        } else if !metadata.is_file() {
            return Err(unverified());
        }
    }
    Ok(())
}

/// A link into a refused entry would load it through an instruction path.
fn names_refused_entry(path: &Path, boundary: &Path) -> bool {
    path.strip_prefix(boundary)
        .unwrap_or(path)
        .components()
        .any(|part| {
            let name = part.as_os_str();
            GLOBAL_CUSTOMIZATIONS
                .iter()
                .chain(GLOBAL_EXTENSION_DIRS)
                .any(|refused| name == *refused)
        })
}

fn require_empty_or_absent_dir(path: &Path) -> Result<(), CliError> {
    let Some(metadata) = optional_metadata(path)? else {
        return Ok(());
    };
    if metadata.is_dir()
        && fs::read_dir(path)
            .map_err(|_| unverified())?
            .next()
            .is_none()
    {
        Ok(())
    } else {
        Err(unverified())
    }
}

fn verify_home(home: &Path, profile: LaunchProfile) -> Result<(), CliError> {
    require_owned_directory(home)?;
    let gemini = home.join(".gemini");
    if !optional_owned_directory(&gemini)? {
        return Ok(());
    }
    let global = gemini.join("config");
    if optional_owned_directory(&global)? {
        for &name in GLOBAL_CUSTOMIZATIONS {
            if name == "mcp_config.json" {
                require_empty_default(&global.join(name))?;
            } else {
                require_absent(&global.join(name))?;
            }
        }
        for name in GLOBAL_EXTENSION_DIRS {
            let path = global.join(name);
            if optional_owned_directory(&path)? {
                require_empty_or_absent_dir(&path)?;
            }
        }
    }
    let app_data = gemini.join("antigravity-cli");
    if optional_owned_directory(&app_data)? {
        settings::verify(&app_data.join("settings.json"), profile)?;
    }
    Ok(())
}

/// Admit the settings file again while a bridge runs, before each prompt.
/// agy rewrites it itself, and `useG1Credits: true` must never reach a prompt.
pub(super) fn reverify_settings(home: &Path, profile: LaunchProfile) -> Result<(), CliError> {
    if profile == LaunchProfile::Autonomous {
        // Recheck ownership of parent directories before opening settings.
        // The same check also refuses home customizations added since launch.
        verify_home(home, profile).map_err(|_| profile_unverified(profile))
    } else {
        settings::verify(&home.join(".gemini/antigravity-cli/settings.json"), profile)
    }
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
