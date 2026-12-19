//! Managed ACP launch for agy: launch, identity, the initial prompt turn, its
//! correlated activity, interrupt, guarded standalone send, mailbox wake and
//! managed resume of a stopped session's recorded conversation. Structured
//! prompts, `start --resume`, restart and clear stay withheld.

mod account;
mod approval;
#[cfg(test)]
mod approval_tests;
mod config;
mod control;
mod delivery;
#[cfg(test)]
mod delivery_tests;
mod launch_probe;
#[cfg(test)]
mod model_tests;
mod permission;
pub(crate) use account::{Launch, bound};
mod profile;
pub use profile::LaunchProfile;
mod protocol;
mod write_approval;
#[cfg(test)]
mod write_approval_tests;
pub(crate) use launch_probe::advertised as launch_advertised;
#[cfg(test)]
mod launch_create_tests;
pub(crate) mod resume;
#[cfg(test)]
mod resume_tests;
mod send;
#[cfg(test)]
pub(crate) mod send_tests;
mod settings;
#[cfg(test)]
mod tests;
mod turn;
#[cfg(test)]
pub(crate) mod turn_tests;
pub(crate) mod wake;
#[cfg(test)]
mod wake_tests;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;

use crate::{AgentKind, CliContext, CliError, ProviderResume, SessionRecord, SpecialKey, cli};

const SOCKET_KEY: &str = "agy_acp_socket";
const MODEL_KEY: &str = "agy_acp_model";
const HOME_KEY: &str = "agy_acp_home";
const BINARY_KEY: &str = "agy_acp_binary";
const VERSION_KEY: &str = "agy_acp_version";
/// The longest installed version text recorded or reported.
const VERSION_LIMIT: usize = 32;
const FLAGS_UNVERIFIED_CODE: &str = "agy-restricted-flags-unverified";
const POLICY_UNVERIFIED_CODE: &str = "agy-restricted-policy-unverified";
/// Runtime record field proving the verified credits state. It is published
/// only after `config::verify` admitted the settings, which refuses
/// `useG1Credits: true` and every unreadable or unparsable settings file.
const CREDITS_KEY: &str = "agy_acp_credits";
const CREDITS_DISABLED: &str = "disabled";
const PROFILE_KEY: &str = "agy_acp_profile";
const PROCESS_KEY: &str = "agy_acp_processes";
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// Deadline for the `agy models` listing probe that admits a configured model.
const MODELS_TIMEOUT: Duration = Duration::from_secs(10);
/// Output cap for the `agy models` listing probe.
const MODELS_LIMIT: usize = 64 * 1024;
const CONTROL_TIMEOUT: Duration = Duration::from_millis(500);
/// Deadline for a dispatched cancellation to meet its terminal response.
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(6);
/// An initial prompt is read whole from the session's private prompt file.
const PROMPT_LIMIT: u64 = 256 * 1024;

fn policy_unverified() -> CliError {
    CliError::data(
        POLICY_UNVERIFIED_CODE,
        "agy restricted launch requires a runnable agy executable",
        None,
    )
}

fn flags_unverified() -> CliError {
    CliError::data(
        FLAGS_UNVERIFIED_CODE,
        "agy acp does not offer the --sandbox flag the restricted launch requires",
        None,
    )
}

/// Inventory #4391 and the N3 decision in #4392 pin the restricted behavior.
/// The selected executable comes from the normal local provider resolution.
fn verified_binary_path(path: &Path) -> Result<PathBuf, CliError> {
    let path = if path.components().count() == 1 {
        path.to_str()
            .and_then(nils_common::process::find_in_path)
            .ok_or_else(policy_unverified)?
    } else {
        path.to_path_buf()
    };
    path.canonicalize().map_err(|_| policy_unverified())
}

/// The additive `agy_create_refusal` capability: `null` while creation is
/// advertised, otherwise the gate's refusal code.
pub(crate) fn create_refusal(advertised: &launch_probe::Advertised) -> serde_json::Value {
    match advertised.refusal {
        Some(code) => json!({ "code": code }),
        None => serde_json::Value::Null,
    }
}

