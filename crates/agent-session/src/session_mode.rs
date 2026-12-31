//! The session mode contract (`docs/specs/serve-session-modes-v1.md`): the
//! ways a harness can run on this host, the one a create gets, and what a
//! session reports about it.

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{AgentKind, CliContext, CliError, SessionRecord, agy, cli};

/// Record field, written once at creation.
const RECORD_KEY: &str = "session_mode";
/// Host settings in the state directory, shared by the daemon and the CLI.
const SETTINGS_FILE: &str = "session-modes.json";
const MAX_SETTINGS_BYTES: u64 = 4096;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SessionMode {
    Terminal,
    Structured,
}

impl SessionMode {
    fn parse(value: &str) -> Result<Self, CliError> {
        match value {
            "terminal" => Ok(Self::Terminal),
            "structured" => Ok(Self::Structured),
            _ => Err(invalid_mode()),
        }
    }
}

/// Why a mode is unsupported.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ReasonCode {
    TerminalNotSupported,
    ProfileNotSupported,
    StructuredNotAvailable,
    ProviderCliMissing,
    ProviderCliUnsupportedVersion,
    ProviderCliCheckFailed,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct ModeSupport {
    id: SessionMode,
    supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_code: Option<ReasonCode>,
}

impl ModeSupport {
    fn new(id: SessionMode, refusal: Option<ReasonCode>) -> Self {
        Self {
            id,
            supported: refusal.is_none(),
            reason_code: refusal,
        }
    }
}

/// The modes of one harness, or of one launch profile.
#[derive(Clone, Copy, Debug, Serialize)]
struct HarnessModes {
    /// A supported mode, or `null`.
    default: Option<SessionMode>,
    modes: [ModeSupport; 2],
}

impl HarnessModes {
    fn new(
        default: Option<SessionMode>,
        terminal: Option<ReasonCode>,
        structured: Option<ReasonCode>,
    ) -> Self {
        let modes = [
            ModeSupport::new(SessionMode::Terminal, terminal),
            ModeSupport::new(SessionMode::Structured, structured),
        ];
        Self {
            default: default.filter(|mode| modes.iter().any(|m| m.id == *mode && m.supported)),
            modes,
        }
    }

    fn claude(default: Option<SessionMode>) -> Self {
        Self::new(default, None, Some(ReasonCode::StructuredNotAvailable))
    }

    /// A Claude launch profile can point at another backend: terminal only.
    fn launch_profile() -> Self {
        Self::new(
            Some(SessionMode::Terminal),
            None,
            Some(ReasonCode::ProfileNotSupported),
        )
    }

    fn agy(structured: Option<ReasonCode>) -> Self {
        Self::new(
            Some(SessionMode::Structured),
            Some(ReasonCode::TerminalNotSupported),
            structured,
        )
    }

    fn require(&self, requested: SessionMode) -> Result<(), CliError> {
        match self
            .modes
            .iter()
            .find(|mode| mode.id == requested)
            .and_then(|mode| mode.reason_code)
        {
            None => Ok(()),
            Some(reason) => Err(CliError::data(
                "session-mode-unsupported",
                "this session mode is not supported here",
                Some(json!({ "session_mode": requested, "reason_code": reason })),
            )),
        }
    }
}

/// Only public mode identifiers may cross the Console boundary.
pub(crate) fn refusal_details(details: &Value) -> Option<Value> {
    let mode: SessionMode = serde_json::from_value(details["session_mode"].clone()).ok()?;
    let reason: ReasonCode = serde_json::from_value(details["reason_code"].clone()).ok()?;
    Some(json!({"session_mode": mode, "reason_code": reason}))
}

fn invalid_mode() -> CliError {
    CliError::usage(
        "invalid-session-mode",
        "session_mode must be terminal or structured",
        None,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    claude_default: Option<SessionMode>,
}

/// The host's default mode for a new Claude session.
fn claude_default(context: &CliContext) -> Result<SessionMode, CliError> {
    let invalid = || {
        CliError::data(
            "session-mode-config-invalid",
            "session-modes.json must contain an optional claude_default of terminal or structured",
            None,
        )
    };
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(context.state_dir.join(SETTINGS_FILE))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SessionMode::Terminal),
        Err(_) => return Err(invalid()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(invalid());
    }
    let settings: Settings = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    Ok(settings.claude_default.unwrap_or(SessionMode::Terminal))
}

/// The launch profile summaries, each Claude one with its own modes.
pub(crate) fn with_profile_modes(summaries: &impl Serialize) -> Value {
    let mut summaries = json!(summaries);
    for summary in summaries.as_array_mut().into_iter().flatten() {
        if summary["agent"] == AgentKind::Claude.as_str() {
            summary["session_modes"] = json!(HarnessModes::launch_profile());
        }
    }
    summaries
}

/// The `session_modes` capability.
pub(crate) fn advertised(context: &CliContext, agy: Option<ReasonCode>) -> Value {
    json!({
        "claude": HarnessModes::claude(claude_default(context).ok()),
        "agy": HarnessModes::agy(agy),
    })
}

/// What a create asks for. `agy` probes the launch only when the answer depends
/// on it.
struct Request<'a> {
    agent: AgentKind,
    mode: Option<&'a str>,
    profile: bool,
    resume: bool,
}

