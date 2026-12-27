//! Admission for the provider configuration surfaces used by agy 1.5.30.
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::settings;
use crate::{CliContext, CliError};

const WORKSPACE_CUSTOMIZATIONS: &[&str] = &[".agents", ".agent", "_agents", "_agent"];
const GLOBAL_CUSTOMIZATIONS: &[&str] = &[
    "hooks.json",
    "mcp_config.json",
    "plugins.json",
    "agents.json",
];
const GLOBAL_EXTENSION_DIRS: &[&str] = &["plugins", "agents"];

pub(super) const CODE: &str = "agy-autonomous-config-unverified";

/// Only these fixed diagnostics cross the held bridge. Neither paths from the
/// filesystem nor parser errors (which can contain settings) are forwarded.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub(super) enum Reason {
    CwdNotCanonical,
    OutsideGitCheckout,
    CheckoutUnverified,
    WorkspaceCustomization,
    WorkspaceScan,
    RepositoryConfig,
    HomeUnavailable,
    HomeInWorkspace,
    PersonalCustomization,
    DirectoryPermissions,
    PathUnreadable,
    SettingsFile,
    SettingsSchema,
    SettingsValue,
}

impl Reason {
    pub(super) fn error(self) -> CliError {
        let message = match self {
            Self::CwdNotCanonical => {
                "agy requires a canonical working directory. Use an existing, fully resolved path."
            }
            Self::OutsideGitCheckout => {
                "The working directory is outside a Git checkout. Start agy inside a Git checkout."
            }
            Self::CheckoutUnverified => {
                "agy could not verify the checkout root. Check the .git entry and run git rev-parse --show-toplevel."
            }
            Self::WorkspaceCustomization => {
                "agy found a workspace customization. To launch, remove hooks, MCP servers, plugins and agents from .agents, .agent, _agents and _agent."
            }
            Self::WorkspaceScan => {
                "agy could not verify workspace customizations. Check directory access, nesting, entry counts and symlink targets."
            }
            Self::RepositoryConfig => {
                "agy refuses the repository's .gemini/config.json redirect. Use a checkout without that file."
            }
            Self::HomeUnavailable => {
                "agy could not resolve the provider home. Use an existing home with an absolute path."
            }
            Self::HomeInWorkspace => {
                "The agy provider home is inside the checkout. Use a checkout that does not contain the provider home."
            }
            Self::PersonalCustomization => {
                "agy refused personal customizations. Check ~/.gemini/config for hooks, plugins, agents or a nonempty or unsafe mcp_config.json."
            }
            Self::DirectoryPermissions => {
                "agy requires provider directories owned by the current user. Check ownership and remove group and other write access."
            }
            Self::PathUnreadable => {
                "agy could not inspect a configuration path. Check access to the checkout and provider home."
            }
            Self::SettingsFile => {
                "agy could not read settings.json. Use an owner-private regular file of at most 64 KiB without links."
            }
            Self::SettingsSchema => {
                "agy could not parse settings.json. Use a JSON object with supported field types and remove unknown or duplicate keys."
            }
            Self::SettingsValue => {
                "agy refused a settings.json value. Check agentMode and toolPermission, clear permissions.allow and statusLine.command, and disable useG1Credits."
            }
        };
        CliError::data(CODE, message, Some(serde_json::json!(self)))
    }
}

/// Admit the launch configuration and return the repository root the launch
/// works in. The provider home must lie outside it.
pub(super) fn verify<'a>(
    context: &CliContext,
    cwd: &'a Path,
    home: &Path,
) -> Result<&'a Path, CliError> {
    let workspace = verify_workspace(context, cwd)?;
    if home.starts_with(workspace) {
        return Err(Reason::HomeInWorkspace.error());
    }
    verify_home(home)?;
    Ok(workspace)
}

