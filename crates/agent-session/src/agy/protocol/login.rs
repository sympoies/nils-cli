//! An access-only login is renewed outside agy. The worker keeps the
//! credential it loaded at startup even after its file has been replaced.
use std::collections::BTreeSet;
use std::path::Path;

use jiff::Timestamp;
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncWrite};

use super::{
    Capture, ClearState, FrameReader, Policy, handle_provider_message, invalid_frame, load,
    provider_frame, provider_unavailable, write_close,
};
use crate::agy::turn::OPEN_TOOL_LIMIT;
use crate::agy::{account, config, old_worker::OldWorker};
use crate::{CliContext, CliError};

pub(in crate::agy) struct Login<'a> {
    pub(super) context: &'a CliContext,
    pub(super) home: &'a Path,
    cwd: &'a str,
    pub(super) model: Option<&'a str>,
    loaded: Timestamp,
    /// The agy front process, whose children include the worker.
    front: Option<libc::pid_t>,
    /// A closed worker that is not proved to have ended. Without its
    /// processes that proof stays impossible.
    old: Option<Option<OldWorker>>,
    // Late work or a cancelled read makes an automatic continuation unsafe.
    pub(super) replacement_blocked: bool,
}

/// Tool calls that a worker still reported while it was being closed.
pub(super) type LateTools = BTreeSet<String>;

pub(super) fn unsettled() -> CliError {
    CliError::unavailable(
        "agy-worker-unsettled",
        "the replaced agy worker is not proved to have ended",
        None,
    )
}

pub(in crate::agy) fn expired() -> CliError {
    CliError::unavailable(
        "agy-login-expired",
        "agy requires a renewed access-only login",
        None,
    )
}

fn usable(expiry: Timestamp) -> bool {
    // Leave time for setup and the provider's first authenticated request.
    expiry.as_second() > Timestamp::now().as_second() + 30
}

impl<'a> Login<'a> {
    pub(in crate::agy) fn at_launch(
        context: &'a CliContext,
        home: &'a Path,
        cwd: &'a str,
        model: Option<&'a str>,
        named: bool,
    ) -> Result<Option<Self>, CliError> {
        match account::access_expiry(home) {
            Some(loaded) if usable(loaded) => Ok(Some(Self {
                context,
                home,
                cwd,
                model,
                loaded,
                front: None,
                old: None,
                replacement_blocked: false,
            })),
            None if !named => Ok(None),
            _ => Err(expired()),
        }
    }

    pub(in crate::agy) fn served_by(mut self, front: libc::pid_t) -> Self {
        self.front = Some(front);
        self
    }

    pub(super) fn rebind(&mut self, front: libc::pid_t, expiry: Timestamp) {
        self.front = Some(front);
        self.loaded = expiry;
        self.old = None;
        self.replacement_blocked = false;
    }

    fn usable_expiry(&self) -> Option<Timestamp> {
        account::access_expiry(self.home).filter(|expiry| usable(*expiry))
    }

    pub(super) fn newer_expiry(&self) -> Option<Timestamp> {
        self.usable_expiry().filter(|expiry| *expiry > self.loaded)
    }

    /// Check the binding before external input. A replaced worker reports its
    /// late tool calls.
    pub(super) async fn prepare(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
        conversation: &str,
        policy: &Policy,
        capture: &Capture,
        clear_state: &mut ClearState,
    ) -> Result<Option<LateTools>, CliError> {
        let current = self.usable_expiry().ok_or_else(expired)?;
        if current == self.loaded {
            return Ok(None);
        }
        self.reload(
            self.front.and_then(OldWorker::capture),
            current,
            input,
            frames,
            conversation,
            policy,
            capture,
            clear_state,
        )
        .await
        .map(Some)
        .map_err(|(error, _)| error)
    }

    /// Load the worker that replaces one whose login expired while it still
    /// had work. The new login must be strictly newer: agy rejects one before
    /// its recorded expiry. A refusal leaves the caller's state for the next
    /// send. Returns the calls that the old worker reported while it was
    /// closed. `old_ended` must still prove its end.
    pub(super) async fn replace(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
        conversation: &str,
        policy: &Policy,
        capture: &Capture,
        clear_state: &mut ClearState,
    ) -> Result<LateTools, CliError> {
        // An earlier attempt can have loaded the new worker already.
        let newer = match self.old {
            Some(_) => None,
            None => Some(self.newer_expiry().ok_or_else(expired)?),
        };
        // The failed worker may be in the middle of a late update.
        if !frames.bytes.is_empty() {
            return Err(unsettled());
        }
        let Some(newer) = newer else {
            return Ok(LateTools::new());
        };
        let old = self
            .front
            .and_then(OldWorker::capture)
            .ok_or_else(unsettled)?;
        let late = self
            .exchange(
                newer,
                input,
                frames,
                conversation,
                policy,
                capture,
                clear_state,
            )
            .await?;
        self.old = Some(Some(old));
        Ok(late)
    }

