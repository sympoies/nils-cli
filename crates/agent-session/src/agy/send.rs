//! Guarded standalone send for agy: the client half of the bridge's `Send`
//! and `Readiness` control operations.
//!
//! The bridge loop is the only writer of the ACP child. It opens a turn only
//! while idle, so two senders can never both reach the provider. A prompt is
//! confirmed by provider work attributable to its turn, never by the local
//! write alone.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{CliContext, CliError, SessionRecord};

use super::control::{
    CONTROL_LIMIT, Connection, Request, Response, SEND_WAIT_LIMIT, Unreachable, connect,
};
use super::turn::View;
use super::{CONTROL_TIMEOUT, protocol};

/// Longest JSON-encoded prompt text a send carries. Escaping can multiply the
/// raw size by six, so the encoded form is bounded, and it fits the control
/// frame together with the binding.
const TEXT_LIMIT: usize = 32 * 1024;

/// The reload limit, plus time to list the old worker's processes and to see
/// them end.
const READY_LIMIT: Duration = Duration::from_secs(10);

pub(crate) fn text_fits(text: &str) -> bool {
    serde_json::to_string(text).is_ok_and(|encoded| encoded.len() <= TEXT_LIMIT)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Confirmation {
    ProviderWork,
}

impl Confirmation {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ProviderWork => "provider_work",
        }
    }
}

/// Nothing reached the provider for `Busy`, `LoginExpired`,
/// `WorkerUnsettled`, `Unavailable` and `TargetChanged`.
/// NoProviderWork received a terminal response without work, QuotaExhausted
/// one that followed only a quota error. Unconfirmed may have written the
/// prompt. None of these permits replay.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SendRefusal {
    Busy,
    LoginExpired,
    WorkerUnsettled,
    TargetChanged,
    Unavailable,
    NoProviderWork,
    QuotaExhausted {
        /// Epoch seconds, when agy names a reset.
        resets_at: Option<i64>,
    },
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    Idle,
    Busy,
    /// Not idle. A send replaces the worker first, or is refused.
    NeedsWorker,
    Unobservable,
}

pub(crate) fn input_too_large() -> CliError {
    CliError::data(
        "agy-send-input-too-large",
        "agy prompt text exceeds the supported size",
        None,
    )
}

fn runtime() -> Result<tokio::runtime::Runtime, SendRefusal> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| SendRefusal::Unavailable)
}

/// What the bridge would admit now. The send itself re-checks inside the
/// bridge loop, so this only lets guarded admission refuse early.
pub(crate) fn readiness(context: &CliContext, record: &SessionRecord) -> Readiness {
    match view(context, record) {
        Some(View::Idle) => Readiness::Idle,
        Some(View::Active | View::Reserved) => Readiness::Busy,
        Some(View::NeedsWorker) => Readiness::NeedsWorker,
        Some(View::Closed) | None => Readiness::Unobservable,
    }
}

pub(super) fn view(context: &CliContext, record: &SessionRecord) -> Option<View> {
    runtime().ok()?.block_on(async {
        tokio::time::timeout(CONTROL_TIMEOUT * 4, readiness_async(context, record))
            .await
            .ok()
            .flatten()
    })
}

async fn readiness_async(context: &CliContext, record: &SessionRecord) -> Option<View> {
    let Connection {
        mut stream,
        binding,
        conversation_id,
    } = connect(context, record).await.ok()?;
    protocol::write_frame(
        stream.get_mut(),
        &Request::Readiness {
            binding,
            conversation_id,
        },
    )
    .await
    .ok()?;
    match protocol::read_frame(&mut stream, CONTROL_LIMIT)
        .await
        .ok()?
    {
        Response::Readiness { view } => Some(view),
        _ => None,
    }
}

/// Let the bridge reload for a changed login. Every refusal wrote no prompt.
pub(crate) fn ready_worker(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), SendRefusal> {
    runtime()?.block_on(async {
        tokio::time::timeout(READY_LIMIT, ready_worker_async(context, record))
            .await
            .unwrap_or(Err(SendRefusal::WorkerUnsettled))
    })
}

async fn ready_worker_async(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), SendRefusal> {
    let Connection {
        mut stream,
        binding,
        conversation_id,
    } = connect(context, record).await.map_err(unreachable)?;
    let request = Request::ReadyWorker {
        binding,
        conversation_id,
    };
    protocol::write_frame(stream.get_mut(), &request)
        .await
        .map_err(|_| SendRefusal::Unavailable)?;
    match protocol::read_frame(&mut stream, CONTROL_LIMIT)
        .await
        .map_err(|_| SendRefusal::Unavailable)?
    {
        Response::Readiness { view: View::Idle } => Ok(()),
        Response::SendRefused { refusal } => Err(refusal),
        _ => Err(SendRefusal::TargetChanged),
    }
}

fn unreachable(error: Unreachable) -> SendRefusal {
    match error {
        Unreachable::Unavailable => SendRefusal::Unavailable,
        Unreachable::TargetChanged => SendRefusal::TargetChanged,
    }
}

/// Dispatch one prompt through the bridge, waiting up to `wait` for provider
/// evidence of it.
pub(crate) fn dispatch(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
    wait: Duration,
) -> Result<Confirmation, SendRefusal> {
    if !text_fits(text) {
        return Err(SendRefusal::Unavailable);
    }
    let wait = wait.min(SEND_WAIT_LIMIT);
    runtime()?.block_on(dispatch_async(context, record, text, wait))
}

async fn dispatch_async(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
    wait: Duration,
) -> Result<Confirmation, SendRefusal> {
    let Connection {
        mut stream,
        binding,
        conversation_id,
    } = connect(context, record).await.map_err(unreachable)?;
    let request = Request::Send {
        binding,
        conversation_id,
        text: text.to_string(),
        wait_ms: u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
    };
    tokio::time::timeout(
        CONTROL_TIMEOUT,
        protocol::write_frame(stream.get_mut(), &request),
    )
    .await
    .map_err(|_| SendRefusal::Unavailable)?
    .map_err(|_| SendRefusal::Unavailable)?;
    // Once the request is written the bridge may have written the prompt.
    let response: Response = tokio::time::timeout(
        wait + CONTROL_TIMEOUT * 2,
        protocol::read_frame(&mut stream, CONTROL_LIMIT),
    )
    .await
    .map_err(|_| SendRefusal::Unconfirmed)?
    .map_err(|_| SendRefusal::Unconfirmed)?;
    match response {
        Response::Sent { confirmation } => Ok(confirmation),
        Response::SendRefused { refusal } => Err(refusal),
        _ => Err(SendRefusal::TargetChanged),
    }
}
