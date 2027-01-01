//! Managed ACP launch for agy: launch, identity, the initial prompt turn, its
//! correlated activity, interrupt, guarded standalone send, mailbox wake,
//! exact conversation resume and in-place clear. Structured prompts and
//! restart stay withheld.

mod account;
pub(crate) use account::bound;
pub(crate) use account::root_configured as account_root_configured;
pub(super) use account::select as select_account;
mod approval;
#[cfg(test)]
mod approval_tests;
pub(crate) mod clear;
mod config;
#[cfg(test)]
mod contract;
pub(crate) mod runtime;
use crate::structured_runtime::control;
#[cfg(test)]
mod conversation_deadline_tests;
mod last_denial;
pub(crate) use last_denial::LastDenial;
mod launch;
mod launch_probe;
#[cfg(test)]
mod model_tests;
mod old_worker;
#[cfg(test)]
mod policy_tests;
pub(crate) mod protocol;
#[cfg(test)]
mod quota_tests;
mod write_approval;
#[cfg(test)]
mod write_approval_tests;
pub(crate) use launch_probe::advertised as launch_advertised;
#[cfg(test)]
mod delete_idle_tests;
#[cfg(test)]
mod launch_create_tests;
pub(crate) mod resume;
#[cfg(test)]
mod resume_tests;
pub(crate) mod retire;
mod send;
#[cfg(test)]
pub(crate) mod send_tests;
mod settings;
pub(crate) mod shell;
use crate::structured_runtime::startup_settle;
#[cfg(test)]
mod startup_settle_tests;
#[cfg(test)]
mod tests;
mod turn;
#[cfg(test)]
pub(crate) mod turn_tests;
pub(crate) mod usage;
#[cfg(test)]
mod usage_tests;
#[cfg(test)]
use crate::structured_runtime::wake;
#[cfg(test)]
mod wake_tests;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::session_mode::ReasonCode;
use crate::{AgentKind, CliContext, CliError, ProviderResume, SessionRecord, SpecialKey, cli};

const SOCKET_KEY: &str = "agy_acp_socket";
/// Send error and wake reason for a prompt that met only the quota error.
pub(crate) const QUOTA_EXHAUSTED: &str = "agy-quota-exhausted";
const MODEL_KEY: &str = "agy_acp_model";
pub(crate) const MODEL_ENV: &str = "AGENT_SESSION_AGY_MODEL";
/// The agy self-update opt-out an operator sets where agent-session runs.
/// agy replaces its own executable in the background, which a managed session
/// depends on, so the one inherited name that survives the cleared child
/// environment is this (#5222). agy 1.6.4 reads it and logs `Auto-update
/// disabled via environment variable`; agy owns the meaning of the value, so
/// it is forwarded verbatim and never defaulted or interpreted here.
///
/// The bridge that spawns the ACP provider runs in a tmux pane, so this name
/// is also pinned into each new pane by
/// `runtime_environment::add_runtime_tmux_environment`; without that pin a
/// long-lived tmux server would keep the value the server started with.
pub(crate) const AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";
const HOME_KEY: &str = "agy_acp_home";
const BINARY_KEY: &str = "agy_acp_binary";
const VERSION_KEY: &str = "agy_acp_version";
/// The longest installed version text recorded or reported.
const VERSION_LIMIT: usize = 32;
/// Runtime record field proving the verified credits state. It is published
/// only after `config::verify` admitted the settings, which refuses
/// `useG1Credits: true` and every unreadable or unparsable settings file.
const CREDITS_KEY: &str = "agy_acp_credits";
const CREDITS_DISABLED: &str = "disabled";
pub(crate) const PROCESS_KEY: &str = "agy_acp_processes";
/// Slack for the bridge launch, the pane handoff and the control socket, all
/// of which happen before the conversation exchange can begin.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(5);
/// Deadline for the exchange that opens a conversation: `initialize` plus the
/// first `session/new` or `session/load`. agy answers after its own network
/// fallbacks, so a slow answer is a slow start rather than a failed one.
const CONVERSATION_TIMEOUT: Duration = Duration::from_secs(30);
/// Deadline for the whole start wait: the bridge launch, then the exchange the
/// bridge bounds. It has to outlast that bound, or the parent reports a bridge
/// that is merely still working.
const START_TIMEOUT: Duration = Duration::from_millis(
    CONVERSATION_TIMEOUT.as_millis() as u64 + LAUNCH_TIMEOUT.as_millis() as u64,
);
const RELOAD_TIMEOUT: Duration = Duration::from_secs(5);
/// Deadline for the `agy models` listing probe that admits a configured model.
const MODELS_TIMEOUT: Duration = Duration::from_secs(10);
/// Output cap for the `agy models` listing probe.
const MODELS_LIMIT: usize = 64 * 1024;
pub(crate) const CONTROL_TIMEOUT: Duration = Duration::from_millis(500);
/// Deadline for a dispatched cancellation to meet its terminal response.
pub(crate) const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(6);
/// Deadline for the bridge's clear exchange: the access-only login refresh
/// and the fresh conversation each get the reload budget, plus the control
/// write interval.
pub(crate) const CLEAR_TIMEOUT: Duration = Duration::from_millis(
    RELOAD_TIMEOUT.as_millis() as u64 * 2 + CONTROL_TIMEOUT.as_millis() as u64 * 2,
);
/// An initial prompt is read whole from the session's private prompt file.
const PROMPT_LIMIT: u64 = 256 * 1024;

