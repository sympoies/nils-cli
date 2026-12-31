use std::collections::BTreeSet;
use std::io;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{CliContext, CliError};

use super::CONTROL_TIMEOUT;
use super::RELOAD_TIMEOUT;
use super::approval::Policy;
use super::clear::{ClearRefusal, Cleared, Conversation};
use super::turn::Turns;
use super::usage::Capture;

const ACP_VERSION: u64 = 1;
// agy 1.6.2 sent a 139,447-byte edit completion for a 66,000-byte file.
// This cap includes the terminating LF and applies only to provider stdout.
const FRAME_LIMIT: usize = 1024 * 1024;
// Even an unterminated string that takes almost no space after shortening
// must stop consuming provider output. Allow several large copies per line.
const WIRE_LIMIT: usize = 8 * FRAME_LIMIT;

mod login;
pub(super) use login::{Login, expired as login_expired};
mod recovery;
pub(super) use recovery::output_quiet;

pub(super) fn provider_unavailable() -> CliError {
    CliError::runtime(
        "agy-acp-provider-unavailable",
        "agy ACP provider exited or failed to respond",
        None,
    )
}

/// The exchange that opens a conversation outlasted its deadline. The count is
/// the deadline that elapsed, and the action names the request that was
/// waiting, so a slow provider is not reported as an exited one.
pub(super) fn conversation_timeout(seconds: u64, creating: bool) -> CliError {
    CliError::runtime(
        "agy-conversation-timeout",
        format!(
            "timed out after {seconds} seconds while {} the conversation",
            if creating { "creating" } else { "resuming" },
        ),
        None,
    )
}

pub(super) fn prompt_unavailable() -> CliError {
    CliError::data(
        "agy-initial-prompt-unavailable",
        "the agy initial prompt could not be read from the private session file",
        None,
    )
}

pub(super) fn invalid_frame() -> CliError {
    CliError::data(
        "agy-acp-invalid-frame",
        "agy ACP returned invalid control evidence",
        None,
    )
}

pub(super) fn not_logged_in() -> CliError {
    CliError::data(
        "agy-not-logged-in",
        "agy is not logged in; sign in with agy on this host, then start the session again",
        None,
    )
}

pub(super) fn permission_unverified() -> CliError {
    CliError::data(
        "agy-acp-permission-unverified",
        "agy did not supply a reject-once permission choice",
        None,
    )
}

pub(super) fn valid_conversation_id(id: &str) -> bool {
    // agy 1.5.22 uses the same canonical UUID in ACP and the durable
    // conversation names observed in #4391.
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| !uuid.is_nil() && uuid.to_string() == id)
}

pub(super) fn model_unverified() -> CliError {
    CliError::data(
        "agy-model-unverified",
        "agy did not confirm the configured model option",
        None,
    )
}

pub(super) fn mode_unverified() -> CliError {
    CliError::data(
        "agy-autonomous-mode-unverified",
        "agy did not confirm or retain the autonomous session's default mode",
        None,
    )
}

