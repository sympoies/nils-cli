//! At-most-once prompt attempts. An unfinished durable claim is never replayed.
use super::*;
use std::collections::HashMap;
use std::sync::Mutex;

mod agy_shell;
mod bridge;
mod client_message;
pub(super) mod codex_shell;
pub(in crate::serve) mod draft_clear;
pub(crate) mod evidence;
pub(in crate::serve) mod idle_boundary;
#[cfg(test)]
mod idle_failure_tests;
pub(in crate::serve) mod observation_pace;
pub(crate) mod owner_commands;
mod reconcile;
pub(super) use reconcile::wait_for_shell_input;
pub(crate) mod reply_delivery;
pub(in crate::serve) mod settle;
pub(super) mod shell;
mod store;
mod terminal;
pub(super) use terminal::direct_failure;
pub(in crate::serve) mod waiting;

pub(crate) fn history_bindings(
    state_dir: &std::path::Path,
) -> HashMap<String, HashMap<String, crate::provider_history::PromptRequestBinding>> {
    store::history_bindings(state_dir)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubmitBody {
    #[serde(default)]
    telegram_message_id: structured_prompt::ConsoleOrigin,
    text: String,
    expected_session_incarnation: String,
    request_id: Option<String>,
    #[serde(default)]
    require_idle: bool,
    #[serde(default)]
    require_unblocked: bool,
    #[serde(default, deserialize_with = "present_boundary")]
    expected_idle_ready_boundary: Option<Value>,
}

fn present_boundary<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

impl SubmitBody {
    fn boundary(&self) -> Option<&str> {
        self.expected_idle_ready_boundary
            .as_ref()
            .and_then(Value::as_str)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LookupQuery {
    expected_session_incarnation: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Submitted,
    CommandDispatched,
    Refused,
    Unknown,
    /// Non-terminal: the prompt waits unpasted for Claude compaction to end.
    Pending,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ConfirmationDiagnostic {
    AcceptanceUnobservable,
    NativeInputUnconfirmed,
}

/// What proved a delivery; absent on refused, unknown and pending receipts.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum DeliveryProof {
    /// Codex native input acknowledged by the app server.
    NativeAck,
    /// agy bridge acknowledged one ACP `session/prompt`.
    BridgeAck,
    /// Claude's `UserPromptSubmit` hook produced a new turn.
    HookTurn,
    /// Claude showed the prompt queued behind a running turn.
    QueueSighting,
    /// Provider history gained the matching user turn.
    TranscriptMatch,
}

impl DeliveryProof {
    /// Proof of a guarded send; a terminal-composer submit has no named proof.
    pub(super) fn of_send(sent: &crate::send::SendResult) -> Option<Self> {
        match sent.native.as_ref().map(|native| native.transport) {
            Some("codex_app_server") => Some(Self::NativeAck),
            Some("agy_acp" | "claude_stream_json") => Some(Self::BridgeAck),
            _ if sent
                .submission
                .is_some_and(|s| s.outcome == crate::send_submit::SubmitOutcome::Queued) =>
            {
                Some(Self::QueueSighting)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum DeliveryKind {
    IdleBoundary,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Receipt {
    request_id: String,
    session_id: String,
    session_incarnation: String,
    outcome: Outcome,
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_kind: Option<DeliveryKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_proof: Option<DeliveryProof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    composer_cleanup: Option<terminal::ComposerCleanup>,
    /// Which composer observation failed, even when the paste may remain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observation: Option<crate::send_submit::Unobserved>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_idle_reason: Option<codex_app_server::guarded::IdleReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmation_diagnostic: Option<ConfirmationDiagnostic>,
    /// The prompt reached the provider, but its turn ended without work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_failure: Option<bridge::ProviderFailure>,
}

impl Receipt {
    pub(super) fn unknown(session_id: String, incarnation: String, request_id: String) -> Self {
        Self {
            request_id,
            session_id,
            session_incarnation: incarnation,
            outcome: Outcome::Unknown,
            code: Some("structured-prompt-outcome-unknown".into()),
            delivery_kind: None,
            delivery_proof: None,
            composer_cleanup: None,
            observation: None,
            native_idle_reason: None,
            confirmation_diagnostic: Some(ConfirmationDiagnostic::AcceptanceUnobservable),
            provider_failure: None,
        }
    }

    /// Nothing can change this receipt any more.
    fn is_final(&self) -> bool {
        self.provider_failure.is_some()
            || !matches!(self.outcome, Outcome::Unknown | Outcome::Pending)
    }

    fn without_work(mut self, failure: bridge::ProviderFailure) -> Self {
        self.confirmation_diagnostic = None;
        self.provider_failure = Some(failure);
        self
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct ResultRecord {
    receipt: Receipt,
    status: u16,
    #[serde(default)]
    queued: bool,
    // Private provider evidence used to join the accepted request to history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_session_id: Option<String>,
    // Private storage only: this record is never returned as an API envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_confirmation: Option<reconcile::NativeProof>,
    // Private storage only: what an unknown agy delivery is judged against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agy_baseline: Option<reconcile::AgyBaseline>,
}

impl ResultRecord {
    fn pending(receipt: Receipt) -> Self {
        Self {
            receipt: Receipt {
                outcome: Outcome::Pending,
                code: None,
                confirmation_diagnostic: None,
                ..receipt
            },
            status: 202,
            queued: false,
            history_turn_id: None,
            history_session_id: None,
            native_confirmation: None,
            agy_baseline: None,
        }
    }

    fn unknown(receipt: Receipt) -> Self {
        Self {
            receipt,
            status: 500,
            queued: false,
            history_turn_id: None,
            history_session_id: None,
            native_confirmation: None,
            agy_baseline: None,
        }
    }

    fn response(&self, machine: &str) -> Response {
        if self.receipt.outcome == Outcome::Pending {
            let body = json!({"schema_version":serve_schema(), "ok":true,
                "data":{"machine":machine, "submitted":false, "pending":true,
                    "session_incarnation":self.receipt.session_incarnation,
                    "receipt":self.receipt}});
            return (StatusCode::ACCEPTED, Json(body)).into_response();
        }
        if matches!(
            self.receipt.outcome,
            Outcome::Submitted | Outcome::CommandDispatched
        ) {
            let mut data = json!({"machine":machine, "submitted":true,
                "session_incarnation":self.receipt.session_incarnation, "receipt":self.receipt});
            if self.receipt.outcome == Outcome::CommandDispatched {
                data["submitted"] = json!(false);
                data["command_dispatched"] = json!(true);
            }
            if self.queued {
                data["queued"] = json!(true);
            }
            envelope_ok(data)
        } else {
            let mut body = json!({"schema_version":serve_schema(), "ok":false,
                "error":{"code":self.receipt.code,
                    "message":if self.receipt.outcome == Outcome::Refused {
                        "prompt attempt was refused before delivery"
                    } else { "structured prompt submission outcome is unknown" },
                    "details":{"receipt":self.receipt}}});
            if let Some(message) = self
                .receipt
                .code
                .as_deref()
                .and_then(codex_app_server::prompt_submit::image_input::refusal_message)
            {
                body["error"]["message"] = json!(message);
            }
            if let Some(reason) = self.receipt.native_idle_reason {
                body["error"]["hint"] = json!(reason.hint());
            }
            (
                StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                Json(body),
            )
                .into_response()
        }
    }
}

pub(super) fn valid_incarnation(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128
}

fn valid_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(super) async fn submit(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath(id): AxPath<String>,
    body: Result<Json<SubmitBody>, JsonRejection>,
) -> Response {
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    let Ok(Json(body)) = body else {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-json-body",
            "request body must contain text, expected_session_incarnation and optional request_id, require_idle, require_unblocked, expected_idle_ready_boundary and telegram_message_id",
        );
    };
    if let Err(error) = body.telegram_message_id.get() {
        return envelope_err(error);
    }
    if !valid_incarnation(&body.expected_session_incarnation) {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-session-incarnation",
            "expected_session_incarnation must be a nonblank identifier of at most 128 bytes",
        );
    }
    if body
        .request_id
        .as_deref()
        .is_some_and(|id| !valid_request_id(id))
    {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-request-id",
            "request_id must contain 1 to 128 ASCII letters, digits, dots, hyphens or underscores",
        );
    }
    if body.expected_idle_ready_boundary.is_some()
        && (!body.require_idle
            || body.request_id.is_none()
            || !body.boundary().is_some_and(reply_delivery::valid_token))
    {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-idle-ready-boundary",
            "expected_idle_ready_boundary must be a valid token with request_id and require_idle set",
        );
    }
    let Some(request_id) = body.request_id.clone() else {
        return dispatch(state, id, body).await;
    };
    let mut payload = store::Payload::new(&body.text, body.require_idle, body.boundary());
    payload.require_unblocked = body.require_unblocked;
    submit_keyed(
        state,
        id,
        body.expected_session_incarnation.clone(),
        request_id,
        payload,
        Operation::Prompt(body),
    )
    .await
}

enum Operation {
    Prompt(SubmitBody),
    Shell(String),
}

async fn submit_keyed(
    state: Arc<ServeState>,
    id: String,
    incarnation: String,
    request_id: String,
    mut payload: store::Payload,
    operation: Operation,
) -> Response {
    let context = state.context.clone();
    let delivery_kind = payload.delivery_kind();
    let command = match &operation {
        Operation::Prompt(body) => owner_commands::parse(&body.text),
        Operation::Shell(_) => None,
    };
    let claimed = tokio::task::spawn_blocking(move || {
        // Resolve aliases before deriving the key. Do not fence against the current
        // runtime here: replay/lookup must work after runtime replacement.
        let record = load_session_record(&context, &id)?;
        if record.agent == "claude" {
            payload.claude_command =
                command.map(|command| crate::send_guard::key::input_digest(command.text()));
        }
        let receipt = Receipt::unknown(record.id, incarnation, request_id);
        store::claim(&context, receipt, &payload)
    })
    .await;
    let claim = match claimed {
        Ok(Ok(store::ClaimResult::Existing(result))) => {
            let was_bound = result.history_turn_id.is_some();
            let result = reconcile::attempt(&state.context, result).await;
            if !was_bound && result.history_turn_id.is_some() {
                state.history_catalog.invalidate();
            }
            return result.response(&state.machine);
        }
        Ok(Ok(store::ClaimResult::New(claim))) => claim,
        Ok(Err(error)) if error.code() == "request-id-conflict" => {
            return status_json(
                StatusCode::CONFLICT,
                error.code(),
                "request_id was already used with another payload",
            );
        }
        Ok(Err(error)) => return envelope_err(error),
        Err(_) => return join_err(),
    };
    let receipt = claim.receipt.clone();
    let Some(slot) = waiting::acquire(&receipt.session_id) else {
        let result = waiting::saturated(receipt);
        let persisted = result.clone();
        return match tokio::task::spawn_blocking(move || store::finish(claim, &persisted)).await {
            Ok(Ok(published)) => published.response(&state.machine),
            // Never acknowledge a terminal result that lookup cannot recover.
            _ => ResultRecord::unknown(result.receipt).response(&state.machine),
        };
    };
    // The attempt outlives the request: a client that disconnects mid-wait
    // cannot leave a claim without a terminal result.
    match operation {
        Operation::Prompt(body) => {
            tokio::spawn(run_claimed(state, claim, body, delivery_kind, slot))
                .await
                .unwrap_or_else(|_| join_err())
        }
        Operation::Shell(text) => shell::start(state, claim, text, slot).await,
    }
}

async fn run_claimed(
    state: Arc<ServeState>,
    claim: store::Claim,
    body: SubmitBody,
    delivery_kind: Option<DeliveryKind>,
    _slot: waiting::Slot,
) -> Response {
    let receipt = claim.receipt.clone();
    let attempt = waiting::AttemptGuard::new(&state.context, receipt.clone());
    let proof = Arc::new(Mutex::new(None));
    let agy_baseline = {
        let (context, receipt) = (state.context.clone(), receipt.clone());
        tokio::task::spawn_blocking(move || reconcile::AgyBaseline::capture(&context, &receipt))
            .await
            .ok()
            .flatten()
    };
    let response = dispatch_observing(
        state.clone(),
        receipt.session_id.clone(),
        body,
        Some(proof.clone()),
    )
    .await;
    let mut result = classify(response, receipt).await;
    if result.receipt.outcome == Outcome::Submitted {
        result.receipt.delivery_kind = delivery_kind;
    }
    if result.receipt.outcome == Outcome::Unknown {
        result.agy_baseline = agy_baseline;
        result.native_confirmation = proof.lock().ok().and_then(|mut proof| proof.take());
        if result.native_confirmation.is_some() {
            result.receipt.confirmation_diagnostic =
                Some(ConfirmationDiagnostic::NativeInputUnconfirmed);
        }
    }
    publish(state, claim, result, attempt).await
}

async fn publish(
    state: Arc<ServeState>,
    claim: store::Claim,
    result: ResultRecord,
    mut attempt: waiting::AttemptGuard,
) -> Response {
    let persisted = result.clone();
    let context = state.context.clone();
    let published = tokio::task::spawn_blocking(move || {
        // Check once after terminal observation, without a new acknowledgement
        // wait or blocking on another sender. Terminal UI outcomes take priority.
        if claim.claude_command
            && persisted.receipt.outcome == Outcome::Unknown
            && let Some(evidence) = evidence::Claude::load(&context, &persisted.receipt)
        {
            let result =
                reconcile::confirm_by_transcript(&context, persisted, evidence, Duration::ZERO);
            return store::finish(claim, &result);
        }
        store::finish(claim, &persisted)
    })
    .await;
    match published {
        Ok(Ok(published)) => {
            attempt.published();
            if published.history_turn_id.is_some() {
                state.history_catalog.invalidate();
            }
            published.response(&state.machine)
        }
        // The claim stays consumed even when publishing a result fails. Never
        // acknowledge a terminal result that lookup cannot durably recover.
        _ => ResultRecord::unknown(Receipt {
            outcome: Outcome::Unknown,
            code: Some("structured-prompt-outcome-unknown".into()),
            delivery_kind: None,
            delivery_proof: None,
            confirmation_diagnostic: Some(ConfirmationDiagnostic::AcceptanceUnobservable),
            provider_failure: None,
            ..result.receipt
        })
        .response(&state.machine),
    }
}

pub(super) async fn lookup(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    AxPath((id, request_id)): AxPath<(String, String)>,
    query: Result<Query<LookupQuery>, QueryRejection>,
) -> Response {
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    let Ok(Query(query)) = query else {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-query",
            "expected_session_incarnation is required",
        );
    };
    if !valid_incarnation(&query.expected_session_incarnation) || !valid_request_id(&request_id) {
        return status_json(
            StatusCode::BAD_REQUEST,
            "invalid-receipt-key",
            "invalid receipt key",
        );
    }
    let context = state.context.clone();
    match tokio::task::spawn_blocking(move || {
        let record = load_session_record(&context, &id)?;
        let receipt = Receipt::unknown(record.id, query.expected_session_incarnation, request_id);
        store::lookup(&context, &receipt)
    })
    .await
    {
        Ok(Ok(Some(result))) => {
            let was_bound = result.history_turn_id.is_some();
            let result = reconcile::attempt(&state.context, result).await;
            if !was_bound && result.history_turn_id.is_some() {
                state.history_catalog.invalidate();
            }
            envelope_ok(json!({"machine":state.machine,"receipt":result.receipt}))
        }
        Ok(Ok(None)) => status_json(
            StatusCode::NOT_FOUND,
            "prompt-receipt-not-found",
            "no receipt exists for this key",
        ),
        Ok(Err(error)) => envelope_err(error),
        Err(_) => join_err(),
    }
}

async fn dispatch(state: Arc<ServeState>, id: String, body: SubmitBody) -> Response {
    dispatch_observing(state, id, body, None).await
}

async fn dispatch_observing(
    state: Arc<ServeState>,
    id: String,
    mut body: SubmitBody,
    proof: Option<Arc<Mutex<Option<reconcile::NativeProof>>>>,
) -> Response {
    // Only this bearer-authenticated conversation entry creates owner origin.
    // Force terminal guards even when the client normally sends busy replies.
    let expected_idle_ready_boundary = body.boundary().map(str::to_owned);
    let owner_command = owner_commands::parse(&body.text);
    if expected_idle_ready_boundary.is_some() && owner_command.is_some() {
        return status_json(
            StatusCode::CONFLICT,
            "idle-boundary-command-unsupported",
            "an idle-ready boundary admits literal prompt text only",
        );
    }
    if let Some(command) = &owner_command {
        body.text = command.text().to_owned();
        body.require_idle = true;
    }
    // agy has no unkeyed structured route: only a claimed keyed attempt (which
    // carries `proof`) reaches the guarded bridge send.
    let runtime = structured_session(&state, &id).await;
    if runtime.is_some() {
        body.require_idle = true;
        if proof.is_none() || expected_idle_ready_boundary.is_some() || owner_command.is_some() {
            return status_json(
                StatusCode::CONFLICT,
                "structured-prompt-unsupported",
                "this session does not provide structured prompt submission",
            );
        }
    }
    let origin = match body.telegram_message_id.get() {
        Ok(origin) => origin,
        Err(error) => return envelope_err(error),
    };
    if !body.require_idle {
        return structured_prompt::submit_structured_prompt_handler(
            state,
            id,
            body.text,
            StructuredPromptGuards {
                expected_session_incarnation: Some(&body.expected_session_incarnation),
                request_id: body.request_id.as_deref(),
                require_unblocked: body.require_unblocked,
                ..Default::default()
            },
            origin,
            true,
        )
        .await;
    }
    // Match the structured route's input validation before entering the CLI
    // guard (which also supports non-prompt terminal input).
    if body.text.trim().is_empty() {
        return status_json(
            StatusCode::BAD_REQUEST,
            "empty-prompt",
            "structured prompt text must not be blank",
        );
    }
    if body.text.len() > MAX_PROVIDER_PROMPT_BYTES {
        return status_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "prompt-too-large",
            "structured prompt exceeds the maximum supported size",
        );
    }
    if structured_prompt_has_unsafe_control(&body.text) {
        return status_json(
            StatusCode::BAD_REQUEST,
            "unsafe-prompt-control",
            "structured prompt contains an unsupported control character",
        );
    }
    let record = match load_structured_prompt_record_locked(
        &state,
        &id,
        Some(&body.expected_session_incarnation),
    )
    .await
    {
        Ok(record) => record,
        Err(response) => return response,
    };
    if runtime.is_some_and(|runtime| !runtime.text_fits(&body.text)) {
        return status_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "prompt-too-large",
            "structured prompt exceeds the maximum supported size",
        );
    }
    if !crate::claude_structured_prompt_supported(&record)
        && !codex_app_server::runtime_is_supported(&record)
        && runtime.is_none()
    {
        return status_json(
            StatusCode::CONFLICT,
            "structured-prompt-unsupported",
            "this session does not provide structured prompt submission",
        );
    }
    let fingerprint =
        store::Payload::new(&body.text, true, expected_idle_ready_boundary.as_deref()).fingerprint;
    let history_session_id = record
        .provider_resume
        .as_ref()
        .filter(|resume| resume.provider == "codex")
        .map(|resume| resume.session_id.clone());
    // Only a claimed request has a durable identity to derive the id from, and
    // only a record whose full identity is known can be fenced on later.
    let client_message_id = proof
        .as_ref()
        .and(body.request_id.as_deref())
        .and_then(|request_id| {
            reconcile::identity(&record).map(|identity| client_message::id(&identity, request_id))
        });
    let receipt_key = proof.as_ref().and(body.request_id.as_deref());
    let mut args = crate::send::unguarded_args(
        record.id.clone(),
        Some(body.text),
        vec![SpecialKey::Enter],
        false,
        state.tmux_bin.clone(),
    );
    args.origin = Some(origin);
    args.guards = crate::send_guard::GuardArgs {
        expect_runtime: Some(body.expected_session_incarnation.clone()),
        expect_provider_session: owner_command.as_ref().and_then(|_| {
            record
                .provider_resume
                .as_ref()
                .map(|resume| resume.session_id.clone())
        }),
        require_idle: true,
        require_empty_composer: true,
        claude_structured_prompt: record.agent == "claude"
            && !crate::claude_structured::is_ours(&record)
            && owner_command.is_none(),
        receipt_request_id: receipt_key.map(str::to_owned),
        client_message_id,
        expected_idle_ready_boundary,
        ..Default::default()
    };
    let context = state.context.clone();
    let observed_proof = proof.clone();
    let cache = state.tmux_cache.clone();
    let tmux = state.tmux_bin.clone();
    let dispatch_record = record.clone();
    match tokio::task::spawn_blocking(move || {
        tmux_cache::admit(&tmux, &dispatch_record)?;
        let _mutation = tmux_cache::Mutation(cache);
        #[cfg(test)]
        let _budget = crate::send::test_budget::Scope::for_fixture(&context.state_dir);
        crate::send::send_owner_prompt_observing(
            &context,
            args,
            owner_command,
            &mut |record, turn| {
                if let Some(proof) = &observed_proof
                    && let Ok(mut proof) = proof.lock()
                {
                    *proof = reconcile::NativeProof::new(record, turn, &fingerprint);
                }
            },
        )
    })
    .await
    {
        Ok(Ok(mut sent)) if sent.claude_ack.is_some() => {
            structured_prompt::finish_claude_ack(
                &state,
                &record,
                sent.claude_ack
                    .take()
                    .expect("Claude acknowledgement baseline"),
                CLAUDE_STRUCTURED_PROMPT_ACK_WAIT,
                StatusCode::CONFLICT,
                receipt_key,
            )
            .await
        }
        Ok(Ok(sent)) if sent.command_dispatched => envelope_ok(json!({
            "machine":state.machine, "submitted":false, "command_dispatched":true,
            "session_incarnation":body.expected_session_incarnation
        })),
        Ok(Ok(sent))
            if sent.submission.is_some_and(|s| {
                matches!(
                    s.outcome,
                    crate::send_submit::SubmitOutcome::Submitted
                        | crate::send_submit::SubmitOutcome::Queued
                )
            }) =>
        {
            let mut data = json!({"machine":state.machine,"submitted":true,
                "session_incarnation":body.expected_session_incarnation,
                "delivery_proof":DeliveryProof::of_send(&sent)});
            if let Some(history_turn_id) = proof
                .as_ref()
                .and_then(|proof| proof.lock().ok())
                .and_then(|proof| proof.as_ref().map(|proof| proof.turn_id.clone()))
            {
                data["history_turn_id"] = json!(history_turn_id);
                if let Some(history_session_id) = history_session_id {
                    data["history_session_id"] = json!(history_session_id);
                }
            }
            if sent
                .submission
                .is_some_and(|s| s.outcome == crate::send_submit::SubmitOutcome::Queued)
            {
                data["queued"] = json!(true);
            }
            envelope_ok(data)
        }
        Ok(Err(error)) => {
            let details = error.details();
            // These CLI codes are emitted only before paste/native dispatch.
            // A guard failure at submit can already have pasted text, so it
            // must never become a safe busy refusal.
            let before_delivery = details.is_some_and(|d| {
                d["stage"] == "admission" && d["pasted"] == false && d["submitted"] == false
            });
            if before_delivery
                && matches!(
                    error.code(),
                    "send-session-not-idle"
                        | "send-provider-event-pending"
                        | "send-composer-not-empty"
                )
            {
                status_json(
                    StatusCode::CONFLICT,
                    "busy",
                    "session is busy or its composer contains a draft",
                )
            } else {
                terminal::failure(error)
            }
        }
        Ok(Ok(_)) | Err(_) => status_json(
            StatusCode::CONFLICT,
            "structured-prompt-outcome-unknown",
            "structured prompt submission outcome is unknown",
        ),
    }
}

async fn structured_session(
    state: &ServeState,
    id: &str,
) -> Option<crate::structured_runtime::Runtime> {
    let (context, id) = (state.context.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        load_session_record(&context, &id)
            .ok()
            .as_ref()
            .and_then(crate::structured_runtime::for_record)
    })
    .await
    .ok()
    .flatten()
}

async fn classify(response: Response, mut receipt: Receipt) -> ResultRecord {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await;
    let body: Value = bytes
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    if status.is_success() && body["data"]["command_dispatched"] == true {
        receipt.outcome = Outcome::CommandDispatched;
        receipt.code = None;
        receipt.confirmation_diagnostic = None;
        return ResultRecord {
            receipt,
            status: status.as_u16(),
            queued: false,
            history_turn_id: None,
            history_session_id: None,
            native_confirmation: None,
            agy_baseline: None,
        };
    }
    if status.is_success() && body["data"]["submitted"] == true {
        receipt.outcome = Outcome::Submitted;
        receipt.code = None;
        receipt.confirmation_diagnostic = None;
        receipt.delivery_proof =
            serde_json::from_value(body["data"]["delivery_proof"].clone()).ok();
        let history_turn_id = body["data"]["history_turn_id"]
            .as_str()
            .filter(|id| !id.trim().is_empty() && id.len() <= 256)
            .map(str::to_string);
        let history_session_id = body["data"]["history_session_id"]
            .as_str()
            .filter(|id| {
                !id.trim().is_empty()
                    && id.len() <= 256
                    && !id.contains(['/', '\\'])
                    && !id.contains("://")
            })
            .map(str::to_string);
        let (history_turn_id, history_session_id) =
            if history_turn_id.is_some() && history_session_id.is_some() {
                (history_turn_id, history_session_id)
            } else {
                (None, None)
            };
        return ResultRecord {
            receipt,
            status: status.as_u16(),
            queued: body["data"]["queued"] == true,
            history_turn_id,
            history_session_id,
            native_confirmation: None,
            agy_baseline: None,
        };
    }
    let code = body["error"]["code"].as_str().unwrap_or("");
    let details = &body["error"]["details"];
    receipt.composer_cleanup = terminal::ComposerCleanup::from_details(details);
    receipt.observation = serde_json::from_value(details["observation"].clone()).ok();
    // Ids and codes only: this is the one record of why a send ended unresolved.
    eprintln!(
        "prompt-receipt request={} status={} code={}",
        receipt.request_id,
        status.as_u16(),
        if code.is_empty() { "-" } else { code }
    );
    if terminal::refusal(code, details) {
        receipt.outcome = Outcome::Refused;
        receipt.code = Some(code.to_string());
        if code == "send-idle-unobservable" {
            receipt.native_idle_reason =
                serde_json::from_value(details["native_idle_reason"].clone()).ok();
        }
        receipt.confirmation_diagnostic = None;
        ResultRecord {
            receipt,
            status: status.as_u16(),
            queued: false,
            history_turn_id: None,
            history_session_id: None,
            native_confirmation: None,
            agy_baseline: None,
        }
    } else {
        if let Ok(failure) = serde_json::from_value(details["provider_failure"].clone()) {
            receipt = receipt.without_work(failure);
        }
        let mut result = ResultRecord::unknown(receipt);
        if status == StatusCode::CONFLICT {
            result.status = status.as_u16();
        }
        result
    }
}

/// Reuse the full identity and keyed correlation owner on both native routes.
pub(crate) fn client_message_id(record: &SessionRecord, request_id: &str) -> Option<String> {
    reconcile::identity(record).map(|identity| client_message::id(&identity, request_id))
}
pub(crate) fn native_identity(record: &SessionRecord) -> Option<String> {
    reconcile::identity(record)
}