fn provider_home() -> Result<PathBuf, CliError> {
    nils_common::fs::home_dir()
        .filter(|home| home.is_absolute())
        .ok_or_else(policy_unverified)
}

fn child_command(path: &Path, cwd: &Path, home: &Path) -> Command {
    // agy owns authentication under its default home. Do not pass inherited
    // app-data, gemini-dir, permission, plugin or credential environment.
    let mut command = Command::new(path);
    command.env_clear().env("HOME", home).current_dir(cwd);
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command
}

fn binary_identity(path: &Path) -> Result<serde_json::Value, CliError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| policy_unverified())?;
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        return Err(policy_unverified());
    }
    Ok(json!([
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec()
    ]))
}

/// Keep the executable version bounded. Restricted launches report it as
/// metadata, while autonomous admission checks a canonical numeric version.
fn installed_version(path: &Path, cwd: &Path, home: &Path) -> Result<String, CliError> {
    let mut command = child_command(path, cwd, home);
    command.arg("--version");
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, Duration::from_secs(3), 1024)
            .map_err(|_| policy_unverified())?;
    let version = std::str::from_utf8(&output.stdout)
        .map_err(|_| policy_unverified())?
        .trim();
    let version = version.strip_prefix("agy ").unwrap_or(version);
    if output.status.success()
        && !version.is_empty()
        && version.len() <= VERSION_LIMIT
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
    {
        Ok(version.to_string())
    } else {
        Err(policy_unverified())
    }
}

/// The restricted launch runs `acp --sandbox`; refuse an agy whose `acp`
/// help does not list the flag. agy prints help on stderr.
fn verify_launch_flags(path: &Path, cwd: &Path, home: &Path) -> Result<(), CliError> {
    check_launch_flag(path, cwd, home, LaunchProfile::Restricted)
}

fn check_launch_flag(
    path: &Path,
    cwd: &Path,
    home: &Path,
    profile: LaunchProfile,
) -> Result<(), CliError> {
    let refusal = match profile {
        LaunchProfile::Restricted => flags_unverified,
        LaunchProfile::Autonomous => profile::flags_unverified,
    };
    let mut command = child_command(path, cwd, home);
    command.args(["acp", "--help"]);
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, Duration::from_secs(3), 64 * 1024)
            .map_err(|_| refusal())?;
    let lists_flag = [&output.stdout, &output.stderr].iter().any(|stream| {
        String::from_utf8_lossy(stream).lines().any(|line| {
            line.split_whitespace()
                .next()
                .is_some_and(|word| word == profile.launch_flag())
        })
    });
    if lists_flag && (profile == LaunchProfile::Restricted || output.status.success()) {
        Ok(())
    } else {
        Err(refusal())
    }
}

/// Admit the configured model only when the launch host's `agy models`
/// listing carries it verbatim (#4757): the ACP session surface offers model
/// families while the listing carries concrete ids, and model ids stay
/// configuration, never a hard-coded table.
fn verify_model_listed(
    agent_bin: &Path,
    cwd: &Path,
    home: &Path,
    model: &str,
) -> Result<(), CliError> {
    let mut command = child_command(agent_bin, cwd, home);
    command.arg("models");
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, MODELS_TIMEOUT, MODELS_LIMIT)
            .map_err(|_| protocol::model_unverified())?;
    if !output.status.success() {
        return Err(protocol::model_unverified());
    }
    let stdout = std::str::from_utf8(&output.stdout).map_err(|_| protocol::model_unverified())?;
    // agy 1.5.30 prints one `<id>\t<name>` row per model on stdout; the fetch
    // notice goes to stderr. Require the configured id in the first column.
    let mut listed = stdout
        .lines()
        .filter_map(|line| line.split_once('\t').map(|(id, _)| id));
    if !listed.any(|id| id == model) {
        return Err(protocol::model_unverified());
    }
    Ok(())
}

pub(super) fn is_ours(record: &SessionRecord) -> bool {
    record.agent == AgentKind::Agy.as_str()
}