/// The selected executable comes from the normal local provider resolution.
fn verified_binary_path(path: &Path) -> Result<PathBuf, CliError> {
    let path = if path.components().count() == 1 {
        path.to_str()
            .and_then(nils_common::process::find_in_path)
            .ok_or_else(launch::executable_unavailable)?
    } else {
        path.to_path_buf()
    };
    path.canonicalize()
        .map_err(|_| launch::executable_unavailable())
}

/// The additive `agy_create_refusal` capability: `null` while creation is
/// advertised, otherwise the gate's refusal code.
pub(crate) fn create_refusal(advertised: &launch_probe::Advertised) -> serde_json::Value {
    match advertised.refusal {
        Some(code) => json!({ "code": code }),
        None => serde_json::Value::Null,
    }
}

/// The session mode reason code of a refused launch check.
pub(crate) fn mode_reason(advertised: &launch_probe::Advertised) -> Option<ReasonCode> {
    advertised.refusal.map(|code| match code {
        launch::EXECUTABLE_UNAVAILABLE_CODE => ReasonCode::ProviderCliMissing,
        launch::VERSION_UNSUPPORTED_CODE => ReasonCode::ProviderCliUnsupportedVersion,
        _ => ReasonCode::ProviderCliCheckFailed,
    })
}

/// [`mode_reason`] for the executable a CLI start would run.
pub(crate) fn mode_refusal(agent_bin: Option<&Path>) -> Option<ReasonCode> {
    mode_reason(&launch_probe::cached(agent_bin))
}

fn provider_home() -> Result<PathBuf, CliError> {
    nils_common::fs::home_dir()
        .filter(|home| home.is_absolute())
        .ok_or_else(|| config::Reason::HomeUnavailable.error())
}

fn child_command(path: &Path, cwd: &Path, home: &Path) -> Command {
    // agy owns authentication under its default home. Do not pass inherited
    // app-data, gemini-dir, permission, plugin or credential environment.
    let mut command = Command::new(path);
    command.env_clear().env("HOME", home).current_dir(cwd);
    // Linux agy 1.6.4 and 1.6.5 otherwise use the parent marker in a clean
    // environment. Match agy-cli renewal and the access-only admission check.
    #[cfg(target_os = "linux")]
    command.env(nils_common::provider_runtime::agy::FORCE_FILE_STORAGE, "1");
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    // Every agy process this starts shares this builder, so the operator's
    // self-update opt-out reaches the version probe and the provider alike.
    if let Some(value) = crate::non_empty_env(AUTO_UPDATE_ENV) {
        command.env(AUTO_UPDATE_ENV, value);
    }
    command
}

fn binary_identity(path: &Path) -> Result<serde_json::Value, CliError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| launch::executable_unavailable())?;
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        return Err(launch::executable_unavailable());
    }
    Ok(json!([
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec()
    ]))
}

/// Keep the executable version bounded; admission checks a canonical numeric
/// version.
fn installed_version(path: &Path, cwd: &Path, home: &Path) -> Result<String, CliError> {
    let mut command = child_command(path, cwd, home);
    command.arg("--version");
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, Duration::from_secs(3), 1024)
            .map_err(|_| launch::executable_unavailable())?;
    let version = std::str::from_utf8(&output.stdout)
        .map_err(|_| launch::executable_unavailable())?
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
        Err(launch::executable_unavailable())
    }
}

