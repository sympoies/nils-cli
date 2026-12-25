//! The client half of the bridge's `Clear` control operation, plus the shared
//! conversation cell the whole bridge reads (#4934).
//!
//! A clear starts a fresh ACP conversation on the live connection while the
//! managed session, pane and provider child stay. The CLI owns the record: it
//! persists the new binding after the bridge confirms the switch, so the
//! bridge never writes session records. Until that persistence lands, the
//! switched-but-unpersisted state is inert: the record still binds the old
//! conversation and every control validation reads it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{CliContext, CliError, SessionRecord};

use super::control::{CONTROL_LIMIT, Connection, Request, Response, Unreachable, connect};
use super::protocol;
use super::{CONTROL_TIMEOUT, is_ours, runtime_socket};

/// The additive `agy_clear_v1` capability: published by a launch whose bridge
/// installed the clear operation, keyed by the launch id like the shell one.
pub(super) const CAPABILITY: &str = "agy_clear_v1";

/// The conversation the bridge serves now. A clear replaces it while the
/// runtime, pane and provider child stay; every bridge surface reads the live
/// value, so control validation and published status never lag the switch.
#[derive(Clone, Debug)]
pub(super) struct Conversation(Arc<Mutex<String>>);

impl Conversation {
    pub(super) fn new(id: &str) -> Self {
        Self(Arc::new(Mutex::new(id.to_string())))
    }

    pub(super) fn get(&self) -> String {
        // A panicked holder cannot corrupt the id: it is the old or the new
        // conversation, both valid. Losing it would brick the bridge.
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(super) fn set(&self, id: &str) {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = id.to_string();
    }
}

/// Why the bridge did not start a fresh conversation. Busy, TargetChanged,
/// LoginExpired and Unavailable leave the recorded conversation bound;
/// Unconfirmed may have switched it before its answer was lost.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ClearRefusal {
    Busy,
    TargetChanged,
    LoginExpired,
    Unavailable,
    Unconfirmed,
}

/// The fresh conversation the bridge confirmed, with its negotiated model.
#[derive(Clone, Debug)]
pub(crate) struct Cleared {
    pub(crate) conversation_id: String,
    pub(crate) model: Option<String>,
}

/// The clear was submitted but no confirmation was received. The bridge may
/// have switched before the answer was lost, so the receipt outcome is
/// timed-out, never a safe refusal to replay.
pub(crate) fn unconfirmed(record: &SessionRecord) -> CliError {
    CliError::runtime(
        "agy-clear-unconfirmed",
        "the agy clear was submitted but no confirmation was received; inspect the session before retrying clear",
        Some(json!({"id": record.id})),
    )
}

pub(crate) fn supported(record: &SessionRecord) -> bool {
    is_ours(record)
        && super::control::Binding::from_record(record).is_ok_and(|binding| {
            crate::runtime_extra_string(record, CAPABILITY) == Some(binding.launch_id.as_str())
        })
        && runtime_socket(record).is_ok()
        && record.provider_resume.as_ref().is_some_and(|resume| {
            resume.provider == "agy"
                && resume.capture_method == "agy-acp-session-new"
                && protocol::valid_conversation_id(&resume.session_id)
        })
}

fn unavailable() -> CliError {
    CliError::runtime(
        "agy-clear-unavailable",
        "the agy bridge could not start a fresh conversation; the recorded conversation is unchanged; retry or inspect the session",
        None,
    )
}

fn record_error(code: &'static str, message: &'static str, record: &SessionRecord) -> CliError {
    CliError::runtime(code, message, Some(json!({"id": record.id})))
}

fn map_refusal(refusal: ClearRefusal, record: &SessionRecord) -> CliError {
    match refusal {
        // The bridge's live admission is authoritative; the CLI wait loop
        // retries this waitable refusal like the native paths.
        ClearRefusal::Busy => record_error(
            "conversation-session-not-idle",
            "conversation operation requires a verified idle session",
            record,
        ),
        ClearRefusal::TargetChanged => record_error(
            "conversation-state-changed",
            "provider conversation changed before admission; retry from current state",
            record,
        ),
        ClearRefusal::LoginExpired => protocol::login_expired(),
        ClearRefusal::Unavailable => unavailable(),
        ClearRefusal::Unconfirmed => unconfirmed(record),
    }
}

/// Ask the bridge to start a fresh conversation on the live connection. The
/// bridge re-checks admission authoritatively and confirms the switch before
/// answering; a refusal or a lost answer never rewrites the record here.
pub(crate) fn clear(
    context: &CliContext,
    record: &SessionRecord,
    wait: Duration,
) -> Result<Cleared, CliError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| super::control::unavailable())?;
    runtime.block_on(async {
        tokio::time::timeout(wait + CONTROL_TIMEOUT * 2, clear_async(context, record))
            .await
            // The bridge may have switched before its answer was lost.
            .map_err(|_| unconfirmed(record))?
    })
}

async fn clear_async(context: &CliContext, record: &SessionRecord) -> Result<Cleared, CliError> {
    let Connection {
        mut stream,
        binding,
        conversation_id,
    } = connect(context, record)
        .await
        .map_err(|error| match error {
            Unreachable::Unavailable => super::control::unavailable(),
            Unreachable::TargetChanged => record_error(
                "conversation-state-changed",
                "provider conversation changed before admission; retry from current state",
                record,
            ),
        })?;
    let request = Request::Clear {
        binding,
        conversation_id,
    };
    tokio::time::timeout(
        CONTROL_TIMEOUT,
        protocol::write_frame(stream.get_mut(), &request),
    )
    .await
    .map_err(|_| super::control::unavailable())?
    .map_err(|_| super::control::unavailable())?;
    // Once the request is written the bridge may switch conversations; its
    // own exchange is bounded well inside the caller's wait.
    let response: Response = protocol::read_frame(&mut stream, CONTROL_LIMIT)
        .await
        .map_err(|_| unconfirmed(record))?;
    match response {
        Response::Cleared {
            conversation_id,
            model,
        } if protocol::valid_conversation_id(&conversation_id) => Ok(Cleared {
            conversation_id,
            model,
        }),
        Response::Cleared { .. } => Err(super::control::invalid_binding()),
        Response::ClearRefused { refusal } => Err(map_refusal(refusal, record)),
        // The bridge answered a different operation: it is not this clear's.
        _ => Err(super::control::invalid_binding()),
    }
}
