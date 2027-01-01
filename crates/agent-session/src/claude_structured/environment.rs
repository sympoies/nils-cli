//! Exact-name inheritance for both the version probe and the stream child.
use std::{path::Path, process::Command};

use super::Error;
use crate::{CliContext, SessionRecord, coordination};

const INHERITED: &[&str] = &[
    "HOME",
    "PATH",
    "USER",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "SSH_AUTH_SOCK",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "AGENT_RUNTIME_TRUSTED_CLI_ROOT",
];

// Only explicit, validated session settings may select a forge identity or
// change hook policy. Never pick these up from the bridge's parent.
const SESSION_SETTINGS: &[&str] = &[
    "AGENT_RUNTIME_PROJECT_CONTEXT_FILE",
    "AGENT_RUNTIME_PROJECT_READBACK_PATHS",
    "AGENT_RUNTIME_SUPPRESS_MEMORY",
    "AGENT_RUNTIME_SUPPRESS_HEALTH",
    "AGENT_RUNTIME_SUPPRESS_PREFLIGHT",
    "AGENT_RUNTIME_SUPPRESS_FINISH_GATE",
    "AGENT_RUNTIME_TEST_FIRST_EVIDENCE_DIR",
    "AGENT_RUNTIME_SESSION_TMPDIR",
    "FORGE_IDENTITY_PRINCIPAL",
];

pub(super) fn command(
    context: &CliContext,
    record: &SessionRecord,
    path: &Path,
) -> Result<Command, Error> {
    if crate::non_empty_env("ANTHROPIC_BASE_URL").is_some() {
        return Err(Error::Billing);
    }
    let launch = &record.runtime.as_ref().ok_or(Error::Binding)?.launch_id;
    let mut command = Command::new(path);
    command.env_clear().current_dir(&record.cwd);
    for &key in INHERITED {
        if let Some(value) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            command.env(key, value);
        }
    }
    if let Some(dir) = crate::session_effective_provider_config_dir(record) {
        command.env("CLAUDE_CONFIG_DIR", dir);
    }
    let settings = crate::launch_env::from_record(record).map_err(|_| Error::Binding)?;
    for &key in SESSION_SETTINGS {
        if let Some(value) = settings.get(key) {
            command.env(key, value);
        }
    }
    command
        .env("AGENT_SESSION_ID", &record.id)
        .env("AGENT_SESSION_RUNTIME_ID", launch)
        .env("AGENT_SESSION_STATE_DIR", &context.state_dir)
        .env(
            "AGENT_SESSION_COORDINATION_MODE",
            record.coordination_mode.as_str(),
        )
        .env(
            "AGENT_SESSION_BIN",
            crate::current_runtime_helper().map_err(|_| Error::Binding)?,
        )
        .env(
            coordination::CAPABILITY_ENV,
            coordination::capability_path(context, &record.id, launch),
        )
        .env(
            coordination::CHECKPOINT_ENV,
            coordination::checkpoint_path_for_state(&context.state_dir, &record.id, launch),
        );
    Ok(command)
}
