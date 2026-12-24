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

/// Nothing reached the provider for `Busy`, `Unavailable` and `TargetChanged`.
/// NoProviderWork received a terminal response without work. Unconfirmed
/// may have written the prompt. Neither permits replay.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SendRefusal {
    Busy,
    LoginExpired,
    TargetChanged,
    Unavailable,
    NoProviderWork,
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    Idle,
    Busy,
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
    let Ok(runtime) = runtime() else {
        return Readiness::Unobservable;
    };
    let view = runtime.block_on(async {
        tokio::time::timeout(CONTROL_TIMEOUT * 4, readiness_async(context, record))
            .await
            .ok()
            .flatten()
    });
    match view {
        Some(View::Idle) => Readiness::Idle,
        Some(View::Active | View::Reserved) => Readiness::Busy,
        Some(View::Closed) | None => Readiness::Unobservable,
    }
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
    } = connect(context, record)
        .await
        .map_err(|error| match error {
            Unreachable::Unavailable => SendRefusal::Unavailable,
            Unreachable::TargetChanged => SendRefusal::TargetChanged,
        })?;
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