/// Check the flags needed by this login for both preview and launch.
/// agy prints help on stderr.
fn check_launch_flag(path: &Path, cwd: &Path, home: &Path) -> Result<(), CliError> {
    let mut command = child_command(path, cwd, home);
    command.args(["acp", "--help"]);
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, Duration::from_secs(3), 64 * 1024)
            .map_err(|_| launch::flags_unverified())?;
    let lists_flag = |flag| {
        [&output.stdout, &output.stderr].iter().any(|stream| {
            String::from_utf8_lossy(stream).lines().any(|line| {
                line.split_whitespace()
                    .next()
                    .is_some_and(|word| word == flag)
            })
        })
    };
    if output.status.success()
        && lists_flag(launch::LAUNCH_FLAG)
        && (account::access_expiry(home).is_none() || lists_flag("--process-per-session"))
    {
        Ok(())
    } else {
        Err(launch::flags_unverified())
    }
}

/// What the launch host's `agy models` listing said about one model.
enum Listing {
    /// The listing carries the id verbatim.
    Listed,
    /// The host answered, and the id is not in its list.
    Unlisted,
    /// The host produced no usable listing, so nothing is known about the id.
    Unavailable(CliError),
}

/// Ask the launch host's `agy models` listing about one model. The listing
/// carries concrete ids while the ACP session surface offers families, so a
/// model is admitted only when the listing names it verbatim (#4757). A host
/// that produced no usable listing stays distinct from one that answered "not
/// here": only the latter is a model this host retired.
fn list_model(agent_bin: &Path, cwd: &Path, home: &Path, model: &str) -> Listing {
    let mut command = child_command(agent_bin, cwd, home);
    command.arg("models");
    let output = match crate::run_output_with_timeout_and_strict_cap(
        command,
        MODELS_TIMEOUT,
        MODELS_LIMIT,
    ) {
        Ok(output) => output,
        Err(_) => return Listing::Unavailable(protocol::model_unverified()),
    };
    if !output.status.success() {
        // agy 1.6.4 and 1.6.5 use this diagnostic for a signed-out listing.
        // Never forward the provider's output.
        for stream in [&output.stderr, &output.stdout] {
            if String::from_utf8_lossy(stream).lines().any(|line| {
                let line = line.trim();
                let message = line.strip_prefix("Error: ").unwrap_or(line);
                matches!(message, "Please sign in to view available models"
                    | "Please sign in to view available models."
                    | "Please sign in to view available models. Launch the CLI without arguments to sign in.")
            }) {
                return Listing::Unavailable(protocol::not_logged_in());
            }
        }
        return Listing::Unavailable(protocol::model_unverified());
    }
    let Ok(stdout) = std::str::from_utf8(&output.stdout) else {
        return Listing::Unavailable(protocol::model_unverified());
    };
    // agy 1.5.30 prints one `<id>\t<name>` row per model on stdout; the fetch
    // notice goes to stderr. Require the configured id in the first column.
    if stdout
        .lines()
        .filter_map(|line| line.split_once('\t').map(|(id, _)| id))
        .any(|id| id == model)
    {
        Listing::Listed
    } else {
        Listing::Unlisted
    }
}

pub(super) fn is_ours(record: &SessionRecord) -> bool {
    record.agent == AgentKind::Agy.as_str()
}

/// The model this session's own runtime verified and applied, read from its
/// binding rather than from the environment. A source session keeps this after
/// it stops, so an exact-ID resume can inherit the owner's choice (#5681).
pub(crate) fn recorded_model(record: &SessionRecord) -> Option<&str> {
    crate::runtime_extra_string(record, MODEL_KEY)
}

/// The exact-ID resume refuses a source model the launch host no longer lists.
/// Falling back to the provider default would silently spend more quota than
/// the owner chose, which is the harm this inheritance exists to prevent.
pub(super) fn model_unavailable(model: &str) -> CliError {
    CliError::data(
        "agy-model-unavailable",
        "the resumed conversation ran under a model this host no longer lists",
        Some(json!({
            "session_created": false,
            "model": model,
        })),
    )
}