pub(super) fn admit_profile(args: &cli::StartArgs) -> Result<(), CliError> {
    if args.agy.agy_profile.is_some()
        && (args.agent != AgentKind::Agy
            || args.via_console
            || args.console_operation.reconcile
            || args.agent_profile.is_some())
    {
        return Err(CliError::usage(
            "agy-profile-unsupported",
            "--agy-profile requires a direct local agy start",
            None,
        ));
    }
    Ok(())
}

pub(super) fn admit_start(args: &cli::StartArgs) -> Result<(), CliError> {
    admit_profile(args)?;
    account::admit(args)?;
    if args.agent != AgentKind::Agy {
        return Ok(());
    }
    if args.resume.is_some() {
        return Err(resume_unsupported());
    }
    if !args.agent_args.is_empty() {
        let message = match args.agy.agy_profile.unwrap_or_default() {
            LaunchProfile::Restricted => "agy launch uses the verified restricted provider profile",
            LaunchProfile::Autonomous => {
                "agy autonomous launch does not accept extra provider arguments"
            }
        };
        return Err(CliError::usage(
            "agy-launch-overrides-unsupported",
            message,
            None,
        ));
    }
    // Refuse an unusable nickname before any record, grant or journal entry
    // exists. `configure` resolves it again for the recorded home.
    if let Some(nickname) = args.agy.agy_account.as_deref() {
        account::home_for(nickname)?;
    }
    Ok(())
}

pub(super) fn resume_unsupported() -> CliError {
    CliError::data(
        "agy-resume-unsupported",
        "agy exact-conversation resume has not been verified",
        None,
    )
}

pub(super) fn resolve_workspace(
    agent: AgentKind,
    requested: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let cwd = crate::resolve_cwd(requested)?;
    if agent == AgentKind::Agy {
        cwd.canonicalize().map_err(|_| config::unverified())
    } else {
        Ok(cwd)
    }
}

pub(super) fn configure(
    context: &CliContext,
    record: &mut SessionRecord,
    launch: Launch,
) -> Result<(), CliError> {
    if !is_ours(record) {
        return Ok(());
    }
    let profile = launch.profile.unwrap_or_default();
    let unavailable = match profile {
        LaunchProfile::Restricted => policy_unverified,
        LaunchProfile::Autonomous => profile::executable_unavailable,
    };
    let cwd = Path::new(&record.cwd);
    let home = match launch.account.as_deref() {
        Some(nickname) => account::home_for(nickname)?,
        None => provider_home()?,
    }
    .canonicalize()
    .map_err(|_| config::profile_unverified(profile))?;
    let workspace = config::verify(context, cwd, &home, profile)?;
    let agent_bin = record
        .agent_bin
        .as_deref()
        .map(Path::new)
        .ok_or_else(unavailable)?;
    let agent_bin = verified_binary_path(agent_bin).map_err(|_| unavailable())?;
    let binary = binary_identity(&agent_bin).map_err(|_| unavailable())?;
    if profile == LaunchProfile::Autonomous {
        profile::verify_autonomous_binary(&agent_bin, workspace)?;
    }
    let version = installed_version(&agent_bin, cwd, &home).map_err(|_| unavailable())?;
    if profile == LaunchProfile::Autonomous {
        profile::verify_autonomous_version(&version)?;
    }
    check_launch_flag(&agent_bin, cwd, &home, profile)?;
    if binary_identity(&agent_bin).map_err(|_| unavailable())? != binary {
        return Err(unavailable());
    }
    record.agent_bin = Some(crate::display_path(&agent_bin));
    let dir = crate::codex_app_server::private_runtime_dir(&context.state_dir)
        .map_err(|_| control::invalid_peer())?;
    let path = dir.join(control::socket_name(context, record)?);
    if path.as_os_str().len() > crate::codex_app_server::UNIX_SOCKET_PATH_BUDGET {
        return Err(control::unavailable());
    }
    let runtime = record
        .runtime
        .as_mut()
        .ok_or_else(control::invalid_binding)?;
    runtime.extra.insert(SOCKET_KEY.into(), json!(path));
    runtime.extra.insert(PROFILE_KEY.into(), json!(profile));
    runtime.extra.insert(VERSION_KEY.into(), json!(version));
    runtime
        .extra
        .insert(CREDITS_KEY.into(), json!(CREDITS_DISABLED));
    runtime.extra.insert(BINARY_KEY.into(), binary);
    runtime.extra.insert(HOME_KEY.into(), json!(home));
    if let Some(nickname) = launch.account {
        runtime
            .extra
            .insert(account::ACCOUNT_KEY.into(), json!(nickname));
    }
    if let Some(model) = crate::non_empty_env("AGENT_SESSION_AGY_MODEL") {
        if model.len() > 128 || model.chars().any(char::is_control) {
            return Err(protocol::model_unverified());
        }
        verify_model_listed(&agent_bin, cwd, &home, &model)?;
        runtime.extra.insert(MODEL_KEY.into(), json!(model));
    }
    Ok(())
}

