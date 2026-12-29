//! A Claude config directory also owns its conversation history. Keep it outside
//! disposable session storage, and never switch an existing conversation's root.
use crate::{
    CliContext, CliError, SessionRecord, claude_account, runtime_environment::provider_facts,
    runtime_extra_string, session_agent_profile, session_effective_uid,
    session_provider_config_dir,
};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const KEY: &str = "local_claude_config_dir";

#[cfg(test)]
mod tests;

fn unavailable() -> CliError {
    CliError::runtime(
        "local-claude-config-unavailable",
        "local Claude requires a private settings directory for this conversation",
        None,
    )
}

pub(crate) fn account_conflict() -> CliError {
    CliError::usage(
        "local-claude-account-conflict",
        "a custom Claude endpoint requires a session without an account",
        None,
    )
}

pub(crate) fn directory(record: &SessionRecord) -> Option<PathBuf> {
    runtime_extra_string(record, KEY).map(PathBuf::from)
}

fn local(record: &SessionRecord) -> bool {
    record.agent == "claude"
        && session_agent_profile(record).is_none()
        && provider_facts::custom_claude_endpoint(&record.agent_args)
}

pub(crate) fn ensure_switch_allowed(record: &SessionRecord) -> Result<(), CliError> {
    // The private root stays pinned even when the ambient endpoint changes.
    if directory(record).is_some() || local(record) {
        return Err(account_conflict());
    }
    Ok(())
}

fn main_repository(folder: &Path) -> Option<PathBuf> {
    // Ask Git for the physical checkout without inherited repository overrides.
    let mut git = Command::new("/usr/bin/git");
    git.current_dir(folder)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ]);
    let output =
        crate::run_output_with_timeout_and_strict_cap(git, Duration::from_secs(5), 65536).ok()?;
    if !output.status.success() {
        return None;
    }
    let mut paths = std::str::from_utf8(&output.stdout)
        .ok()?
        .split_terminator('\n')
        .map(Path::new);
    let checkout = paths.next()?;
    let admin = paths.next()?;
    let common = paths.next()?;
    if paths.next().is_some()
        || !folder.starts_with(checkout)
        || !common.ends_with(".git")
        || common.canonicalize().ok()? != common
    {
        return None;
    }
    let marker = checkout.join(".git");
    let meta = fs::symlink_metadata(&marker).ok()?;
    if meta.is_dir() {
        return (admin == common && marker == common).then(|| checkout.to_owned());
    }

    // A gitfile is only a claim. Require the main repository's own registration
    // to point back to this checkout, even if the gitfile was copied verbatim.
    if !meta.is_file()
        || meta.nlink() != 1
        || admin.parent()? != common.join("worktrees")
        || admin.canonicalize().ok()? != admin
    {
        return None;
    }
    let backlink = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(admin.join("gitdir"))
        .ok()?;
    let meta = backlink.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > 65536 {
        return None;
    }
    let registered = io::read_to_string(backlink).ok()?;
    let path = admin.join(registered.trim_end_matches(['\r', '\n']));
    if nils_common::fs::normalize_path(&path) != marker || path.canonicalize().ok()? != marker {
        return None;
    }
    Some(common.parent()?.to_owned())
}

/// Unit tests that leave `HOME` alone never read the developer's own files.
fn user_home() -> Option<PathBuf> {
    #[cfg(test)]
    if nils_test_support::hermetic::is_ambient("HOME") {
        return None;
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    home.is_absolute().then_some(home)
}

fn trusted_folder(cwd: &str) -> Option<String> {
    let home = user_home()?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(home.join(".claude.json"))
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.uid() != session_effective_uid()
        || meta.nlink() != 1
        || meta.mode() & 0o022 != 0
    {
        return None;
    }
    let source: Value = serde_json::from_reader(io::BufReader::new(file)).ok()?;
    let folder = fs::canonicalize(cwd)
        .ok()?
        .into_os_string()
        .into_string()
        .ok()?;
    let accepted = |key: &str| source["projects"][key]["hasTrustDialogAccepted"] == true;
    if accepted(&folder) || accepted(main_repository(Path::new(&folder))?.to_str()?) {
        Some(folder)
    } else {
        None
    }
}

fn initial_state(cwd: &str) -> Value {
    // Claude Code 2.1.354 prompts for onboarding and auto mode in a new
    // config directory. Seed only the working folder's decision, never the
    // source project object or any account data.
    let mut state = json!({"hasCompletedOnboarding":true,"hasSeenAutoDefaultNotice":true});
    if let Some(folder) = trusted_folder(cwd) {
        state["projects"] = json!({(folder):{"hasTrustDialogAccepted":true}});
    }
    state
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|_| unavailable())
}