    /// Wait for the proof that the replaced worker has ended.
    pub(super) async fn old_ended(&self) -> Result<(), CliError> {
        match &self.old {
            None => Ok(()),
            Some(Some(old)) if old.settled().await => Ok(()),
            Some(_) => Err(unsettled()),
        }
    }

    pub(super) fn forget_old(&mut self) {
        self.old = None;
    }

    /// Replace a worker that reported no open work. Late tool calls show that
    /// it still had some, so it must first be proved to have ended.
    /// On failure, recovery needs the pre-close capture even after front exit.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn reload(
        &mut self,
        old: Option<OldWorker>,
        current: Timestamp,
        input: &mut (impl AsyncWrite + Unpin),
        frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
        conversation: &str,
        policy: &Policy,
        capture: &Capture,
        clear_state: &mut ClearState,
    ) -> Result<LateTools, (CliError, Option<OldWorker>)> {
        let result = self
            .exchange(
                current,
                input,
                frames,
                conversation,
                policy,
                capture,
                clear_state,
            )
            .await;
        let late = match result {
            Ok(late) => late,
            Err(error) => return Err((error, old)),
        };
        if !late.is_empty() {
            self.old = Some(old);
        }
        Ok(late)
    }

    /// agy 1.6.2 --process-per-session runs session/load in a new worker
    /// after session/close. The ACP front process and its binding stay live.
    #[allow(clippy::too_many_arguments)]
    async fn exchange(
        &mut self,
        current: Timestamp,
        input: &mut (impl AsyncWrite + Unpin),
        frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
        conversation: &str,
        policy: &Policy,
        capture: &Capture,
        clear_state: &mut ClearState,
    ) -> Result<LateTools, CliError> {
        // A new worker can discover workspace customizations added by
        // earlier turns. Repeat launch admission before closing the old one.
        config::verify(self.context, Path::new(self.cwd), self.home)?;
        self.replacement_blocked = false;
        let late = tokio::time::timeout(crate::agy::RELOAD_TIMEOUT, async {
            // Only an abandoned clear can account for a partial frame here.
            // Finish it within the reload budget before closing the worker.
            if !frames.bytes.is_empty() {
                let message = frames.receive(None).await?.message;
                if !clear_state.abandons(&message, &[conversation]) {
                    return Err(invalid_frame());
                }
                clear_state.handle_late_answer(&message, &[conversation]);
            }
            let late = close(
                &mut self.replacement_blocked,
                input,
                &mut frames.output,
                conversation,
                policy,
                capture,
                clear_state,
            )
            .await?;
            load(
                input,
                &mut frames.output,
                policy,
                self.cwd,
                conversation,
                self.model,
                capture,
                clear_state,
            )
            .await?;
            Ok::<_, CliError>(late)
        })
        .await
        .map_err(|_| {
            // Cancellation can drop a temporary reader after it consumed
            // part of a frame. Later EOF on the outer reader proves nothing.
            self.replacement_blocked = true;
            provider_unavailable()
        })??;
        self.loaded = current;
        Ok(late)
    }
}

/// Close the worker. Until its response, tool updates are its own work. After
/// that, they are the history that session/load replays.
async fn close(
    late_work: &mut bool,
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    conversation: &str,
    policy: &Policy,
    capture: &Capture,
    clear_state: &mut ClearState,
) -> Result<LateTools, CliError> {
    const REQUEST: u64 = 6;
    write_close(input, REQUEST, conversation).await?;
    let mut late = LateTools::new();
    loop {
        let message = provider_frame(output).await?.message;
        if clear_state.abandons(&message, &[conversation]) {
            // The late frames of a refused clear are not this worker's.
            clear_state.handle_late_answer(&message, &[conversation]);
            continue;
        }
        if message.get("method").is_some() {
            late.extend(tool_update(&message, conversation)?);
            *late_work = !late.is_empty();
            if late.len() > OPEN_TOOL_LIMIT {
                return Err(invalid_frame());
            }
            handle_provider_message(input, &message, Some(policy), capture).await?;
        } else if message["id"].as_u64() == Some(REQUEST) && message["result"].is_object() {
            return Ok(late);
        } else {
            return Err(invalid_frame());
        }
    }
}

fn tool_update(message: &Value, conversation: &str) -> Result<Option<String>, CliError> {
    let params = &message["params"];
    let update = &params["update"];
    if message["method"] != "session/update"
        || !matches!(
            update["sessionUpdate"].as_str(),
            Some("tool_call" | "tool_call_update")
        )
    {
        return Ok(None);
    }
    update["toolCallId"]
        .as_str()
        .filter(|_| params["sessionId"].as_str() == Some(conversation))
        .map(|id| Some(id.to_string()))
        .ok_or_else(invalid_frame)
}