pub(super) fn add_bridge_command(
    command: &mut Command,
    state: &Path,
    record: &SessionRecord,
) -> Result<(), CliError> {
    command
        .arg(crate::current_runtime_helper()?)
        .arg("--state-dir")
        .arg(state)
        .arg("agy-acp-bridge")
        .arg("--id")
        .arg(&record.id);
    Ok(())
}

fn runtime_socket(record: &SessionRecord) -> Result<PathBuf, CliError> {
    crate::runtime_extra_string(record, SOCKET_KEY)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(control::invalid_binding)
}

pub(super) fn run_bridge(context: &CliContext, id: &str) -> i32 {
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| control::unavailable())
        .and_then(|runtime| runtime.block_on(bridge(context, id)));
    match result {
        Ok(()) => crate::exit::SUCCESS,
        Err(error) => {
            if let Ok(record) = crate::load_session_record(context, id)
                && is_ours(&record)
                && crate::non_empty_env("AGENT_SESSION_RUNTIME_ID").as_deref()
                    == record
                        .runtime
                        .as_ref()
                        .map(|runtime| runtime.launch_id.as_str())
                && let Ok(path) = refusal_path(context, &record)
            {
                let _ = crate::write_private_file(&path, error.code().as_bytes());
            }
            crate::render_error("agy-acp-bridge", crate::OutputFormat::Text, error)
        }
    }
}