pub(super) async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncBufRead + Unpin),
    limit: u64,
) -> io::Result<T> {
    let mut bytes = Vec::new();
    let count = reader.take(limit + 1).read_until(b'\n', &mut bytes).await?;
    if count == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if count as u64 > limit || bytes.last() != Some(&b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(super) async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(message).map_err(|_| io::ErrorKind::InvalidData)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await
}

async fn initialize(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    capture: &Capture,
) -> Result<Value, CliError> {
    let (initialize, size) = request(
        input,
        output,
        policy,
        capture,
        1,
        "initialize",
        json!({ "protocolVersion": ACP_VERSION, "clientCapabilities": {} }),
    )
    .await?;
    if initialize["protocolVersion"].as_u64() != Some(ACP_VERSION) {
        return Err(FrameProblem::AcpVersion.error(size));
    }
    Ok(initialize)
}

pub(super) async fn handshake(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    cwd: &str,
    model: Option<&str>,
    capture: &Capture,
) -> Result<Session, CliError> {
    initialize(input, output, policy, capture).await?;
    let (session, _) = request(
        input,
        output,
        policy,
        capture,
        2,
        "session/new",
        json!({"cwd": cwd, "mcpServers": []}),
    )
    .await?;
    let conversation = session["sessionId"]
        .as_str()
        .filter(|id| valid_conversation_id(id))
        .ok_or_else(invalid_frame)?;
    // The provider pushes its first `usage_update` around this response, so
    // capture is bound before any option or mode frame is read (#4928).
    capture.arm(conversation);
    apply_session_options(
        input,
        output,
        policy,
        &session,
        conversation,
        model,
        capture,
        &SETUP_EXCHANGE,
        None,
        conversation,
    )
    .await
}

/// Load the recorded conversation exactly once. Its replay is history: the
/// notifications are drained without a turn and without reaching the pane.
pub(super) async fn resume(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    cwd: &str,
    conversation: &str,
    model: Option<&str>,
    capture: &Capture,
) -> Result<Session, CliError> {
    // The recorded conversation is known before the replay starts: a replayed
    // or freshly pushed `usage_update` refreshes the session snapshot (#4928).
    capture.arm(conversation);
    let initialize = initialize(input, output, policy, capture).await?;
    if initialize["agentCapabilities"]["loadSession"] != true {
        return Err(super::resume_unsupported());
    }
    // No clear ran on a new connection, so nothing is abandoned yet.
    let mut clear_state = ClearState::default();
    load(
        input,
        output,
        policy,
        cwd,
        conversation,
        model,
        capture,
        &mut clear_state,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn load(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    cwd: &str,
    conversation: &str,
    model: Option<&str>,
    capture: &Capture,
    clear_state: &mut ClearState,
) -> Result<Session, CliError> {
    write_request(
        input,
        2,
        "session/load",
        json!({"sessionId": conversation, "cwd": cwd, "mcpServers": []}),
    )
    .await?;
    let other = |message: &Value| {
        message
            .get("sessionId")
            .is_some_and(|id| id.as_str() != Some(conversation))
    };
    let loaded = loop {
        let mut message = provider_frame(output).await?.message;
        if clear_state.abandons(&message, &[conversation]) {
            // A login reload can meet the late frames of a refused clear.
            clear_state.handle_late_answer(&message, &[conversation]);
            continue;
        }
        if message.get("method").is_some() {
            if other(&message["params"]) {
                return Err(super::resume::conversation_mismatch());
            }
            handle_provider_message(input, &message, Some(policy), capture).await?;
        } else if message["id"].as_u64() == Some(2) {
            if message.get("error").is_some() {
                return Err(super::resume::conversation_mismatch());
            }
            break message
                .as_object_mut()
                .and_then(|message| message.remove("result"))
                .filter(Value::is_object)
                .ok_or_else(invalid_frame)?;
        } else {
            return Err(invalid_frame());
        }
    };
    if other(&loaded) {
        return Err(super::resume::conversation_mismatch());
    }
    apply_session_options(
        input,
        output,
        policy,
        &loaded,
        conversation,
        model,
        capture,
        &SETUP_EXCHANGE,
        Some(clear_state),
        conversation,
    )
    .await
}

/// Apply the configured model and the `default` mode to a new or loaded
/// conversation. agy does not persist the mode, so a load applies it again.
/// [`OptionExchange`] carries the request ids the exchange uses. A load and a
/// clear attempt also pass the [`ClearState`] and the conversation the bridge
/// serves meanwhile (#4934): the option loops drop the abandoned frames those
/// record, through the same late-answer handling the wait and drain loops use.
#[allow(clippy::too_many_arguments)]
async fn apply_session_options(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    session: &Value,
    conversation: &str,
    model: Option<&str>,
    capture: &Capture,
    exchange: &OptionExchange,
    mut state: Option<&mut ClearState>,
    served: &str,
) -> Result<Session, CliError> {
    if let Some(model) = model {
        let initial = select_option(session, "model").ok_or_else(model_unverified)?;
        if initial["currentValue"].as_str() != Some(model) {
            let applied = set_model_option(
                input,
                output,
                policy,
                conversation,
                model,
                capture,
                exchange,
                state.as_deref_mut(),
                served,
            )
            .await?;
            if !echo_confirms_family(&applied, initial, model) {
                return Err(model_unverified());
            }
        }
    }
    let modes = session["modes"]["availableModes"]
        .as_array()
        .ok_or_else(mode_unverified)?;
    let initial = session["modes"]["currentModeId"].as_str();
    if !modes.iter().any(|mode| mode["id"] == MODE)
        || !select_mode(
            input,
            output,
            policy,
            conversation,
            MODE,
            initial,
            capture,
            exchange,
            state,
            served,
        )
        .await?
    {
        return Err(mode_unverified());
    }
    Ok(Session {
        id: conversation.into(),
        // agy 1.6.0 reports a family in configOptions and a concrete ID
        // in models. A confirmed explicit selection supersedes session/new.
        model: model
            .or_else(|| session["models"]["currentModelId"].as_str())
            .and_then(crate::session_model::model_label),
        mode: MODE,
    })
}

/// The ACP session mode of the full-access launch.
const MODE: &str = "default";

pub(super) struct Session {
    pub(super) model: Option<String>,
    pub(super) id: String,
    pub(super) mode: &'static str,
}

fn select_option<'a>(state: &'a Value, id: &str) -> Option<&'a Value> {
    let mut matches = state["configOptions"]
        .as_array()?
        .iter()
        .filter(|option| option["id"].as_str() == Some(id));
    let option = matches.next().filter(|option| option["type"] == "select")?;
    matches.next().is_none().then_some(option)
}

/// agy 1.5.30 answers a concrete-id set without error but echoes the id's
/// family as currentValue (#4757): the session surface advertises families
/// while `agy models` lists concrete ids. Require the echo to be the id's
/// family — the echoed value itself, or a `-`-boundary prefix of the requested
/// id that the session itself advertises — never a hard-coded id table.
fn echo_confirms_family(applied: &Value, initial: &Value, model: &str) -> bool {
    let Some(echoed) =
        select_option(applied, "model").and_then(|option| option["currentValue"].as_str())
    else {
        return false;
    };
    if echoed == model {
        return true;
    }
    model.starts_with(echoed)
        && model[echoed.len()..].starts_with('-')
        && initial["options"].as_array().is_some_and(|options| {
            options
                .iter()
                .any(|option| option["value"].as_str() == Some(echoed))
        })
}

/// agy 1.5.22 sends an empty ACK and separately reports currentModeId.
/// Require both observations for this exact session before publishing readiness.
/// agy 1.6.0 sends no update for a set that changes nothing, so a requested
/// mode equal to this session's `session/new` `initial` mode is already
/// confirmed and only the ACK is awaited.
#[allow(clippy::too_many_arguments)]
async fn select_mode(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    conversation: &str,
    mode: &str,
    initial: Option<&str>,
    capture: &Capture,
    exchange: &OptionExchange,
    mut state: Option<&mut ClearState>,
    served: &str,
) -> Result<bool, CliError> {
    let id = exchange.mode_id;
    write_request(
        input,
        id,
        "session/set_mode",
        json!({ "sessionId": conversation, "modeId": mode }),
    )
    .await?;
    exchange
        .pending
        .fetch_or(MODE_OPTION_PENDING, Ordering::Relaxed);
    tokio::time::timeout(CONTROL_TIMEOUT, async {
        let mut acknowledged = false;
        let mut confirmed = initial == Some(mode);
        while !(acknowledged && confirmed) {
            let message = provider_frame(output).await?.message;
            if let Some(state) = state.as_deref_mut()
                && state.abandons(&message, &[served, conversation])
            {
                // An abandoned attempt's late frames never answer this
                // exchange and never name this session; record what such
                // an answer names and drop it before the mode checks below.
                state.handle_late_answer(&message, &[served, conversation]);
                continue;
            }
            if message.get("method").is_some() {
                let current = current_mode(&message, conversation)?;
                if current.is_some_and(|current| current != mode)
                    || configured_mode(&message, conversation)?
                        .is_some_and(|configured| configured != mode)
                {
                    return Err(mode_unverified());
                }
                if let Some(current) = current {
                    confirmed = current == mode;
                }
                handle_provider_message(input, &message, Some(policy), capture).await?;
            } else if message["id"].as_u64() == Some(id) {
                // The set is answered; whatever follows is confirmation,
                // not a pending request.
                exchange
                    .pending
                    .fetch_and(!MODE_OPTION_PENDING, Ordering::Relaxed);
                if message["error"].is_object() {
                    return Ok(false);
                }
                acknowledged = message["result"].is_object();
            } else {
                return Err(mode_unverified());
            }
        }
        Ok(true)
    })
    .await
    .map_err(|_| mode_unverified())?
}

fn current_mode<'a>(message: &'a Value, conversation: &str) -> Result<Option<&'a str>, CliError> {
    let params = &message["params"];
    let update = &params["update"];
    if message["method"] != "session/update" || update["sessionUpdate"] != "current_mode_update" {
        return Ok(None);
    }
    if params["sessionId"].as_str() != Some(conversation) {
        return Err(mode_unverified());
    }
    update["currentModeId"]
        .as_str()
        .map(Some)
        .ok_or_else(mode_unverified)
}

fn configured_mode<'a>(
    message: &'a Value,
    conversation: &str,
) -> Result<Option<&'a str>, CliError> {
    let params = &message["params"];
    let update = &params["update"];
    if message["method"] != "session/update" || update["sessionUpdate"] != "config_option_update" {
        return Ok(None);
    }
    if params["sessionId"].as_str() != Some(conversation) {
        return Err(mode_unverified());
    }
    select_option(update, "mode")
        .and_then(|option| option["currentValue"].as_str())
        .map(Some)
        .ok_or_else(mode_unverified)
}

async fn write_request(
    input: &mut (impl AsyncWrite + Unpin),
    id: u64,
    method: &str,
    params: Value,
) -> Result<(), CliError> {
    write_frame(
        input,
        &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
    )
    .await
    .map_err(|_| provider_unavailable())
}

async fn write_close(
    input: &mut (impl AsyncWrite + Unpin),
    id: u64,
    conversation: &str,
) -> Result<(), CliError> {
    write_request(
        input,
        id,
        "session/close",
        json!({"sessionId": conversation}),
    )
    .await
}