pub(super) fn admit_start(args: &cli::StartArgs) -> Result<(), CliError> {
    if args.agent != AgentKind::Agy {
        return Ok(());
    }
    if args.resume.is_some()
        && (args.move_id.is_some()
            || args.prompt.is_some()
            || args.prompt_file.is_some()
            || args.prompt_stdin
            || args.notice.notice_kind.is_some())
    {
        return Err(resume_unsupported());
    }
    if !args.agent_args.is_empty() {
        return Err(CliError::usage(
            "agy-launch-overrides-unsupported",
            "agy autonomous launch does not accept extra provider arguments",
            None,
        ));
    }
    // Refuse an unusable nickname before any record, grant or journal entry
    // exists. `configure` resolves it again for the recorded home.
    if let Some(nickname) = args.agy_account.as_deref() {
        account::home_for(nickname)?;
    }
    Ok(())
}

pub(super) fn model_unsupported() -> CliError {
    CliError::usage(
        "agy-model-unsupported",
        "model selection requires a fresh agy start",
        None,
    )
}

pub(super) fn resume_unsupported() -> CliError {
    CliError::data(
        "agy-resume-unsupported",
        "this agy resume request or provider capability is unsupported",
        None,
    )
}

pub(super) fn resolve_workspace(
    agent: AgentKind,
    requested: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let cwd = crate::resolve_cwd(requested)?;
    if agent == AgentKind::Agy {
        cwd.canonicalize()
            .map_err(|_| config::Reason::CwdNotCanonical.error())
    } else {
        Ok(cwd)
    }
}

pub(super) fn configure(
    context: &CliContext,
    record: &mut SessionRecord,
    nickname: Option<&str>,
    load: Option<&resume::Load>,
) -> Result<(), CliError> {
    configure_runtime(context, record, nickname, true, load)
}

fn configure_runtime(
    context: &CliContext,
    record: &mut SessionRecord,
    nickname: Option<&str>,
    fresh: bool,
    load: Option<&resume::Load>,
) -> Result<(), CliError> {
    if !is_ours(record) {
        return Ok(());
    }
    let home = match nickname {
        Some(nickname) => account::home_for(nickname)?,
        None => provider_home()?,
    }
    .canonicalize()
    .map_err(|_| config::Reason::HomeUnavailable.error())?;
    if let Some(load) = load {
        load.stage(record, &home)?;
    }
    let cwd = Path::new(&record.cwd);
    let workspace = config::verify(context, cwd, &home)?;
    let agent_bin = record
        .agent_bin
        .as_deref()
        .map(Path::new)
        .ok_or_else(launch::executable_unavailable)?;
    let agent_bin = verified_binary_path(agent_bin)?;
    let binary = binary_identity(&agent_bin)?;
    launch::verify_binary(&agent_bin, workspace)?;
    let version = installed_version(&agent_bin, cwd, &home)?;
    launch::verify_version(&version)?;
    check_launch_flag(&agent_bin, cwd, &home)?;
    // An exact-ID resume inherits the model the source conversation ran under
    // (#5681). A current request still wins, so an operator who sets the name
    // explicitly is not overridden; only a resume with no request falls back
    // to the source instead of the provider default.
    let inherited = load.and_then(resume::Load::model).map(str::to_owned);
    let requested = crate::launch_env::from_record(record)?
        .remove(MODEL_ENV)
        .or_else(|| crate::non_empty_env(MODEL_ENV));
    let inherits_model = requested.is_none() && inherited.is_some();
    let model = requested.or(inherited);
    if fresh && nickname.is_some() {
        account::verify_usage(&agent_bin, cwd, &home, model.as_deref())?;
    }
    if binary_identity(&agent_bin)? != binary {
        return Err(launch::executable_unavailable());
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
    runtime.extra.insert(VERSION_KEY.into(), json!(version));
    runtime
        .extra
        .insert(CREDITS_KEY.into(), json!(CREDITS_DISABLED));
    runtime.extra.insert(BINARY_KEY.into(), binary);
    runtime.extra.insert(HOME_KEY.into(), json!(home));
    if let Some(nickname) = nickname {
        runtime
            .extra
            .insert(account::ACCOUNT_KEY.into(), json!(nickname));
    }
    if let Some(model) = model {
        if model.is_empty() || model.len() > 128 || model.chars().any(char::is_control) {
            return Err(protocol::model_unverified());
        }
        match list_model(&agent_bin, cwd, &home, &model) {
            Listing::Listed => {}
            // An inherited choice the host answered for and no longer carries
            // is not one to fall back from: the provider default would spend
            // quota the owner did not pick, so the resume refuses instead.
            Listing::Unlisted if inherits_model => return Err(model_unavailable(&model)),
            Listing::Unlisted => return Err(protocol::model_unverified()),
            // No listing at all says nothing about the model, requested or not.
            Listing::Unavailable(error) => return Err(error),
        }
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

pub(crate) fn runtime_socket(record: &SessionRecord) -> Result<PathBuf, CliError> {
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
                let _ =
                    crate::write_private_file(&path, protocol::refusal_record(&error).as_bytes());
            }
            crate::render_error("agy-acp-bridge", crate::OutputFormat::Text, error)
        }
    }
}