impl Request<'_> {
    /// The refusals that do not depend on this host.
    fn parse(&self) -> Result<Option<SessionMode>, CliError> {
        let selectable = matches!(self.agent, AgentKind::Claude | AgentKind::Agy);
        let Some(mode) = self.mode else {
            return Ok(None);
        };
        if !selectable {
            return Err(CliError::usage(
                "session-mode-not-selectable",
                "session_mode applies only to Claude and agy",
                None,
            ));
        }
        let mode = SessionMode::parse(mode)?;
        if self.resume && mode == SessionMode::Structured {
            return Err(CliError::data(
                "session-mode-resume-unsupported",
                "an existing conversation can only be resumed in terminal mode",
                None,
            ));
        }
        Ok(Some(mode))
    }

    fn admit(
        &self,
        context: &CliContext,
        agy: impl FnOnce() -> Option<ReasonCode>,
    ) -> Result<(), CliError> {
        let requested = self.parse()?;
        match (self.agent, requested) {
            (AgentKind::Claude, requested) => {
                let (modes, mode) = if self.profile {
                    (HarnessModes::launch_profile(), requested)
                } else {
                    let mode = match requested {
                        None if !self.resume => Some(claude_default(context)?),
                        requested => requested,
                    };
                    (HarnessModes::claude(None), mode)
                };
                mode.map_or(Ok(()), |mode| modes.require(mode))
            }
            (AgentKind::Agy, Some(mode)) => {
                let structured = (mode == SessionMode::Structured).then(agy).flatten();
                HarnessModes::agy(structured).require(mode)
            }
            // Without a mode, the agy launch checks refuse with their own codes.
            _ => Ok(()),
        }
    }
}

fn start_request(args: &cli::StartArgs) -> Request<'_> {
    Request {
        agent: args.agent,
        mode: args.session_mode.as_deref(),
        profile: args.initial_agent_profile.is_some(),
        resume: args.resume.is_some(),
    }
}

/// Refuse a `--session-mode` that no host would accept, before any dispatch.
pub(crate) fn check_start(args: &cli::StartArgs) -> Result<(), CliError> {
    start_request(args).parse().map(drop)
}

/// Every local start, before its journal, locks and record exist.
pub(crate) fn admit_start(context: &CliContext, args: &cli::StartArgs) -> Result<(), CliError> {
    agy::admit_start(args)?;
    start_request(args).admit(context, || agy::mode_refusal(args.agent_bin.as_deref()))
}

/// Every HTTP create, before its journal, locks and record exist.
pub(crate) async fn admit_create(
    context: &CliContext,
    agent: &str,
    mode: Option<&Value>,
    profile: bool,
    resume: bool,
) -> Result<(), CliError> {
    // An unknown agent is refused by the create itself.
    let Some(agent) = AgentKind::from_name(agent) else {
        return Ok(());
    };
    let mode = match mode {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_str().unwrap_or_default()),
    };
    let agy = if agent == AgentKind::Agy && mode == Some("structured") {
        agy::mode_reason(&agy::launch_advertised().await)
    } else {
        None
    };
    Request {
        agent,
        mode,
        profile,
        resume,
    }
    .admit(context, || agy)
}

/// The mode of a session: the recorded one, or for a record that predates it,
/// the only mode its harness had.
fn for_record(record: &SessionRecord) -> Option<SessionMode> {
    if agy::is_ours(record) {
        return Some(SessionMode::Structured);
    }
    if record.agent != AgentKind::Claude.as_str() {
        return None;
    }
    record
        .extra
        .get(RECORD_KEY)
        .and_then(Value::as_str)
        .and_then(|value| SessionMode::parse(value).ok())
        .or_else(|| (record.mode == "interactive").then_some(SessionMode::Terminal))
}

/// Write the mode into a new record.
pub(crate) fn store(record: &mut SessionRecord) {
    if let Some(mode) = for_record(record) {
        record.extra.insert(RECORD_KEY.into(), json!(mode));
    }
}

/// What a session's runtime supports, not whether it is allowed right now.
#[derive(Debug, Serialize)]
struct Controls {
    images: bool,
    model_change: bool,
    account_switch: bool,
    interrupt: bool,
    permission_answers: bool,
    resume: bool,
    restart: bool,
    clear: bool,
}

/// The mode fields of a list row or single session.
#[derive(Debug, Default, Serialize)]
pub(crate) struct View {
    #[serde(skip_serializing_if = "Option::is_none")]
    session_mode: Option<SessionMode>,
    /// `"none"` for a structured session.
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal_input: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_denial: Option<agy::LastDenial>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_controls: Option<Controls>,
}

impl View {
    pub(crate) fn for_record(context: &CliContext, record: &SessionRecord) -> Self {
        let session_mode = for_record(record);
        if !agy::is_ours(record) {
            return Self {
                session_mode,
                ..Self::default()
            };
        }
        Self {
            session_mode,
            terminal: Some("none"),
            terminal_input: Some("read_only"),
            last_denial: agy::LastDenial::for_record(context, record),
            session_controls: Some(Controls {
                images: false,
                model_change: false,
                account_switch: false,
                interrupt: true,
                permission_answers: false,
                resume: true,
                restart: false,
                clear: agy::clear::supported(record),
            }),
        }
    }
}
