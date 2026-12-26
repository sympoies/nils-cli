//! A Claude config directory also owns its conversation history. Keep it outside
//! disposable session storage, and never switch an existing conversation's root.
use crate::{
    CliContext, CliError, SessionRecord, claude_account, runtime_environment::provider_facts,
    runtime_extra_string, session_agent_profile, session_effective_uid,
    session_provider_config_dir,
};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const KEY: &str = "local_claude_config_dir";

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

pub(super) fn directory(record: &SessionRecord) -> Option<PathBuf> {
    runtime_extra_string(record, KEY).map(PathBuf::from)
}

fn local(record: &SessionRecord) -> bool {
    record.agent == "claude"
        && session_agent_profile(record).is_none()
        && provider_facts::custom_claude_endpoint(&record.agent_args)
}

fn private_dir(path: &Path) -> Result<(), CliError> {
    let meta = fs::symlink_metadata(path).map_err(|_| unavailable())?;
    if !meta.is_dir() || meta.uid() != session_effective_uid() || meta.mode() & 0o777 != 0o700 {
        return Err(unavailable());
    }
    Ok(())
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
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join("settings.json"))
        .and_then(|mut file| file.write_all(&settings))
        .map_err(|_| unavailable())?;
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
    let file = fs::symlink_metadata(dir.join("settings.json")).map_err(|_| unavailable())?;
    if !file.is_file()
        || file.uid() != session_effective_uid()
        || file.nlink() != 1
        || file.mode() & 0o777 != 0o600
    {
        return Err(unavailable());
    }
    Ok(())
}