fn ready_line(mode: &str) -> String {
    match mode {
        "plan" => "agy ACP ready (read-only), mode plan".into(),
        _ => format!("agy ACP ready, mode {mode}"),
    }
}

/// The exchange that opens a conversation: `initialize` plus the first
/// `session/new` or `session/load`.
///
/// One bounded attempt. A late answer is waited for and never retried, because
/// a retry could leave a second conversation behind when the first answer
/// finally lands. The deadline is a parameter so a test can reach it without
/// waiting for the production limit.
#[allow(clippy::too_many_arguments)]
async fn open_conversation<I, O>(
    deadline: Duration,
    resumed: Option<&str>,
    input: &mut I,
    output: &mut O,
    policy: &approval::Policy,
    cwd: &str,
    model: Option<&str>,
    capture: &usage::Capture,
) -> Result<protocol::Session, CliError>
where
    I: tokio::io::AsyncWrite + Unpin,
    O: tokio::io::AsyncBufRead + Unpin,
{
    let creating = resumed.is_none();
    tokio::time::timeout(deadline, async {
        match resumed {
            Some(id) => protocol::resume(input, output, policy, cwd, id, model, capture).await,
            None => protocol::handshake(input, output, policy, cwd, model, capture).await,
        }
    })
    .await
    .map_err(|_| protocol::conversation_timeout(deadline.as_secs(), creating))?
}