async fn request(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    capture: &Capture,
    id: u64,
    method: &str,
    params: Value,
) -> Result<(Value, usize), CliError> {
    write_request(input, id, method, params).await?;
    loop {
        let ReceivedFrame {
            mut message, size, ..
        } = provider_frame(output).await?;
        if message.get("method").is_some() {
            handle_provider_message(input, &message, Some(policy), capture).await?;
        } else if message["id"].as_u64() == Some(id) && message.get("error").is_none() {
            return message
                .as_object_mut()
                .and_then(|message| message.remove("result"))
                .filter(Value::is_object)
                .map(|result| (result, size))
                .ok_or_else(invalid_frame);
        } else if message["id"].as_u64() == Some(id) && authentication_required(&message["error"]) {
            return Err(not_logged_in());
        } else {
            return Err(invalid_frame());
        }
    }
}

/// agy 1.6.0 without a usable unified login answers `session/new` with exactly
/// this JSON-RPC error. Any other error stays an invalid frame.
fn authentication_required(error: &Value) -> bool {
    error["code"].as_i64() == Some(-32000)
        && error["message"].as_str() == Some("Authentication required")
}

/// A model set the session answers with a JSON-RPC error is unverified; a
/// non-error result confirms the set without requiring an echo of the concrete
/// id, because agy 1.5.30 echoes the id's family instead (#4757). Unlike
/// [`request`], this keeps the error frame instead of treating it as invalid.
#[allow(clippy::too_many_arguments)]
async fn set_model_option(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    conversation: &str,
    model: &str,
    capture: &Capture,
    exchange: &OptionExchange,
    mut state: Option<&mut ClearState>,
    served: &str,
) -> Result<Value, CliError> {
    let id = exchange.model_id;
    write_request(
        input,
        id,
        "session/set_config_option",
        json!({
            "sessionId": conversation,
            "configId": "model",
            "value": model,
        }),
    )
    .await?;
    exchange
        .pending
        .fetch_or(MODEL_OPTION_PENDING, Ordering::Relaxed);
    loop {
        let mut message = provider_frame(output).await?.message;
        if let Some(state) = state.as_deref_mut()
            && state.abandons(&message, &[served, conversation])
        {
            // An abandoned attempt's late frames never answer this exchange
            // and never name this session; record what such an answer names
            // and drop it before the frame checks below.
            state.handle_late_answer(&message, &[served, conversation]);
            continue;
        }
        if message.get("method").is_some() {
            handle_provider_message(input, &message, Some(policy), capture).await?;
        } else if message["id"].as_u64() == Some(id) {
            // The set is answered; a later failure is about its content.
            exchange
                .pending
                .fetch_and(!MODEL_OPTION_PENDING, Ordering::Relaxed);
            if message.get("error").is_some() {
                return Err(model_unverified());
            }
            return message
                .as_object_mut()
                .and_then(|message| message.remove("result"))
                .filter(Value::is_object)
                .ok_or_else(invalid_frame);
        } else {
            return Err(invalid_frame());
        }
    }
}

/// Keep partial bytes across select cancellation, including the turn active
/// when the first bytes arrived. Read on the bridge task so a parked reader
/// cannot retag already queued provider output after the next prompt starts.
pub(super) struct FrameReader<R> {
    output: R,
    bytes: Vec<u8>,
    received_turn: Option<u64>,
    size: usize,
    shortener: Shortener,
}

impl<R: AsyncBufRead + Unpin> FrameReader<R> {
    pub(super) fn new(output: R) -> Self {
        Self {
            output,
            bytes: Vec::new(),
            received_turn: None,
            size: 0,
            shortener: Shortener::default(),
        }
    }

    async fn receive(&mut self, turn: Option<u64>) -> Result<ReceivedFrame, CliError> {
        if self.size == 0 {
            self.received_turn = turn;
        }
        loop {
            let available = self.output.fill_buf().await.map_err(|_| invalid_frame())?;
            let available = &available[..available.len().min(WIRE_LIMIT + 1 - self.size)];
            let end = available.iter().position(|&byte| byte == b'\n');
            let chunk = &available[..end.map_or(available.len(), |i| i + 1)];
            if chunk.is_empty() && self.bytes.is_empty() {
                return Err(provider_unavailable());
            }
            let size = self.size + chunk.len();
            if size > WIRE_LIMIT {
                return Err(FrameProblem::Oversized.error(size));
            }
            if chunk.is_empty() {
                return Err(FrameProblem::Truncated.error(size));
            }
            if self.size <= FRAME_LIMIT && size > FRAME_LIMIT {
                let prefix = std::mem::take(&mut self.bytes);
                self.shortener.push(&mut self.bytes, &prefix);
            }
            if size > FRAME_LIMIT {
                self.shortener.push(&mut self.bytes, chunk);
                if self.bytes.len() > FRAME_LIMIT {
                    return Err(FrameProblem::Oversized.error(size));
                }
            } else {
                self.bytes.extend_from_slice(chunk);
            }
            self.size = size;
            let consumed = chunk.len();
            self.output.consume(consumed);
            if end.is_some() {
                break;
            }
        }
        let size = self.size;
        let oversized = size > FRAME_LIMIT;
        let mut message: Value = serde_json::from_slice(&self.bytes).map_err(|_| {
            if oversized {
                FrameProblem::Oversized
            } else {
                FrameProblem::InvalidJson
            }
            .error(size)
        })?;
        if message["jsonrpc"] != "2.0" {
            return Err(FrameProblem::JsonRpcVersion.error(size));
        }
        if oversized {
            let update = &message["params"]["update"];
            let action = match (message["method"].as_str(), message.get("id")) {
                (Some("session/update"), None)
                    if matches!(
                        update["sessionUpdate"].as_str(),
                        Some("tool_call" | "tool_call_update")
                    ) && update["toolCallId"].is_string()
                        && message["params"]["sessionId"].is_string() =>
                {
                    "shortened tool update"
                }
                (Some("session/request_permission"), Some(id))
                    if id.is_string() || id.is_i64() || id.is_u64() =>
                {
                    // Keep only the routing information. With no call or
                    // options the existing refusal path cancels and fences.
                    message["params"] = Value::Null;
                    "cancelled permission request"
                }
                _ => return Err(FrameProblem::Oversized.error(size)),
            };
            println!(
                "{}: {action}",
                FrameProblem::Oversized.error(size).message()
            );
        }
        self.bytes.clear();
        self.size = 0;
        self.shortener = Shortener::default();
        Ok(ReceivedFrame {
            message,
            turn: self.received_turn,
            size,
        })
    }
}

#[derive(serde::Deserialize, Serialize)]
enum FrameProblem {
    Oversized,
    Truncated,
    InvalidJson,
    JsonRpcVersion,
    AcpVersion,
}

#[derive(serde::Deserialize, Serialize)]
struct FrameFailure {
    problem: FrameProblem,
    bytes: usize,
}