fn verify_workspace<'a>(context: &CliContext, cwd: &'a Path) -> Result<&'a Path, CliError> {
    if cwd
        .canonicalize()
        .map_err(|_| Reason::CwdNotCanonical.error())?
        != cwd
    {
        return Err(Reason::CwdNotCanonical.error());
    }
    for directory in cwd.ancestors() {
        for name in WORKSPACE_CUSTOMIZATIONS {
            verify_customization_dir(&directory.join(name), directory)?;
        }
        if let Some(marker) = optional_metadata(&directory.join(".git"))? {
            if !(marker.is_dir() || marker.is_file()) {
                return Err(Reason::CheckoutUnverified.error());
            }
            let state = crate::runtime_environment::worktree_lifecycle_state_home(context)
                .map_err(|_| Reason::CheckoutUnverified.error())?;
            let root = crate::resolve_worktree_lifecycle_root(&state, cwd)
                .map_err(|_| Reason::CheckoutUnverified.error())?;
            if root.as_deref() != Some(directory) {
                return Err(Reason::CheckoutUnverified.error());
            }
            require_absent(
                &directory.join(".gemini/config.json"),
                Reason::RepositoryConfig,
            )?;
            return Ok(directory);
        }
    }
    Err(Reason::OutsideGitCheckout.error())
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
        return Err(Reason::WorkspaceScan.error());
    }
    for name in GLOBAL_EXTENSION_DIRS {
        require_empty_or_absent_dir(&path.join(name), Reason::WorkspaceCustomization)?;
    }
    let boundary = boundary
        .canonicalize()
        .map_err(|_| Reason::WorkspaceScan.error())?;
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
        return Err(Reason::WorkspaceScan.error());
    }
    for entry in fs::read_dir(dir).map_err(|_| Reason::WorkspaceScan.error())? {
        let entry = entry.map_err(|_| Reason::WorkspaceScan.error())?;
        *seen += 1;
        if *seen > MAX_ENTRIES {
            return Err(Reason::WorkspaceScan.error());
        }
        let name = entry.file_name();
        if GLOBAL_CUSTOMIZATIONS.iter().any(|exec| name == **exec) {
            return Err(Reason::WorkspaceCustomization.error());
        }
        let path = entry.path();
        let metadata = path
            .symlink_metadata()
            .map_err(|_| Reason::WorkspaceScan.error())?;
        if metadata.is_dir() {
            scan_customization(&path, boundary, depth + 1, seen)?;
        } else if metadata.file_type().is_symlink() {
            let target = path
                .canonicalize()
                .map_err(|_| Reason::WorkspaceScan.error())?;
            if !target.starts_with(boundary)
                || !target.is_file()
                || names_refused_entry(&target, boundary)
            {
                return Err(Reason::WorkspaceScan.error());
            }
        } else if !metadata.is_file() {
            return Err(Reason::WorkspaceScan.error());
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

fn require_empty_or_absent_dir(path: &Path, reason: Reason) -> Result<(), CliError> {
    let Some(metadata) = optional_metadata(path)? else {
        return Ok(());
    };
    if metadata.is_dir()
        && fs::read_dir(path)
            .map_err(|_| Reason::PathUnreadable.error())?
            .next()
            .is_none()
    {
        Ok(())
    } else {
        Err(reason.error())
    }
}

fn verify_home(home: &Path) -> Result<(), CliError> {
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
                require_absent(&global.join(name), Reason::PersonalCustomization)?;
            }
        }
        for name in GLOBAL_EXTENSION_DIRS {
            let path = global.join(name);
            if optional_owned_directory(&path)? {
                require_empty_or_absent_dir(&path, Reason::PersonalCustomization)?;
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
/// Recheck ownership of parent directories before opening settings. The same
/// check also refuses home customizations added since launch.
pub(super) fn reverify_settings(home: &Path) -> Result<(), CliError> {
    verify_home(home)
}

fn optional_metadata(path: &Path) -> Result<Option<Metadata>, CliError> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Reason::PathUnreadable.error()),
    }
}

fn require_absent(path: &Path, reason: Reason) -> Result<(), CliError> {
    if optional_metadata(path)?.is_none() {
        Ok(())
    } else {
        Err(reason.error())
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
        Err(Reason::PersonalCustomization.error())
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
        Err(Reason::DirectoryPermissions.error())
    }
}

fn require_owned_directory(path: &Path) -> Result<(), CliError> {
    if optional_owned_directory(path)? {
        Ok(())
    } else {
        Err(Reason::HomeUnavailable.error())
    }
}