async fn bridge(context: &CliContext, id: &str) -> Result<(), CliError> {
    let record = crate::load_session_record(context, id)?;
    let socket = runtime_socket(&record)?;
    let binding = control::Binding::from_record(&record)?;
    let profile = binding.profile;
    if !is_ours(&record)
        || crate::non_empty_env("AGENT_SESSION_ID").as_deref() != Some(id)
        || crate::non_empty_env("AGENT_SESSION_RUNTIME_ID").as_deref() != Some(&binding.launch_id)
        || !crate::launch_gate_path(&context.state_dir, &record).is_file()
        || std::env::current_dir().ok().as_deref() != Some(Path::new(&binding.cwd))
    {
        return Err(control::invalid_binding());
    }
    control::check_socket_location(context, &record, &socket)?;
    let bridge_pid = std::process::id() as libc::pid_t;
    let bridge = control::capture_process(&record, bridge_pid)?;

    // A second invocation in the same incarnation must not start another
    // child, even while the first child is still negotiating ACP.
    let _incarnation_lease = crate::coordination::lock_private_store(
        context,
        &format!("{}.lock", control::socket_name(context, &record)?),
    )?;
    if socket.symlink_metadata().is_ok() {
        return Err(control::invalid_binding());
    }
    // A resumed conversation has one writer: take its lock before any
    // provider can load it, and hold it for the bridge's lifetime.
    let resumed = record
        .provider_resume
        .as_ref()
        .map(|_| resume::conversation(&record))
        .transpose()?;
    let _writer = resumed
        .map(|id| resume::writer_lock(context, id))
        .transpose()?;
    protocol::prepare_pane();
    let unavailable = match profile {
        LaunchProfile::Restricted => policy_unverified,
        LaunchProfile::Autonomous => profile::executable_unavailable,
    };
    let path = record
        .agent_bin
        .as_deref()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or_else(unavailable)?;
    let expected = record
        .runtime
        .as_ref()
        .and_then(|rt| rt.extra.get(BINARY_KEY));
    let home = crate::runtime_extra_string(&record, HOME_KEY)
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or_else(policy_unverified)?;
    let cwd = Path::new(&record.cwd);
    let workspace = config::verify(context, cwd, home, profile)?;
    if profile == LaunchProfile::Autonomous {
        profile::verify_autonomous_binary(path, workspace)?;
    }
    if expected != Some(&binary_identity(path).map_err(|_| unavailable())?) {
        return Err(unavailable());
    }
    let mut provider = child_command(path, cwd, home);
    // The record's launch env passed the shared non-secret allowlist at start
    // and is checked again here; nothing else is added to the child.
    let launch_env = crate::launch_env::from_record(&record)?;
    provider.envs(&launch_env);
    provider.args(["acp", profile.launch_flag()]);
    let mut child = tokio::process::Command::from(provider)
        .current_dir(&record.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| protocol::provider_unavailable())?;
    let result = async {
        let child_pid = child.id().ok_or_else(protocol::provider_unavailable)? as libc::pid_t;
        let child_identity = control::capture_process(&record, child_pid)?;
        let mut input = child
            .stdin
            .take()
            .ok_or_else(protocol::provider_unavailable)?;
        let mut output = tokio::io::BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(protocol::provider_unavailable)?,
        );
        // Install the bound approval policy before ACP setup so setup
        // requests are rejected and audited too.
        let mut policy = approval::Policy::load(
            context,
            &record.id,
            workspace,
            crate::coordination::mailbox_read_command(&record.id),
            profile,
        )?;
        policy.delivery =
            delivery::Server::start(context, &record, &binding, workspace, home, &launch_env).await;
        let delivery_required = profile == LaunchProfile::Restricted
            && launch_env.contains_key(nils_common::forge_identity::PRINCIPAL_ENV)
            && workspace.join(".git").is_file();
        if delivery_required && policy.delivery.is_none() {
            return Err(delivery::unverified());
        }
        let model = crate::runtime_extra_string(&record, MODEL_KEY);
        let session = tokio::time::timeout(START_TIMEOUT / 2, async {
            match resumed {
                Some(id) => {
                    protocol::resume(&mut input, &mut output, &policy, &binding.cwd, id, model)
                        .await
                }
                None => {
                    protocol::handshake(&mut input, &mut output, &policy, &binding.cwd, model).await
                }
            }
        })
        .await
        .map_err(|_| protocol::provider_unavailable())??;
        if delivery_required
            && !policy
                .delivery
                .as_ref()
                .is_some_and(delivery::Server::advertised)
        {
            return Err(delivery::unsupported());
        }
        let _conversation = match resumed {
            Some(_) => None,
            None => Some(crate::start_resume::conversation_lock(
                context,
                AgentKind::Agy,
                &session.id,
            )?),
        };
        // A resumed conversation already ran its initial prompt.
        let prompt = match resumed {
            Some(_) => None,
            None => initial_prompt(&record)?,
        };
        let status = control::BridgeStatus {
            binding,
            conversation_id: session.id,
            model: session.model,
            processes: control::Processes {
                bridge,
                child: child_identity,
            },
        };
        let view = std::sync::Arc::new(std::sync::Mutex::new(turn::View::Idle));
        let (commands, command_receiver) = tokio::sync::mpsc::channel(1);
        let control = control::Control {
            view: view.clone(),
            commands,
        };
        let tracker = turn::Tracker::new(&status.conversation_id, view);
        let runtime_id = status.binding.launch_id.clone();
        let conversation = status.conversation_id.clone();
        let mut turns = turn::Turns::new(
            tracker,
            command_receiver,
            turn::projector(
                context.clone(),
                record.id.clone(),
                runtime_id,
                conversation,
                control.view.clone(),
            ),
        )
        .guard_settings(home.to_path_buf(), profile);
        let mut frames = if policy.delivery.is_some() {
            protocol::ProviderFrames::tagged(output)
        } else {
            protocol::ProviderFrames::new(output, profile)
        };
        let listener = control::Listener::bind(&socket)?;
        println!("agy ACP ready (read-only), mode {}", session.mode);
        tokio::select! {
            biased;
            result = protocol::drain(
                &mut input, &mut frames, &status.conversation_id, session.mode,
                &mut turns, prompt.as_deref(), &policy,
            ) => result,
            _ = child.wait() => Err(protocol::provider_unavailable()),
            result = listener.serve(context, &record.id, &status, &control) => result,
        }
    }
    .await;
    let _ = child.start_kill();
    let _ = tokio::time::timeout(CONTROL_TIMEOUT, child.wait()).await;
    result
}