async fn bridge(context: &CliContext, id: &str) -> Result<(), CliError> {
    let record = crate::load_session_record(context, id)?;
    let socket = runtime_socket(&record)?;
    let binding = control::Binding::from_record(&record)?;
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
    let resumed = resume::requested(&record)?;
    let _writer = resumed
        .map(|id| resume::writer_lock(context, id))
        .transpose()?;
    protocol::prepare_pane();
    let path = record
        .agent_bin
        .as_deref()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or_else(launch::executable_unavailable)?;
    let expected = record
        .runtime
        .as_ref()
        .and_then(|rt| rt.extra.get(BINARY_KEY));
    let home = crate::runtime_extra_string(&record, HOME_KEY)
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| config::Reason::HomeUnavailable.error())?;
    let cwd = Path::new(&record.cwd);
    let workspace = config::verify(context, cwd, home)?;
    launch::verify_binary(path, workspace)?;
    if expected != Some(&binary_identity(path)?) {
        return Err(launch::executable_unavailable());
    }
    let mut provider = child_command(path, cwd, home);
    let mut launch_env = crate::launch_env::from_record(&record)?;
    launch_env.remove(MODEL_ENV);
    // The bridge verified this exact managed runtime. Give the child the
    // same mailbox identity as the pane without inheriting daemon credentials.
    provider
        .envs(&launch_env)
        .env("AGENT_SESSION_ID", &record.id)
        .env("AGENT_SESSION_RUNTIME_ID", &binding.launch_id)
        .env("AGENT_SESSION_STATE_DIR", &context.state_dir)
        .env("AGENT_SESSION_BIN", crate::current_runtime_helper()?)
        .env(
            crate::coordination::CAPABILITY_ENV,
            crate::coordination::capability_path(context, &record.id, &binding.launch_id),
        );
    let model = crate::runtime_extra_string(&record, MODEL_KEY);
    let login =
        protocol::Login::at_launch(context, home, &record.cwd, model, bound(&record).is_some())?;
    provider.args(["acp", launch::LAUNCH_FLAG]);
    if login.is_some() {
        provider.arg("--process-per-session");
    }
    let mut child = tokio::process::Command::from(provider)
        .current_dir(&record.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| protocol::provider_unavailable())?;
    // The usage capture outlives the handshake: the protocol binds it to the
    // conversation and persists bounded `usage_update` facts (#4928).
    let capture = usage::Capture::new(context, &record.id);
    // The projector is created inside the loop block, but the bridge must
    // wait for its queue to drain after the block ends. The block hands
    // the drain handle back through this cell; it stays empty when the
    // loop ends before any projector exists.
    let projection_drain: std::sync::Arc<std::sync::Mutex<Option<turn::ProjectionDrain>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let projection_drain_cell = projection_drain.clone();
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
        let policy = approval::Policy::load(context, &record.id, workspace)?;
        let session = open_conversation(
            CONVERSATION_TIMEOUT,
            resumed,
            &mut input,
            &mut output,
            &policy,
            &binding.cwd,
            model,
            &capture,
        )
        .await?;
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
        let live = control::BridgeStatus {
            binding,
            conversation_id: session.id,
            model: session.model,
            processes: control::Processes {
                bridge,
                child: child_identity,
            },
        };
        // The conversation the bridge serves: a clear replaces it in place
        // while the runtime, pane and provider child stay (#4934).
        let conversation = clear::Conversation::new(&live.conversation_id);
        let view = std::sync::Arc::new(std::sync::Mutex::new(turn::View::Idle));
        let (commands, command_receiver) = tokio::sync::mpsc::channel(1);
        let control = control::Control {
            spec: &runtime::BRIDGE,
            view: view.clone(),
            commands,
            conversation: conversation.clone(),
        };
        let tracker = turn::Tracker::new(conversation.clone(), view);
        let runtime_id = live.binding.launch_id.clone();
        let (sink, drain) = turn::projector(
            context.clone(),
            record.id.clone(),
            runtime_id,
            conversation.clone(),
            control.view.clone(),
        );
        if let Ok(mut cell) = projection_drain_cell.lock() {
            *cell = Some(drain);
        }
        let mut turns =
            turn::Turns::new(tracker, command_receiver, sink).guard_settings(home.to_path_buf());
        let mut frames = protocol::FrameReader::new(output);
        let login = login.map(|login| login.served_by(child_pid));
        let listener = control::Listener::bind(&socket)?;
        // The connected bridge reports its own readiness: an observed idle
        // tracker settles the startup phase off the bridge loop (#5097). A
        // session that starts with a prompt lets its own turn own the phase,
        // so no observation competes with the prompt's projection.
        if prompt.is_none() {
            startup_settle::spawn(context.clone(), record.clone(), control.view.clone());
        }
        println!("{}", ready_line(session.mode));
        let result = tokio::select! {
            biased;
            result = protocol::drain(
                context, &mut input, &mut frames, &conversation, &live.binding.cwd, model,
                session.mode, &mut turns, prompt.as_deref(), &policy, &capture, login, protocol::output_quiet,
            ) => result,
            _ = child.wait() => Err(protocol::provider_unavailable()),
            result = listener.serve(context, &record.id, &live, &control) => result,
        };
        // Either the ACP pipe or the child wait can report the exit first.
        // Keep the matched failure until a live worker has reloaded.
        match result {
            Err(error) if turns.login_expired() && protocol::provider_output_ended(&error) => {
                Err(protocol::login_expired())
            }
            other => other,
        }
    }
    .await;
    let _ = child.start_kill();
    let _ = tokio::time::timeout(CONTROL_TIMEOUT, child.wait()).await;
    // The loop has ended, so no new observation can be queued. Wait for
    // the queued records to land before returning: `run_bridge`'s caller
    // ends the process, which would kill the projector thread mid-retry
    // and leave the last turn unrecorded.
    if let Some(drain) = projection_drain
        .lock()
        .ok()
        .and_then(|mut cell| cell.take())
        && !drain.drain(turn::projection_drain_limit())
    {
        eprintln!("agy-acp-bridge: queued turn records were not written before the bridge exited");
    }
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

