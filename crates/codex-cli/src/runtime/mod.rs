use std::io::Write;
use std::path::PathBuf;

use nils_common::env as shared_env;
use nils_common::provider_runtime;

use crate::auth as codex_auth;
use crate::auth::remote::{ENV_AUTH_REMOTE_NAME, ENV_AUTH_REMOTE_SSH};
use crate::provider_profile::CODEX_PROVIDER_PROFILE;

mod agent_mode;
mod child_home;
mod commit_message;
mod isolated;
mod skill_policy;
mod supervisor;

pub(crate) use child_home::original_codex_home;

pub use agent_mode::{AgentCommandProfile, AgentRuntimeMode, AgentRuntimeOptions};
pub use isolated::{
    GeneratedCommitMessage, doctor_isolated, exec_isolated, generate_commit_message,
};
pub use supervisor::{DISABLED_FEATURES, SupervisorError, SupervisorHome};

pub use nils_common::provider_runtime::ExecOptions;
pub use nils_common::provider_runtime::{
    CoreError, CoreErrorCategory, ProviderCategoryHint, auth, json, jwt,
};

pub fn config_snapshot() -> provider_runtime::config::RuntimeConfig {
    let mut snapshot = provider_runtime::config::snapshot(&CODEX_PROVIDER_PROFILE);
    snapshot.model = crate::config::effective_model();
    snapshot
}

pub fn resolve_secret_dir() -> Option<PathBuf> {
    provider_runtime::paths::resolve_secret_dir(&CODEX_PROVIDER_PROFILE)
}

pub fn resolve_auth_file() -> Option<PathBuf> {
    provider_runtime::paths::resolve_auth_file(&CODEX_PROVIDER_PROFILE)
}

pub fn resolve_secret_cache_dir() -> Option<PathBuf> {
    provider_runtime::paths::resolve_secret_cache_dir(&CODEX_PROVIDER_PROFILE)
}

pub fn resolve_feature_dir() -> Option<PathBuf> {
    provider_runtime::paths::resolve_feature_dir(&CODEX_PROVIDER_PROFILE)
}

pub fn resolve_script_dir() -> Option<PathBuf> {
    provider_runtime::paths::resolve_script_dir()
}

pub fn resolve_zdotdir() -> Option<PathBuf> {
    provider_runtime::paths::resolve_zdotdir()
}

pub fn require_allow_dangerous(caller: Option<&str>, stderr: &mut impl Write) -> bool {
    provider_runtime::exec::require_allow_dangerous(&CODEX_PROVIDER_PROFILE, caller, stderr)
}

pub fn allow_dangerous_status(caller: Option<&str>) -> (bool, Option<String>) {
    provider_runtime::exec::allow_dangerous_status(&CODEX_PROVIDER_PROFILE, caller)
}

pub fn check_allow_dangerous(caller: Option<&str>) -> Result<(), CoreError> {
    provider_runtime::exec::check_allow_dangerous(&CODEX_PROVIDER_PROFILE, caller)
}

pub fn exec_dangerous(prompt: &str, caller: &str, stderr: &mut impl Write) -> i32 {
    exec_dangerous_with_options(prompt, caller, stderr, ExecOptions::default())
}

pub fn exec_dangerous_with_options(
    prompt: &str,
    caller: &str,
    stderr: &mut impl Write,
    options: ExecOptions,
) -> i32 {
    if prompt.is_empty() {
        return provider_runtime::exec::exec_dangerous_with_options(
            &CODEX_PROVIDER_PROFILE,
            prompt,
            caller,
            stderr,
            options,
        );
    }
    if !require_allow_dangerous(Some(caller), stderr) {
        return 1;
    }

    let effective_options = ExecOptions {
        ephemeral: options.ephemeral || shared_env::env_truthy("CODEX_CLI_EPHEMERAL_ENABLED"),
    };
    if let Err(message) = refresh_remote_auth_before_exec() {
        let _ = writeln!(stderr, "{message}");
        return 1;
    }
    provider_runtime::exec::exec_dangerous_with_options_and_model(
        &CODEX_PROVIDER_PROFILE,
        prompt,
        caller,
        stderr,
        effective_options,
        Some(&crate::config::effective_model()),
    )
}

pub(crate) fn refresh_remote_auth_before_exec() -> Result<(), String> {
    if std::env::var(ENV_AUTH_REMOTE_SSH)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .is_none()
        && std::env::var(ENV_AUTH_REMOTE_NAME)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .is_none()
    {
        return Ok(());
    }

    // Transport and configuration failures keep the existing offline fallback.
    // A refusal to protect a login must never launch a command under it.
    use codex_auth::remote;
    if let Some(target) = resolve_auth_file()
        && let Ok(Some(config)) = remote::configured_pull_for_target_from_env(&target)
        && let Err(err) =
            remote::pull_access_only_to_active(&config.ssh, &config.name, config.refresh, false)
        && err.code == remote::PROTECTION_FAILED
    {
        return Err(format!("{}: {}", err.code, err.message));
    }
    Ok(())
}