impl FrameProblem {
    fn error(self, size: usize) -> CliError {
        let reason = match self {
            Self::Oversized => "oversized frame",
            Self::Truncated | Self::InvalidJson => "invalid JSON",
            Self::JsonRpcVersion => "wrong JSON-RPC version",
            Self::AcpVersion => "wrong protocol version",
        };
        let code = if matches!(self, Self::AcpVersion) {
            "agy-acp-identity-unverified"
        } else {
            "agy-acp-invalid-frame"
        };
        CliError::data(
            code,
            format!("agy ACP {reason} ({size} bytes, limit {FRAME_LIMIT} bytes)"),
            Some(json!(FrameFailure {
                problem: self,
                bytes: size
            })),
        )
    }
}

/// EOF can follow a prefix in either the drain reader or a reload reader.
/// A complete malformed frame says nothing about provider exit.
pub(super) fn provider_output_ended(error: &CliError) -> bool {
    error.code() == "agy-acp-provider-unavailable"
        || error
            .details()
            .and_then(|details| FrameFailure::deserialize(details).ok())
            .is_some_and(|frame| matches!(frame.problem, FrameProblem::Truncated))
}

// Across the bridge/start boundary carry only a known reason and, for frames, a count.
// Never forward an arbitrary error message or provider-supplied string.
pub(super) fn refusal_record(error: &CliError) -> String {
    if error.code() == super::config::CODE
        && let Some(details) = error.details()
        && let Ok(reason) = super::config::Reason::deserialize(details)
    {
        return json!(reason).to_string();
    }
    error
        .details()
        .and_then(|details| serde_json::from_value::<FrameFailure>(details.clone()).ok())
        .map_or_else(|| error.code().to_owned(), |frame| json!(frame).to_string())
}

pub(super) fn frame_refusal(record: &[u8]) -> Option<CliError> {
    let frame: FrameFailure = serde_json::from_slice(record).ok()?;
    Some(frame.problem.error(frame.bytes))
}

/// Only after overflow, elide long JSON strings while retaining the closing
/// tool status and ID even when they follow the output. Never use a prefix
/// as a string value. The reduced envelope must still parse and fit.
#[derive(Default)]
struct Shortener {
    start: Option<usize>,
    escaped: bool,
}

impl Shortener {
    fn push(&mut self, bytes: &mut Vec<u8>, chunk: &[u8]) {
        for &byte in chunk {
            if bytes.len() > FRAME_LIMIT {
                return;
            }
            if let Some(start) = self.start {
                let elide = bytes.len() - start > 8 * 1024;
                if !self.escaped && byte == b'"' {
                    self.start = None;
                    if elide {
                        bytes.truncate(start);
                        bytes.extend_from_slice(b"null");
                        continue;
                    }
                }
                self.escaped = !self.escaped && byte == b'\\';
                if elide {
                    continue;
                }
            } else if byte == b'"' {
                self.start = Some(bytes.len());
            }
            bytes.push(byte);
        }
    }
}

struct ReceivedFrame {
    size: usize,
    message: Value,
    turn: Option<u64>,
}

enum Event {
    Frame(ReceivedFrame),
    InitialPrompt,
    Command(super::turn::Command),
}

pub(super) async fn write_prompt(
    input: &mut (impl AsyncWrite + Unpin),
    request: u64,
    conversation: &str,
    text: &str,
) -> Result<(), CliError> {
    write_request(
        input,
        request,
        "session/prompt",
        json!({ "sessionId": conversation, "prompt": [{ "type": "text", "text": text }] }),
    )
    .await
}

pub(super) async fn write_cancel(
    input: &mut (impl AsyncWrite + Unpin),
    conversation: &str,
) -> Result<(), CliError> {
    write_frame(
        input,
        &json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": conversation } }),
    )
    .await
    .map_err(|_| provider_unavailable())
}

/// Check, answer and track one provider frame. `turn` is the active one.
#[allow(clippy::too_many_arguments)]
async fn observe_frame(
    input: &mut (impl AsyncWrite + Unpin),
    frame: ReceivedFrame,
    turn: Option<u64>,
    conversation: &str,
    mode: &str,
    turns: &mut Turns<'_>,
    policy: &Policy,
    capture: &Capture,
) -> Result<(), CliError> {
    let message = frame.message;
    if current_mode(&message, conversation)?.is_some_and(|current| current != mode)
        || configured_mode(&message, conversation)?.is_some_and(|current| current != mode)
    {
        return Err(mode_unverified());
    }
    let method = message["method"].as_str();
    let permission_request =
        method == Some("session/request_permission") && message.get("id").is_some();
    if permission_request && (frame.turn.is_none() || frame.turn != turn) {
        policy.reject_outside_turn(&message);
        turns.close();
        handle_provider_message(input, &message, None, capture).await?;
    } else if let Some(option) = permission_request
        .then(|| policy.decide(&message, conversation))
        .flatten()
    {
        turns.permitted(&message);
        allow_once(input, &message["id"], option).await?;
    } else {
        if permission_request {
            turns.denied();
        }
        if method.is_some() {
            handle_provider_message(input, &message, None, capture).await?;
        }
    }
    turns.observe(&message);
    Ok(())
}

