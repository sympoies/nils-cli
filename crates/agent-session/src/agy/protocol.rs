use std::io;
use std::os::fd::AsRawFd;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::CliError;

use super::approval::Policy;
use super::turn::Turns;
use super::{CONTROL_TIMEOUT, LaunchProfile};

const ACP_VERSION: u64 = 1;
const FRAME_LIMIT: u64 = 64 * 1024;

pub(super) fn provider_unavailable() -> CliError {
    CliError::runtime(
        "agy-acp-provider-unavailable",
        "agy ACP provider exited or failed to respond",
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
        "agy ACP returned invalid or oversized control evidence",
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

pub(super) fn identity_unverified() -> CliError {
    CliError::data(
        "agy-acp-identity-unverified",
        "agy ACP protocol version could not be verified",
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
        "agy-restricted-mode-unverified",
        "agy did not confirm the restricted session mode",
        None,
    )
}

pub(super) fn profile_mode_unverified(profile: LaunchProfile) -> CliError {
    match profile {
        LaunchProfile::Restricted => mode_unverified(),
        LaunchProfile::Autonomous => CliError::data(
            "agy-autonomous-mode-unverified",
            "agy did not confirm or retain the autonomous session's default mode",
            None,
        ),
    }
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
) -> Result<Value, CliError> {
    let initialize = request(
        input,
        output,
        policy,
        1,
        "initialize",
        json!({ "protocolVersion": ACP_VERSION, "clientCapabilities": {} }),
    )
    .await?;
    if initialize["protocolVersion"].as_u64() != Some(ACP_VERSION) {
        return Err(identity_unverified());
    }
    Ok(initialize)
}

pub(super) async fn handshake(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    cwd: &str,
    model: Option<&str>,
) -> Result<Session, CliError> {
    let initialize = initialize(input, output, policy).await?;
    let session = request(
        input,
        output,
        policy,
        2,
        "session/new",
        session_params(policy, &initialize, json!({"cwd": cwd, "mcpServers": []})),
    )
    .await?;
    let conversation = session["sessionId"]
        .as_str()
        .filter(|id| valid_conversation_id(id))
        .ok_or_else(invalid_frame)?;
    apply_profile(input, output, policy, &session, conversation, model).await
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
) -> Result<Session, CliError> {
    let initialize = initialize(input, output, policy).await?;
    if initialize["agentCapabilities"]["loadSession"] != true {
        return Err(super::resume_unsupported());
    }
    write_request(
        input,
        2,
        "session/load",
        session_params(
            policy,
            &initialize,
            json!({"sessionId": conversation, "cwd": cwd, "mcpServers": []}),
        ),
    )
    .await?;
    let other = |message: &Value| {
        message
            .get("sessionId")
            .is_some_and(|id| id.as_str() != Some(conversation))
    };
    let loaded = loop {
        let mut message = provider_frame(output).await?;
        if message.get("method").is_some() {
            if other(&message["params"]) {
                return Err(super::resume::conversation_mismatch());
            }
            handle_provider_message(input, &message, Some(policy)).await?;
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
    apply_profile(input, output, policy, &loaded, conversation, model).await
}

fn session_params(policy: &Policy, initialize: &Value, mut params: Value) -> Value {
    if initialize["agentCapabilities"]["mcpCapabilities"]["http"] == true
        && let Some(server) = &policy.delivery
    {
        params["mcpServers"] = json!([server.registration()]);
        params["_meta"] = json!({"antigravity": {"eagerMcpServers": [server.name()]}});
    }
    params
}

/// Apply the configured model and the profile's mode to a new or loaded
/// conversation. agy does not persist the mode, so a load applies it again.
async fn apply_profile(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    session: &Value,
    conversation: &str,
    model: Option<&str>,
) -> Result<Session, CliError> {
    if let Some(model) = model {
        let initial = select_option(session, "model").ok_or_else(model_unverified)?;
        if initial["currentValue"].as_str() != Some(model) {
            let applied = set_model_option(input, output, policy, conversation, model).await?;
            if !echo_confirms_family(&applied, initial, model) {
                return Err(model_unverified());
            }
        }
    }
    let mode_error = || profile_mode_unverified(policy.profile);
    let modes = session["modes"]["availableModes"]
        .as_array()
        .ok_or_else(mode_error)?;
    let initial = session["modes"]["currentModeId"].as_str();
    let mut mode = "default";
    if policy.profile == LaunchProfile::Restricted
        && modes.iter().any(|mode| mode["id"] == "plan")
        && select_mode(input, output, policy, conversation, "plan", initial).await?
    {
        mode = "plan";
    }
    if mode == "default"
        && (!modes.iter().any(|mode| mode["id"] == "default")
            || !select_mode(input, output, policy, conversation, "default", initial).await?)
    {
        return Err(mode_error());
    }
    Ok(Session {
        id: conversation.into(),
        // agy 1.6.0 reports a family in configOptions and a concrete ID
        // in models. A confirmed explicit selection supersedes session/new.
        model: model
            .or_else(|| session["models"]["currentModelId"].as_str())
            .and_then(crate::session_model::model_label),
        mode,
    })
}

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
async fn select_mode(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    conversation: &str,
    mode: &str,
    initial: Option<&str>,
) -> Result<bool, CliError> {
    let mode_error = || profile_mode_unverified(policy.profile);
    let id = if mode == "plan" { 4 } else { 5 };
    write_request(
        input,
        id,
        "session/set_mode",
        json!({ "sessionId": conversation, "modeId": mode }),
    )
    .await?;
    tokio::time::timeout(CONTROL_TIMEOUT, async {
        let mut acknowledged = false;
        let mut confirmed = initial == Some(mode);
        while !(acknowledged && confirmed) {
            let message = provider_frame(output).await?;
            if message.get("method").is_some() {
                let current = current_mode(&message, conversation).map_err(|_| mode_error())?;
                if policy.profile == LaunchProfile::Autonomous
                    && (current.is_some_and(|current| current != mode)
                        || configured_mode(&message, conversation)
                            .map_err(|_| mode_error())?
                            .is_some_and(|configured| configured != mode))
                {
                    return Err(mode_error());
                }
                if let Some(current) = current {
                    confirmed = current == mode;
                }
                handle_provider_message(input, &message, Some(policy)).await?;
            } else if message["id"].as_u64() == Some(id) {
                if message["error"].is_object() {
                    return Ok(false);
                }
                acknowledged = message["result"].is_object();
            } else {
                return Err(mode_error());
            }
        }
        Ok(true)
    })
    .await
    .map_err(|_| mode_error())?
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

async fn request(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, CliError> {
    write_request(input, id, method, params).await?;
    loop {
        let mut message = provider_frame(output).await?;
        if message.get("method").is_some() {
            handle_provider_message(input, &message, Some(policy)).await?;
        } else if message["id"].as_u64() == Some(id) && message.get("error").is_none() {
            return message
                .as_object_mut()
                .and_then(|message| message.remove("result"))
                .filter(Value::is_object)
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
async fn set_model_option(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    policy: &Policy,
    conversation: &str,
    model: &str,
) -> Result<Value, CliError> {
    write_request(
        input,
        3,
        "session/set_config_option",
        json!({
            "sessionId": conversation,
            "configId": "model",
            "value": model,
        }),
    )
    .await?;
    loop {
        let mut message = provider_frame(output).await?;
        if message.get("method").is_some() {
            handle_provider_message(input, &message, Some(policy)).await?;
        } else if message["id"].as_u64() == Some(3) {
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

pub(super) enum ProviderFrames<R> {
    Restricted(mpsc::Receiver<Result<Value, CliError>>),
    Autonomous(FrameReader<R>),
}

impl<R: AsyncBufRead + Unpin + Send + 'static> ProviderFrames<R> {
    pub(super) fn new(mut output: R, profile: LaunchProfile) -> Self {
        if profile == LaunchProfile::Autonomous {
            return Self::tagged(output);
        }
        // Keep the restricted bridge's original buffered reader and fair
        // selection of control requests.
        let (frames, receive) = mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                let frame = provider_frame(&mut output).await;
                let failed = frame.is_err();
                if frames.send(frame).await.is_err() || failed {
                    break;
                }
            }
        });
        Self::Restricted(receive)
    }

    pub(super) fn tagged(output: R) -> Self {
        Self::Autonomous(FrameReader::new(output))
    }
}

impl<R: AsyncBufRead + Unpin> ProviderFrames<R> {
    async fn receive(&mut self, turn: Option<u64>) -> Result<ReceivedFrame, CliError> {
        match self {
            Self::Restricted(frames) => Ok(ReceivedFrame {
                message: frames.recv().await.ok_or_else(provider_unavailable)??,
                turn: None,
            }),
            Self::Autonomous(reader) => reader.receive(turn).await,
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
}

impl<R: AsyncBufRead + Unpin> FrameReader<R> {
    fn new(output: R) -> Self {
        Self {
            output,
            bytes: Vec::new(),
            received_turn: None,
        }
    }

    async fn receive(&mut self, turn: Option<u64>) -> Result<ReceivedFrame, CliError> {
        if self.bytes.is_empty() {
            self.received_turn = turn;
        }
        let remaining = FRAME_LIMIT + 1 - self.bytes.len() as u64;
        (&mut self.output)
            .take(remaining)
            .read_until(b'\n', &mut self.bytes)
            .await
            .map_err(|_| invalid_frame())?;
        if self.bytes.is_empty() {
            return Err(provider_unavailable());
        }
        if self.bytes.len() as u64 > FRAME_LIMIT || self.bytes.last() != Some(&b'\n') {
            return Err(invalid_frame());
        }
        let message = serde_json::from_slice(&self.bytes).map_err(|_| invalid_frame())?;
        check_provider_frame(&message)?;
        self.bytes.clear();
        Ok(ReceivedFrame {
            message,
            turn: self.received_turn,
        })
    }
}

struct ReceivedFrame {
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

pub(super) async fn drain(
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut ProviderFrames<impl AsyncBufRead + Unpin>,
    conversation: &str,
    mode: &str,
    turns: &mut Turns<'_>,
    mut initial_prompt: Option<&str>,
    policy: &Policy,
) -> Result<(), CliError> {
    let autonomous = policy.profile == LaunchProfile::Autonomous;
    let tagged = autonomous || policy.delivery.is_some();
    let sync_delivery_turn = |turn| {
        if let Some(delivery) = &policy.delivery {
            delivery.set_turn(turn);
        }
    };
    if !tagged && let Some(text) = initial_prompt.take() {
        turns.prompt(input, conversation, text).await?;
    }
    loop {
        let turn = turns.approval_turn();
        let event = if tagged && turn.is_none() {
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
        match event {
            Event::Frame(frame) => {
                let mode_error = || profile_mode_unverified(policy.profile);
                let message = frame.message;
                // A terminal response or a foreign update can close the turn.
                // Revoke before projecting it or responding on another path.
                if message.get("method").is_none()
                    || (message["method"] == "session/update"
                        && message["params"]["sessionId"] != conversation)
                {
                    sync_delivery_turn(None);
                }
                if current_mode(&message, conversation)
                    .map_err(|_| mode_error())?
                    .is_some_and(|current| current != mode)
                    || configured_mode(&message, conversation)
                        .map_err(|_| mode_error())?
                        .is_some_and(|current| current != mode)
                {
                    sync_delivery_turn(None);
                    return Err(mode_error());
                }
                let method = message["method"].as_str();
                let permission_request =
                    method == Some("session/request_permission") && message.get("id").is_some();
                let delivery_request = policy
                    .delivery
                    .as_ref()
                    .is_some_and(|server| server.matches(&message["params"]["toolCall"]));
                if permission_request
                    && (autonomous || delivery_request)
                    && (frame.turn.is_none() || frame.turn != turn)
                {
                    policy.reject_outside_turn(&message);
                    if autonomous {
                        turns.close();
                    } else {
                        turns.denied();
                    }
                    sync_delivery_turn(turns.approval_turn());
                    handle_provider_message(input, &message, None).await?;
                } else if let Some(option) = permission_request
                    .then(|| policy.decide(&message, conversation))
                    .flatten()
                {
                    turns.permitted();
                    sync_delivery_turn(turns.approval_turn());
                    allow_once(input, &message["id"], option).await?;
                } else {
                    if permission_request {
                        turns.denied();
                        sync_delivery_turn(turns.approval_turn());
                    }
                    if method.is_some() {
                        handle_provider_message(input, &message, None).await?;
                    }
                }
                turns.observe(&message);
            }
            Event::InitialPrompt => {
                if let Some(text) = initial_prompt.take() {
                    turns.prompt(input, conversation, text).await?;
                }
            }
            Event::Command(command) => {
                if matches!(command, super::turn::Command::Interrupt(_)) {
                    sync_delivery_turn(None);
                }
                turns.command(input, conversation, command).await?;
            }
        }
        sync_delivery_turn(turns.approval_turn());
        // A flood of immediately-ready reads must still give the control
        // socket and provider-exit branch a chance to run.
        tokio::task::yield_now().await;
    }
}

async fn provider_frame(output: &mut (impl AsyncBufRead + Unpin)) -> Result<Value, CliError> {
    let message: Value = read_frame(output, FRAME_LIMIT).await.map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            provider_unavailable()
        } else {
            invalid_frame()
        }
    })?;
    check_provider_frame(&message)?;
    Ok(message)
}

fn check_provider_frame(message: &Value) -> Result<(), CliError> {
    if message["jsonrpc"] == "2.0" {
        Ok(())
    } else {
        Err(invalid_frame())
    }
}

/// `setup` is the policy while the session is still being negotiated: a
/// permission request there is rejected and audited here. After setup the
/// drain loop has already audited the decision.
async fn handle_provider_message(
    input: &mut (impl AsyncWrite + Unpin),
    message: &Value,
    setup: Option<&Policy>,
) -> Result<(), CliError> {
    let method = message["method"].as_str().ok_or_else(invalid_frame)?;
    let Some(id) = message.get("id") else {
        // Notifications are optional display data in this slice. Drain them
        // without retaining payloads or putting them on the terminal.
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
        .then(|| reject_once_option(&message["params"]["options"]))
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

fn reject_once_option(options: &Value) -> Option<&str> {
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