fn private_dir(path: &Path) -> Result<(), CliError> {
    let meta = fs::symlink_metadata(path).map_err(|_| unavailable())?;
    if !meta.is_dir() || meta.uid() != session_effective_uid() || meta.mode() & 0o777 != 0o700 {
        return Err(unavailable());
    }
    Ok(())
}

/// History outlives the session record. Discover the retained directories on
/// each catalog refresh, without requiring settings or creating any files.
pub(crate) fn project_roots(state_dir: &Path) -> impl Iterator<Item = PathBuf> {
    let parent = state_dir.join("local-claude");
    private_dir(&parent)
        .ok()
        .and_then(|()| fs::read_dir(parent).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| projects(&entry.path()))
}

/// Check a pinned root without enumerating unrelated conversations.
pub(crate) fn project_root(state_dir: &Path, dir: &Path) -> Option<PathBuf> {
    let parent = state_dir.join("local-claude");
    if dir.parent()? != parent {
        return None;
    }
    private_dir(&parent).ok()?;
    projects(dir)
}

fn projects(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?.to_str()?;
    if uuid::Uuid::parse_str(name).ok()?.to_string() != name {
        return None;
    }
    private_dir(dir).ok()?;
    let projects = dir.join("projects");
    let meta = fs::symlink_metadata(&projects).ok()?;
    (meta.is_dir() && meta.uid() == session_effective_uid()).then_some(projects)
}

pub(crate) fn prepare(context: &CliContext, record: &mut SessionRecord) -> Result<(), CliError> {
    if !local(record) {
        return Ok(());
    }
    if claude_account::has_binding_state(record) || session_provider_config_dir(record).is_some() {
        return Err(account_conflict());
    }
    let parent = context.state_dir.join("local-claude");
    match fs::DirBuilder::new().mode(0o700).create(&parent) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(unavailable()),
    }
    private_dir(&parent)?;
    let settings = agent_hook::setup::claude_session_settings().map_err(|_| unavailable())?;
    let runtime = record.runtime.as_mut().ok_or_else(unavailable)?;
    let dir = parent.join(uuid::Uuid::new_v4().to_string());
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|_| unavailable())?;
    write_private(&dir.join("settings.json"), &settings)?;
    let state = initial_state(&record.cwd);
    write_private(&dir.join(".claude.json"), state.to_string().as_bytes())?;
    runtime.extra.insert(
        KEY.into(),
        serde_json::json!(dir.to_str().ok_or_else(unavailable)?),
    );
    Ok(())
}

/// Check before restart stops the pane and again on the path into tmux.
pub(crate) fn validate(state_dir: &Path, record: &SessionRecord) -> Result<(), CliError> {
    let Some(dir) = directory(record) else {
        if local(record) {
            return Err(unavailable());
        }
        return Ok(());
    };
    let parent = state_dir.join("local-claude");
    // Ambient launch values may change on resume. The conversation still
    // belongs to the directory chosen at creation.
    if record.agent != "claude"
        || session_agent_profile(record).is_some()
        || !dir.is_absolute()
        || dir.parent() != Some(parent.as_path())
        || !dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| uuid::Uuid::parse_str(name).is_ok())
        || claude_account::has_binding_state(record)
    {
        return Err(unavailable());
    }
    private_dir(&parent)?;
    private_dir(&dir)?;
    for name in ["settings.json", ".claude.json"] {
        let file = fs::symlink_metadata(dir.join(name)).map_err(|_| unavailable())?;
        if !file.is_file()
            || file.uid() != session_effective_uid()
            || file.nlink() != 1
            || file.mode() & 0o777 != 0o600
        {
            return Err(unavailable());
        }
    }
    Ok(())
}

/// Give the private directory the user's global instructions. Run after
/// `validate`: it adds missing links and never replaces an existing entry.
pub(crate) fn link_global_instructions(record: &SessionRecord) -> Result<(), CliError> {
    let (Some(dir), Some(home)) = (directory(record), user_home()) else {
        return Ok(());
    };
    for name in ["CLAUDE.md", "rules"] {
        let source = home.join(".claude").join(name);
        // A missing source adds nothing, not even a dangling link.
        if !source.exists() {
            continue;
        }
        match symlink(&source, dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(unavailable()),
        }
    }
    Ok(())
}