/// The optional initial prompt is the session's private prompt file. Its text
/// stays out of the pane, logs and errors.
fn initial_prompt(record: &SessionRecord) -> Result<Option<String>, CliError> {
    let Some(path) = record.prompt_file.as_deref() else {
        return Ok(None);
    };
    crate::coordination::read_private_file(Path::new(path), PROMPT_LIMIT)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|text| !text.trim().is_empty())
        .map(Some)
        .ok_or_else(protocol::prompt_unavailable)
}

/// Cancel the active turn of a managed agy session.
pub(crate) fn interrupt(context: &CliContext, record: &SessionRecord) -> Result<Outcome, Refusal> {
    control::interrupt(context, record)
}

fn refusal_path(context: &CliContext, record: &SessionRecord) -> Result<PathBuf, CliError> {
    let name = control::socket_name(context, record)?;
    Ok(crate::session_dir(context, &record.id)
        .join("coordination")
        .join(format!("{name}.error")))
}

fn startup_refusal(context: &CliContext, record: &SessionRecord) -> Option<CliError> {
    let path = refusal_path(context, record).ok()?;
    let code = crate::coordination::read_private_file(&path, 128).ok()?;
    match code.as_slice() {
        b"agy-restricted-policy-unverified" => Some(policy_unverified()),
        b"agy-autonomous-executable-unavailable" => Some(profile::executable_unavailable()),
        b"agy-autonomous-executable-untrusted" => Some(profile::executable_untrusted()),
        b"agy-autonomous-config-unverified" => {
            Some(config::profile_unverified(LaunchProfile::Autonomous))
        }
        b"agy-autonomous-mode-unverified" => {
            Some(protocol::profile_mode_unverified(LaunchProfile::Autonomous))
        }
        b"agy-restricted-config-unverified" => Some(config::unverified()),
        b"agy-restricted-mode-unverified" => Some(protocol::mode_unverified()),
        b"agy-model-unverified" => Some(protocol::model_unverified()),
        b"agy-runtime-binding-invalid" => Some(control::invalid_binding()),
        b"agy-bridge-peer-unverified" => Some(control::invalid_peer()),
        b"agy-acp-provider-unavailable" => Some(protocol::provider_unavailable()),
        b"agy-acp-invalid-frame" => Some(protocol::invalid_frame()),
        b"agy-not-logged-in" => Some(protocol::not_logged_in()),
        b"agy-acp-identity-unverified" => Some(protocol::identity_unverified()),
        b"agy-acp-permission-unverified" => Some(protocol::permission_unverified()),
        b"agy-delivery-context-unverified" => Some(delivery::unverified()),
        b"agy-delivery-provider-mcp-unsupported" => Some(delivery::unsupported()),
        b"agy-initial-prompt-unavailable" => Some(protocol::prompt_unavailable()),
        b"agy-resume-unsupported" => Some(resume_unsupported()),
        b"agy-resume-conversation-mismatch" => Some(resume::conversation_mismatch()),
        b"agy-resume-writer-live" => Some(resume::writer_live()),
        _ => None,
    }
}

pub(super) fn wait_ready(context: &CliContext, record: &mut SessionRecord) -> Result<(), CliError> {
    let status = wait_bridge(context, record)?;
    control::publish(record, &status)?;
    if let Some(model) = status.model {
        crate::session_model::ModelSettings {
            model: Some(model),
            reasoning_effort: None,
        }
        .store(record, Some(&status.conversation_id));
    }
    record.provider_resume = Some(ProviderResume {
        provider: AgentKind::Agy.as_str().into(),
        session_id: status.conversation_id,
        captured_at: jiff::Timestamp::now().to_string(),
        capture_method: "agy-acp-session-new".into(),
        resume_args: Vec::new(),
        extra: Default::default(),
    });
    Ok(())
}