/// `creating` names the request a recorded conversation timeout was waiting
/// for. The refusal file carries only the reason, never the message.
fn startup_refusal(
    context: &CliContext,
    record: &SessionRecord,
    creating: bool,
) -> Option<CliError> {
    let path = refusal_path(context, record).ok()?;
    let code = crate::coordination::read_private_file(&path, 128).ok()?;
    match code.as_slice() {
        b"agy-autonomous-executable-unavailable" => Some(launch::executable_unavailable()),
        b"agy-autonomous-executable-untrusted" => Some(launch::executable_untrusted()),
        b"agy-autonomous-mode-unverified" => Some(protocol::mode_unverified()),
        b"agy-model-unverified" => Some(protocol::model_unverified()),
        b"agy-runtime-binding-invalid" => Some(control::invalid_binding()),
        b"agy-bridge-peer-unverified" => Some(control::invalid_peer()),
        b"agy-acp-provider-unavailable" => Some(protocol::provider_unavailable()),
        b"agy-conversation-timeout" => Some(protocol::conversation_timeout(
            CONVERSATION_TIMEOUT.as_secs(),
            creating,
        )),
        b"agy-acp-invalid-frame" => Some(protocol::invalid_frame()),
        b"agy-not-logged-in" => Some(protocol::not_logged_in()),
        b"agy-login-expired" => Some(protocol::login_expired()),
        b"agy-acp-permission-unverified" => Some(protocol::permission_unverified()),
        b"agy-initial-prompt-unavailable" => Some(protocol::prompt_unavailable()),
        b"agy-resume-unsupported" => Some(resume_unsupported()),
        b"agy-resume-conversation-mismatch" => Some(resume::conversation_mismatch()),
        b"agy-resume-writer-live" => Some(resume::writer_live()),
        _ => serde_json::from_slice::<config::Reason>(&code)
            .ok()
            .map(config::Reason::error)
            .or_else(|| protocol::frame_refusal(&code)),
    }
}

pub(super) fn wait_ready(context: &CliContext, record: &mut SessionRecord) -> Result<(), CliError> {
    let requested = resume::requested(record)?;
    let status = wait_bridge(context, record, requested.is_none())?;
    if requested.is_some_and(|id| id != status.conversation_id) {
        return Err(resume::conversation_mismatch());
    }
    if let Some(runtime) = &mut record.runtime {
        runtime.extra.remove(resume::LOAD_KEY);
    }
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
/// `creating` names the request the bridge is working on, so a recorded
/// conversation timeout says which one elapsed.
fn wait_bridge(
    context: &CliContext,
    record: &SessionRecord,
    creating: bool,
) -> Result<control::BridgeStatus, CliError> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match control::inspect(context, record) {
            Ok(status) => return Ok(status),
            Err(error) if error.code() == "agy-bridge-unavailable" && Instant::now() < deadline => {
                if let Some(error) = startup_refusal(context, record, creating) {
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
pub(crate) use turn::{Outcome, Refusal, epoch_text};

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
        (Some(text), [] | [SpecialKey::Enter]) => {
            let eligible = !withheld
                && crate::carries_literal_text(Some(text))
                && !guards.notice_envelope
                && guards.expected_idle_ready_boundary.is_none();
            if !eligible {
                return if keys.is_empty() {
                    ensure_terminal_writable(record)
                } else {
                    Err(send_unsupported())
                };
            }
            let mut missing = Vec::new();
            if keys.is_empty() {
                missing.push("--key enter");
            }
            if !guards.require_idle {
                missing.push("--require-idle");
            }
            if !guards.require_empty_composer {
                missing.push("--require-empty-composer");
            }
            if !missing.is_empty() {
                let code = if keys.is_empty() {
                    "session-terminal-input-read-only"
                } else {
                    "agy-send-unsupported"
                };
                Err(CliError::data(
                    code,
                    format!("agy text send requires {}", missing.join(", ")),
                    None,
                ))
            } else if !send::text_fits(text) {
                Err(send::input_too_large())
            } else {
                Ok(())
            }
        }
        _ => ensure_terminal_writable(record),
    }
}

pub(crate) use send::{
    Readiness, SendRefusal, dispatch as dispatch_prompt, readiness, ready_worker, text_fits,
};

/// An access-only session may need an idle reload. Refuse an expired login
/// before claiming the key. The bridge checks again at the write fence.
pub(super) fn reload_budget(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<Duration, CliError> {
    let home =
        crate::runtime_extra_string(record, HOME_KEY).ok_or_else(control::invalid_binding)?;
    let login = protocol::Login::at_launch(
        context,
        Path::new(home),
        &record.cwd,
        None,
        bound(record).is_some(),
    )?;
    Ok(if login.is_some() {
        RELOAD_TIMEOUT
    } else {
        Duration::ZERO
    })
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