/// Give the next prompt a worker with the current login. An idle bridge
/// reloads if its login changed. A worker that failed with open or late work
/// is replaced. A refusal wrote no prompt, and an error ends the bridge.
#[allow(clippy::too_many_arguments)]
async fn ready_worker(
    login: &mut Login<'_>,
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
    conversation: &str,
    mode: &str,
    turns: &mut Turns<'_>,
    policy: &Policy,
    capture: &Capture,
    clear_state: &mut ClearState,
) -> Result<Result<(), super::SendRefusal>, CliError> {
    let mut result = Ok(());
    if turns.idle() {
        result = login
            .prepare(input, frames, conversation, policy, capture, clear_state)
            .await
            .map(|late| {
                if let Some(late) = late {
                    turns.worker_reloaded(late);
                }
            });
    }
    if result.is_ok() && turns.needs_worker() {
        let replaced = login
            .replace(input, frames, conversation, policy, capture, clear_state)
            .await;
        result = match replaced {
            Ok(late) => {
                if !late.is_empty() {
                    turns.worker_reloaded(late);
                }
                old_worker_ended(
                    login,
                    input,
                    frames,
                    conversation,
                    mode,
                    turns,
                    policy,
                    capture,
                    clear_state,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if result.is_ok() {
            if !turns.needs_worker() {
                // Unattributable output closed the bridge meanwhile.
                return Ok(Err(super::SendRefusal::Unavailable));
            }
            login.forget_old();
            turns.worker_reloaded(BTreeSet::new());
        }
    }
    clear_state.send_pending_closes(input, turns).await;
    match result {
        Ok(()) => Ok(Ok(())),
        Err(error) if error.code() == "agy-login-expired" => {
            Ok(Err(super::SendRefusal::LoginExpired))
        }
        Err(error) if error.code() == "agy-worker-unsettled" => {
            Ok(Err(super::SendRefusal::WorkerUnsettled))
        }
        Err(error) => {
            turns.close();
            Err(error)
        }
    }
}

/// Wait until the replaced worker has ended. The new worker has no prompt yet,
/// so what the provider reports before that proof is late output of the old one.
#[allow(clippy::too_many_arguments)]
async fn old_worker_ended(
    login: &Login<'_>,
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
    conversation: &str,
    mode: &str,
    turns: &mut Turns<'_>,
    policy: &Policy,
    capture: &Capture,
    clear_state: &mut ClearState,
) -> Result<(), CliError> {
    let ended = login.old_ended();
    tokio::pin!(ended);
    loop {
        clear_state.send_pending_closes(input, turns).await;
        tokio::select! {
            biased;
            frame = frames.receive(None) => {
                let frame = frame?;
                if clear_state.abandons(&frame.message, &[conversation]) {
                    // Frames of an abandoned clear attempt never answer this
                    // wait; the shared handler records what they name and the
                    // proof of the old worker's end keeps coming (#4934).
                    clear_state.handle_late_answer(&frame.message, &[conversation]);
                    tokio::task::yield_now().await;
                    continue;
                }
                observe_frame(input, frame, None, conversation, mode, turns, policy, capture)
                    .await?;
            }
            result = &mut ended => {
                result?;
                return if frames.bytes.is_empty() {
                    Ok(())
                } else {
                    // The old worker's last update is still incomplete.
                    Err(login::unsettled())
                };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn drain<R: AsyncBufRead + Unpin>(
    context: &CliContext,
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut FrameReader<R>,
    conversation: &Conversation,
    cwd: &str,
    model: Option<&str>,
    mode: &str,
    turns: &mut Turns<'_>,
    mut initial_prompt: Option<&str>,
    policy: &Policy,
    capture: &Capture,
    mut login: Option<Login<'_>>,
    output_quiet: fn(&R) -> Result<bool, CliError>,
) -> Result<(), CliError> {
    // Writer locks of conversations a clear created, held for the bridge's
    // lifetime like the resumed conversation's lock at launch.
    let mut conversation_locks: Vec<std::fs::File> = Vec::new();
    // Clear-attempt bookkeeping: each attempt takes a free request-id block
    // and a failed attempt's ids and created conversation are recorded, so
    // the late frames of the attempt — its answers and its updates — are
    // dropped instead of closing the tracker or answering a later attempt
    // (#4934).
    let mut clear_state = ClearState::default();
    loop {
        clear_state.send_pending_closes(input, turns).await;
        let turn = turns.approval_turn();
        let event = if turn.is_none() {
            // An already-readable idle frame must be classified before any
            // send can start a new turn. A partial idle frame keeps its tag.
            tokio::select! {
                biased;
                frame = frames.receive(turn) => Event::Frame(frame?),
                _ = std::future::ready(()), if initial_prompt.is_some() => Event::InitialPrompt,
                Some(command) = turns.next_command() => Event::Command(command),
            }
        } else {
            tokio::select! {
                frame = frames.receive(turn) => Event::Frame(frame?),
                Some(command) = turns.next_command() => Event::Command(command),
            }
        };
        // Every surface reads the conversation the bridge serves now: a clear
        // replaces it in place while the loop keeps running (#4934).
        let current_conversation = conversation.get();
        match event {
            Event::Frame(frame) => {
                let message = &frame.message;
                if clear_state.abandons(message, &[current_conversation.as_str()]) {
                    // The provider answered a request of an abandoned
                    // attempt, or pushed an update for a conversation that
                    // attempt created and the bridge never took over: a
                    // refused clear's late frames. The shared handler
                    // records what a late answer names — the conversation,
                    // so its later updates are dropped too, and the freed
                    // request block. The recorded conversation and the
                    // tracker stay as they are. The frames never reach the
                    // mode checks or the tracker below, which close
                    // admission on anything they cannot attribute.
                    clear_state.handle_late_answer(message, &[current_conversation.as_str()]);
                    tokio::task::yield_now().await;
                    continue;
                }
                observe_frame(
                    input,
                    frame,
                    turn,
                    &current_conversation,
                    mode,
                    turns,
                    policy,
                    capture,
                )
                .await?;
                if turns.needs_worker() && login.is_none() {
                    // Without an access-only login no worker can be replaced.
                    turns.close();
                }
                if turns.recovering() {
                    recovery::resume(
                        input,
                        frames,
                        &current_conversation,
                        mode,
                        turns,
                        policy,
                        capture,
                        login.as_mut(),
                        &mut clear_state,
                        output_quiet,
                    )
                    .await?;
                }
            }
            Event::InitialPrompt => {
                if let Some(text) = initial_prompt.take() {
                    turns.prompt(input, &current_conversation, text).await?;
                }
            }
            Event::Command(super::turn::Command::Send {
                text,
                reply,
                finished,
            }) => {
                if let Some(login) = login.as_mut() {
                    if reply.is_closed() {
                        continue;
                    }
                    // Admission did this before the key was claimed. Only a
                    // login that changed since then reloads here.
                    let ready = ready_worker(
                        login,
                        input,
                        frames,
                        &current_conversation,
                        mode,
                        turns,
                        policy,
                        capture,
                        &mut clear_state,
                    )
                    .await;
                    match ready {
                        Ok(Ok(())) => {}
                        Ok(Err(refusal)) => {
                            let _ = reply.send(Err(refusal));
                            continue;
                        }
                        Err(error) => {
                            let _ = reply.send(Err(super::SendRefusal::Unavailable));
                            let _ = tokio::time::timeout(CONTROL_TIMEOUT, finished).await;
                            return Err(error);
                        }
                    }
                    if reply.is_closed() {
                        continue;
                    }
                }
                turns
                    .send(input, &current_conversation, &text, reply, finished)
                    .await?;
            }
            Event::Command(super::turn::Command::ReadyWorker(reply)) => {
                // The listener ends with the bridge, which the sender reads
                // as unavailable.
                let ready = match login.as_mut() {
                    Some(login) => {
                        ready_worker(
                            login,
                            input,
                            frames,
                            &current_conversation,
                            mode,
                            turns,
                            policy,
                            capture,
                            &mut clear_state,
                        )
                        .await?
                    }
                    None => Ok(()),
                };
                let _ = reply.send(ready);
            }
            Event::Command(super::turn::Command::Interrupt(reply)) => {
                turns.interrupt(input, &current_conversation, reply).await?;
            }
            Event::Command(super::turn::Command::Clear { reply }) => {
                let result = run_clear(
                    context,
                    input,
                    frames,
                    turns,
                    conversation,
                    cwd,
                    model,
                    policy,
                    capture,
                    login.as_mut(),
                    &mut conversation_locks,
                    &mut clear_state,
                )
                .await;
                let switched = result
                    .as_ref()
                    .is_ok_and(|cleared| cleared.conversation_id != current_conversation);
                if reply.send(result).is_ok() && switched {
                    // The switch is confirmed. Do not wait for the old
                    // worker: drain its updates and any close reply through
                    // the same filter as a refused clear's late frames.
                    clear_state.queue_close(&current_conversation);
                }
            }
        }
        // A flood of immediately-ready reads must still give the control
        // socket and provider-exit branch a chance to run.
        tokio::task::yield_now().await;
    }
}

/// The first clear request id. Each attempt takes a block of
/// [`CLEAR_REQUEST_SPAN`] ids below [`CLEAR_REQUEST_CEILING`] (`session/new`,
/// then the model and mode option sets); a block an unanswered failed
/// attempt still holds is skipped, so a clear id never answers or is
/// answered as a prompt request and a retry never reuses a held block.
const CLEAR_REQUEST: u64 = 50;

/// Clear request blocks stay entirely below this id: the prompt request ids
/// start at `FIRST_PROMPT_REQUEST` (100, turn.rs) and grow from there.
const CLEAR_REQUEST_CEILING: u64 = 100;

/// The request ids one clear attempt takes: `session/new`, the model option
/// and the mode option (see [`OptionExchange`]).
const CLEAR_REQUEST_SPAN: u64 = 3;

/// The bookkeeping of clear attempts (#4934). Every attempt takes a block of
/// request ids from [`ClearState::take_attempt`]; an attempt that fails
/// records its ids and, once it learned one, the conversation it created as
/// abandoned. [`ClearState::abandons`] tells the drain loop and a running
/// attempt which frames belong to an abandoned attempt, so they are dropped
/// before the mode checks and the tracker; every loop that drops them shares
/// [`ClearState::handle_late_answer`], so a late answer recorded by one loop
/// is never re-read as current by another.
#[derive(Default)]
struct ClearState {
    stale_request_ids: Vec<u64>,
    // Close and prompt IDs increase together. Only the prompt in flight
    // at the last close can still need a reply at or below that ID.
    last_close_id: u64,
    prompt_at_close: Option<u64>,
    abandoned_conversations: Vec<String>,
    // A retry can receive the late answer before its own session/new
    // names the same conversation. Let it revive that id before writing.
    pending_closes: Vec<String>,
    /// Failed attempts whose `session/new` request is still unanswered:
    /// until such an answer arrives, the conversation it names is unknown,
    /// so updates naming any conversation other than the served one are
    /// dropped as well (#4934).
    unanswered_session_news: u32,
}

impl ClearState {
    fn queue_close(&mut self, conversation: &str) {
        self.abandon_conversation(conversation);
        if valid_conversation_id(conversation) {
            self.pending_closes.push(conversation.to_owned());
        }
    }

    /// All readers record late answers. The bridge writes closes between
    /// exchanges, using the prompt sequence and never waiting for a reply.
    async fn send_pending_closes(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        turns: &mut Turns<'_>,
    ) {
        for conversation in std::mem::take(&mut self.pending_closes) {
            let id = turns.close_request_id();
            self.last_close_id = id;
            self.prompt_at_close = turns.active_request();
            let _ =
                tokio::time::timeout(CONTROL_TIMEOUT, write_close(input, id, &conversation)).await;
        }
    }

    /// An attempt's request-id block: `session/new`, the model option and
    /// the mode option. The scan takes the first block below the prompt id
    /// range whose ids no unanswered failed attempt still holds; reusing a
    /// quiet block is safe because a successful attempt's answers are all
    /// in. `None` means every block is held: the provider is not answering
    /// clear requests, and the caller refuses rather than spending ids the
    /// prompt range owns.
    fn take_attempt(&self) -> Option<[u64; 3]> {
        for first in (CLEAR_REQUEST..CLEAR_REQUEST_CEILING).step_by(CLEAR_REQUEST_SPAN as usize) {
            let block = [first, first + 1, first + 2];
            if block[2] >= CLEAR_REQUEST_CEILING {
                break;
            }
            if !block.iter().any(|id| self.stale_request_ids.contains(id)) {
                return Some(block);
            }
        }
        None
    }

    /// True when the frame belongs to an abandoned attempt: a response to a
    /// request the attempt issued, any frame naming a conversation the
    /// attempt created and the bridge never took over, or — while an
    /// abandoned `session/new` is still unanswered — any update naming a
    /// conversation other than the live ones, whose ids the attempt has not
    /// revealed yet.
    fn abandons(&self, message: &Value, live: &[&str]) -> bool {
        if message.get("method").is_some() {
            return match message["params"]["sessionId"].as_str() {
                Some(session) => {
                    self.abandoned_conversations
                        .iter()
                        .any(|abandoned| abandoned == session)
                        || (self.unanswered_session_news > 0 && !live.contains(&session))
                }
                None => false,
            };
        }
        message["id"].as_u64().is_some_and(|id| {
            if id >= CLEAR_REQUEST_CEILING {
                id <= self.last_close_id && Some(id) != self.prompt_at_close
            } else {
                self.stale_request_ids.contains(&id)
            }
        })
    }

    /// An abandoned attempt's `session/new` request is still unanswered:
    /// until its late answer arrives, [`ClearState::abandons`] drops updates
    /// naming any conversation other than the served one.
    fn note_unanswered_session_new(&mut self) {
        self.unanswered_session_news = self.unanswered_session_news.saturating_add(1);
    }

    /// Record what a late answer of an abandoned attempt names, so the
    /// conversation's later updates are dropped too, the attempt's outstanding
    /// `session/new` count settles, and the answered request's id block is
    /// freed for a later attempt. Every loop that drops an abandoned
    /// attempt's frames shares this handler (#4934).
    fn handle_late_answer(&mut self, message: &Value, live: &[&str]) {
        if message.get("method").is_some() {
            // An update names a conversation already recorded, or none the
            // attempt could have created; there is nothing to learn.
            return;
        }
        if let Some(id) = message["id"].as_u64()
            && (CLEAR_REQUEST..CLEAR_REQUEST_CEILING).contains(&id)
        {
            if (id - CLEAR_REQUEST).is_multiple_of(CLEAR_REQUEST_SPAN) {
                // The answer of a block's session/new request: the attempt
                // wrote no option requests, so its whole block is quiet and
                // the conversation it owes the bridge has arrived.
                self.unanswered_session_news = self.unanswered_session_news.saturating_sub(1);
                self.retire_block(id);
                if message.get("error").is_none()
                    && let Some(created) = message["result"]["sessionId"].as_str()
                    && !live.contains(&created)
                {
                    self.queue_close(created);
                }
            } else {
                self.stale_request_ids.retain(|stale| *stale != id);
            }
        }
    }

    /// Record a failed attempt: the ids of the requests it wrote but did
    /// not get answered may still be answered late, and the conversation it
    /// created may still push updates.
    fn abandon(&mut self, request_ids: &[u64], conversation: Option<&str>) {
        for &id in request_ids {
            if !self.stale_request_ids.contains(&id) {
                self.stale_request_ids.push(id);
            }
        }
        if let Some(conversation) = conversation {
            self.abandon_conversation(conversation);
        }
    }

    /// Retire the whole request block a late answer belongs to: an attempt
    /// writes its option requests only after this answer, so an answer
    /// arriving after the attempt was abandoned proves no other frame of
    /// the attempt is pending.
    fn retire_block(&mut self, answered: u64) {
        let block = (answered - CLEAR_REQUEST) / CLEAR_REQUEST_SPAN;
        self.stale_request_ids
            .retain(|id| *id < CLEAR_REQUEST || (id - CLEAR_REQUEST) / CLEAR_REQUEST_SPAN != block);
    }

    /// Remember a conversation an abandoned attempt created: its later
    /// updates are dropped like its late answers.
    fn abandon_conversation(&mut self, conversation: &str) {
        if !self
            .abandoned_conversations
            .iter()
            .any(|abandoned| abandoned == conversation)
        {
            self.abandoned_conversations.push(conversation.to_string());
        }
    }

    /// Accept the retry's option updates. Keep any queued close until
    /// both the options and the writer lock succeed.
    fn revive_frames(&mut self, conversation: &str) {
        self.abandoned_conversations
            .retain(|abandoned| abandoned != conversation);
    }
}

/// The request ids one option exchange uses (#4934). A clear attempt keeps
/// the exchange outside the future its bound drops, so the pending bits
/// survive a timeout and name exactly the requests to abandon.
struct OptionExchange {
    model_id: u64,
    mode_id: u64,
    /// Bits of the option requests written but not yet answered: a failed
    /// attempt abandons exactly these ids, so no answered or unsent id is
    /// held and every block retires once its late answers arrive. The
    /// setup exchange never reads them.
    pending: AtomicU8,
}

/// The pending bit of the model option request.
const MODEL_OPTION_PENDING: u8 = 1;
/// The pending bit of the mode option request.
const MODE_OPTION_PENDING: u8 = 2;

/// The fixed option-exchange request ids of the one-shot session setup on a
/// new connection (the launch handshake and the resume load): setup runs a
/// single exchange and never retries it, so it keeps fixed ids. A clear
/// attempt allocates its own ids instead.
const SETUP_MODEL_OPTION_ID: u64 = 3;
const SETUP_MODE_OPTION_ID: u64 = 5;

/// The setup exchange of a fresh connection: one exchange, nothing
/// abandoned, so its frames are never filtered. A `static` because the
/// pending bits need interior mutability; the setup path never reads
/// them, and one connection runs at most one setup exchange.
static SETUP_EXCHANGE: OptionExchange = OptionExchange {
    model_id: SETUP_MODEL_OPTION_ID,
    mode_id: SETUP_MODE_OPTION_ID,
    pending: AtomicU8::new(0),
};

/// The bridge half of a clear (#4934): every step must succeed before the
/// switch, so any failure refuses the clear, records the attempt as
/// abandoned, and the drain loop keeps serving the recorded conversation.
#[allow(clippy::too_many_arguments)]
async fn run_clear(
    context: &CliContext,
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
    turns: &mut Turns<'_>,
    conversation: &Conversation,
    cwd: &str,
    model: Option<&str>,
    policy: &Policy,
    capture: &Capture,
    login: Option<&mut Login<'_>>,
    locks: &mut Vec<std::fs::File>,
    state: &mut ClearState,
) -> Result<Cleared, ClearRefusal> {
    if !turns.idle() {
        return Err(ClearRefusal::Busy);
    }
    // The access-only login refresh mirrors the guarded send: the fresh
    // conversation must not inherit an expired worker credential.
    if let Some(login) = login {
        let current = conversation.get();
        match login
            .prepare(input, frames, &current, policy, capture, state)
            .await
        {
            // The reload's result reaches the tracker exactly as on the send
            // path: the old worker's late calls keep admission closed until
            // that worker is proved to have ended.
            Ok(Some(late)) => turns.worker_reloaded(late),
            Ok(None) => {}
            Err(error) => {
                let refusal = refusal_for(&error);
                if refusal != ClearRefusal::LoginExpired {
                    // As on the send path: a failed reload loses the late
                    // calls it received, so idle is no longer proved.
                    turns.close();
                }
                return Err(refusal);
            }
        }
    }
    // The reload can meet the old worker's late calls: as every send
    // requires, the switch must not start until the tracker settles the
    // worker. A shell can also have reserved the bridge meanwhile.
    if !turns.idle() {
        return Err(if turns.closed() {
            ClearRefusal::Unavailable
        } else {
            ClearRefusal::Busy
        });
    }
    // The attempt's own request-id block, so a retry never reuses the ids of
    // an abandoned attempt. No block is free when the provider stopped
    // answering clear requests; refuse rather than spend prompt-range ids.
    let Some(request_ids) = state.take_attempt() else {
        return Err(ClearRefusal::Unavailable);
    };
    // The conversation the bridge serves until this attempt switches: an
    // abandoned attempt's updates naming any other conversation are dropped
    // while its session/new answer is outstanding (#4934).
    let served = conversation.get();
    let cleared = match new_conversation(
        input,
        frames,
        cwd,
        model,
        policy,
        capture,
        request_ids,
        served.as_str(),
        state,
    )
    .await
    {
        // new_conversation records the failed attempt's ids and any
        // conversation it created, so the attempt's late frames — its
        // answers and its updates — are dropped from here on.
        Ok(cleared) => cleared,
        Err(error) => return Err(refusal_for(&error)),
    };
    // The fresh conversation has one writer like any resumed one: hold its
    // lock for the bridge's lifetime, then switch every live surface at once.
    let lock = match super::resume::writer_lock(context, &cleared.conversation_id) {
        Ok(lock) => lock,
        Err(_) => {
            // The conversation exists but the bridge never adopts it. Every
            // request was answered, so only the conversation's later frames
            // can still arrive; drop them from here on.
            state.abandon_conversation(&cleared.conversation_id);
            return Err(ClearRefusal::Unavailable);
        }
    };
    conversation.set(&cleared.conversation_id);
    state
        .pending_closes
        .retain(|pending| pending != &cleared.conversation_id);
    capture.arm(&cleared.conversation_id);
    locks.push(lock);
    Ok(cleared)
}

fn refusal_for(error: &CliError) -> ClearRefusal {
    if matches!(error.code(), "agy-login-expired" | "agy-not-logged-in") {
        ClearRefusal::LoginExpired
    } else {
        ClearRefusal::Unavailable
    }
}

/// Start a fresh conversation on the live connection (#4934). Frames until
/// the response are handled without the tracker: the old conversation stays
/// bound until the caller switches. A JSON-RPC error or an unusable id
/// refuses the clear; only a provider exit ends the bridge, through the
/// drain loop's own reads. A failed attempt records its request ids and the
/// conversation it created as abandoned, so its late frames — the answers
/// and the updates alike — are dropped instead of reaching the mode checks
/// or the tracker. `served` is the conversation the bridge serves until
/// this attempt switches.
#[allow(clippy::too_many_arguments)]
async fn new_conversation(
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
    cwd: &str,
    model: Option<&str>,
    policy: &Policy,
    capture: &Capture,
    request_ids: [u64; 3],
    served: &str,
    state: &mut ClearState,
) -> Result<Cleared, CliError> {
    // The conversation this attempt created, learned before its options are
    // applied: a failure after that point abandons a real conversation.
    let mut created: Option<String> = None;
    // Which requests of this attempt may still be answered late. An answered
    // request can never be answered again and a request never written can
    // never be answered at all, so a failure records exactly the requests
    // written but unanswered: holding answered or unsent ids would exhaust
    // the block range for failures the provider already answered (a login
    // error, a malformed result) or could not have answered (the option
    // requests of an attempt whose session/new answer never arrived).
    let mut waiting = false;
    let mut exchanging = false;
    // The exchange outlives the timed future: when the bound expires the
    // future is dropped mid-exchange, and its pending bits are the only
    // record of the option requests written but unanswered (#4934).
    let exchange = OptionExchange {
        model_id: request_ids[1],
        mode_id: request_ids[2],
        pending: AtomicU8::new(0),
    };
    let outcome = tokio::time::timeout(RELOAD_TIMEOUT, async {
        // A frame the interrupted select left partial must complete before
        // the option exchange reads the stream through a fresh reader.
        if !frames.bytes.is_empty() {
            let message = frames.receive(None).await?.message;
            if state.abandons(&message, &[served]) {
                state.handle_late_answer(&message, &[served]);
            } else {
                handle_provider_message(input, &message, Some(policy), capture).await?;
            }
        }
        write_request(
            input,
            request_ids[0],
            "session/new",
            json!({"cwd": cwd, "mcpServers": []}),
        )
        .await?;
        waiting = true;
        let result = loop {
            let mut message = frames.receive(None).await?.message;
            if state.abandons(&message, &[served]) {
                // A refused earlier attempt answers late, or pushes an
                // update for a conversation the bridge never took over;
                // record what a late answer names — the conversation and
                // the freed request block — and drop the frame, keeping
                // this attempt's wait for its own exchange.
                state.handle_late_answer(&message, &[served]);
                continue;
            }
            if message.get("method").is_some() {
                handle_provider_message(input, &message, Some(policy), capture).await?;
            } else if message["id"].as_u64() == Some(request_ids[0]) {
                // The provider answered this attempt's request: nothing it
                // can answer late anymore — until an option request is
                // sent.
                waiting = false;
                if authentication_required(&message["error"]) {
                    return Err(not_logged_in());
                }
                if message.get("error").is_some() {
                    return Err(invalid_frame());
                }
                break message
                    .as_object_mut()
                    .and_then(|message| message.remove("result"))
                    .filter(Value::is_object)
                    .ok_or_else(invalid_frame)?;
            } else {
                return Err(invalid_frame());
            }
        };
        let conversation = result["sessionId"]
            .as_str()
            .filter(|id| valid_conversation_id(id))
            .ok_or_else(invalid_frame)?;
        state.revive_frames(conversation);
        created = Some(conversation.to_string());
        // The option requests may be answered late even when this fails.
        exchanging = true;
        let session = apply_session_options(
            input,
            &mut frames.output,
            policy,
            &result,
            conversation,
            model,
            capture,
            &exchange,
            Some(&mut *state),
            served,
        )
        .await?;
        Ok(Cleared {
            conversation_id: conversation.into(),
            model: session.model,
        })
    })
    .await;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(_) => Err(provider_unavailable()),
    };
    if outcome.is_err() {
        if waiting {
            // Only the session/new request was written; the option requests
            // were never sent, so nothing else of this attempt can arrive.
            // Until its late answer lands, updates naming any conversation
            // other than the served one belong to no live attempt.
            state.note_unanswered_session_new();
            state.abandon(&[request_ids[0]], None);
        } else if exchanging {
            // The session/new answer arrived; the option requests the
            // exchange wrote but did not get answered may still be answered
            // late, together with updates for the conversation. The exchange
            // outlived the failed future, so its pending bits are read here.
            let pending = exchange.pending.load(Ordering::Relaxed);
            let mut option_ids = Vec::with_capacity(2);
            if pending & MODEL_OPTION_PENDING != 0 {
                option_ids.push(request_ids[1]);
            }
            if pending & MODE_OPTION_PENDING != 0 {
                option_ids.push(request_ids[2]);
            }
            state.abandon(&option_ids, created.as_deref());
        }
    }
    outcome
}

async fn provider_frame(
    output: &mut (impl AsyncBufRead + Unpin),
) -> Result<ReceivedFrame, CliError> {
    FrameReader::new(output).receive(None).await
}

/// `setup` is the policy while the session is still being negotiated: a
/// permission request there is rejected and audited here. After setup the
/// drain loop has already audited the decision.
async fn handle_provider_message(
    input: &mut (impl AsyncWrite + Unpin),
    message: &Value,
    setup: Option<&Policy>,
    capture: &Capture,
) -> Result<(), CliError> {
    let method = message["method"].as_str().ok_or_else(invalid_frame)?;
    let Some(id) = message.get("id") else {
        // Notifications are optional display data in this slice. Drain them
        // without retaining payloads or putting them on the terminal; the one
        // bounded exception is the bridge-captured usage fact (#4928).
        capture.observe(message);
        return Ok(());
    };
    if !(id.is_i64() || id.is_u64() || id.is_string()) {
        return Err(invalid_frame());
    }
    let permission = method == "session/request_permission";
    if let Some(policy) = setup.filter(|_| permission) {
        policy.record_setup_denial(message);
    }
    let rejected = permission
        .then(|| reject_option(&message["params"]["options"]))
        .flatten();
    let response = match (permission, rejected) {
        (true, Some(option)) => json!({
            "result": { "outcome": { "outcome": "selected", "optionId": option } }
        }),
        (true, None) => json!({ "result": { "outcome": { "outcome": "cancelled" } } }),
        (false, _) => json!({ "error": { "code": -32601, "message": "Method not available" } }),
    };
    let mut response = response;
    response["jsonrpc"] = json!("2.0");
    response["id"] = id.clone();
    tokio::time::timeout(CONTROL_TIMEOUT, write_frame(input, &response))
        .await
        .map_err(|_| provider_unavailable())?
        .map_err(|_| provider_unavailable())?;
    if permission && rejected.is_none() {
        return Err(permission_unverified());
    }
    Ok(())
}

async fn allow_once(
    input: &mut (impl AsyncWrite + Unpin),
    id: &Value,
    option: &str,
) -> Result<(), CliError> {
    if !(id.is_i64() || id.is_u64() || id.is_string()) {
        return Err(invalid_frame());
    }
    let response = json!({
        "jsonrpc": "2.0", "id": id,
        "result": { "outcome": { "outcome": "selected", "optionId": option } }
    });
    tokio::time::timeout(CONTROL_TIMEOUT, write_frame(input, &response))
        .await
        .map_err(|_| provider_unavailable())?
        .map_err(|_| provider_unavailable())
}

/// A request the bridge does not approve gets the single ACP option of kind
/// `reject_once`: the provider's own refusal of this one call.
fn reject_option(options: &Value) -> Option<&str> {
    let options = options.as_array()?;
    let mut reject = options
        .iter()
        .filter(|option| option["kind"] == "reject_once");
    let id = reject.next()?.get("optionId")?.as_str()?;
    if id.is_empty()
        || reject.next().is_some()
        || options
            .iter()
            .filter(|option| option["optionId"].as_str() == Some(id))
            .count()
            != 1
    {
        return None;
    }
    Some(id)
}

pub(super) fn prepare_pane() {
    let fd = std::io::stdin().as_raw_fd();
    // SAFETY: termios is initialized by tcgetattr on success, and the
    // stack allocation remains valid for both calls.
    unsafe {
        let mut settings = std::mem::MaybeUninit::<libc::termios>::uninit();
        if libc::tcgetattr(fd, settings.as_mut_ptr()) == 0 {
            let mut settings = settings.assume_init();
            settings.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ISIG);
            libc::tcsetattr(fd, libc::TCSANOW, &settings);
        }
    }
}

#[cfg(test)]
mod tests;