/// Wait for the launched bridge to answer, or for its recorded refusal.
fn wait_bridge(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<control::BridgeStatus, CliError> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match control::inspect(context, record) {
            Ok(status) => return Ok(status),
            Err(error) if error.code() == "agy-bridge-unavailable" && Instant::now() < deadline => {
                if let Some(error) = startup_refusal(context, record) {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn check_attach(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    if is_ours(record) {
        if record.provider_resume.is_none() {
            // Check the peer first if a socket is present, including during a
            // partially published launch.
            let socket = runtime_socket(record)?;
            control::check_socket(&socket)?;
            return Err(control::invalid_binding());
        }
        control::inspect(context, record)?;
    }
    Ok(())
}

pub(super) fn cleanup_runtime_socket(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), CliError> {
    if is_ours(record)
        && let Ok(socket) = runtime_socket(record)
    {
        control::remove_socket(context, record, &socket)?;
    }
    Ok(())
}

pub(super) use control::verify_stopped;
pub(crate) use turn::{Outcome, Refusal};

pub(super) fn require_verified_teardown(record: &SessionRecord) -> Result<(), CliError> {
    if is_ours(record) {
        return Err(CliError::data(
            "agy-teardown-unproved",
            "agy teardown requires verified stop of the bridge and provider child",
            None,
        ));
    }
    Ok(())
}

pub(super) fn ensure_terminal_writable(record: &SessionRecord) -> Result<(), CliError> {
    if is_ours(record) {
        return Err(CliError::data(
            "session-terminal-input-read-only",
            "agy terminal input is read-only",
            None,
        ));
    }
    Ok(())
}

pub(super) fn send_unsupported() -> CliError {
    CliError::data(
        "agy-send-unsupported",
        "agy prompt submission has not been verified",
        None,
    )
}

/// Only guarded literal text with one logical Enter is dispatched, as one
/// prompt; a mailbox text wake is such a prompt. Notice envelopes, terminal
/// commands, queued idle prompts and slash commands stay withheld, as do keys,
/// which have no terminal to reach.
pub(super) fn refuse_send(
    record: &SessionRecord,
    text: Option<&str>,
    keys: &[SpecialKey],
    guards: &crate::send_guard::GuardArgs,
    withheld: bool,
) -> Result<(), CliError> {
    if !is_ours(record) {
        return Ok(());
    }
    match (text, keys) {
        (Some(text), [SpecialKey::Enter]) if text.starts_with('/') => Err(CliError::data(
            "send-native-command-unsupported",
            "agy terminal commands are unsupported",
            None,
        )),
        (Some(text), [SpecialKey::Enter]) => {
            let eligible = !withheld
                && crate::carries_literal_text(Some(text))
                && guards.require_idle
                && guards.require_empty_composer
                && !guards.notice_envelope
                && guards.expected_idle_ready_boundary.is_none();
            if !eligible {
                Err(send_unsupported())
            } else if !send::text_fits(text) {
                Err(send::input_too_large())
            } else {
                Ok(())
            }
        }
        _ => ensure_terminal_writable(record),
    }
}

pub(crate) use send::{Readiness, SendRefusal, dispatch as dispatch_prompt, readiness, text_fits};

#[derive(Debug, Default, Serialize)]
pub(super) struct TerminalAccess {
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal_input: Option<&'static str>,
}

impl TerminalAccess {
    pub(super) fn for_record(record: &SessionRecord) -> Self {
        if is_ours(record) {
            Self {
                terminal: Some("attachable"),
                terminal_input: Some("read_only"),
            }
        } else {
            Self::default()
        }
    }
}

pub(super) fn local_attach_flags(record: &SessionRecord) -> &'static [&'static str] {
    if is_ours(record) { &["-r"] } else { &[] }
}

pub(super) fn read_only_command(record: &SessionRecord, command: String) -> String {
    if is_ours(record) {
        command.replacen("tmux attach -t", "tmux attach -r -t", 1)
    } else {
        command
    }
}
