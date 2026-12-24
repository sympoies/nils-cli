//! An access-only login is renewed outside agy. The worker keeps the
//! credential it loaded at startup even after its file has been replaced.
use std::path::Path;

use jiff::Timestamp;
use serde_json::json;
use tokio::io::{AsyncBufRead, AsyncWrite};

use super::{Capture, FrameReader, Policy, load, provider_unavailable, request};
use crate::agy::{account, config, old_worker::OldWorker};
use crate::{CliContext, CliError};

pub(in crate::agy) struct Login<'a> {
    context: &'a CliContext,
    home: &'a Path,
    cwd: &'a str,
    model: Option<&'a str>,
    loaded: Timestamp,
    /// The agy front process, whose children include the worker.
    front: Option<libc::pid_t>,
    /// A closed worker that is not proved to have ended.
    old: Option<OldWorker>,
}

fn unsettled() -> CliError {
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
            })),
            None if !named => Ok(None),
            _ => Err(expired()),
        }
    }

    pub(in crate::agy) fn served_by(mut self, front: libc::pid_t) -> Self {
        self.front = Some(front);
        self
    }

    fn usable_expiry(&self) -> Option<Timestamp> {
        account::access_expiry(self.home).filter(|expiry| usable(*expiry))
    }

    pub(super) fn newer_expiry(&self) -> Option<Timestamp> {
        self.usable_expiry().filter(|expiry| *expiry > self.loaded)
    }

    /// Check the binding before external input and report a worker replacement.
    pub(super) async fn prepare(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
        conversation: &str,
        policy: &Policy,
        capture: &Capture,
    ) -> Result<bool, CliError> {
        let current = self.usable_expiry().ok_or_else(expired)?;
        if current == self.loaded {
            return Ok(false);
        }
        self.reload(current, input, frames, conversation, policy, capture)
            .await?;
        Ok(true)
    }

    /// Replace a worker whose login expired while it still had work. The new
    /// login must be strictly newer: agy rejects one before its recorded
    /// expiry. A refusal leaves the caller's state for the next send.
    pub(super) async fn replace(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
        conversation: &str,
        policy: &Policy,
        capture: &Capture,
    ) -> Result<(), CliError> {
        // An earlier attempt can have loaded the new worker already.
        let newer = match self.old {
            Some(_) => None,
            None => Some(self.newer_expiry().ok_or_else(expired)?),
        };
        // The failed worker may be in the middle of a late update.
        if !frames.bytes.is_empty() {
            return Err(unsettled());
        }
        if let Some(newer) = newer {
            let old = self
                .front
                .and_then(OldWorker::capture)
                .ok_or_else(unsettled)?;
            self.reload(newer, input, frames, conversation, policy, capture)
                .await?;
            self.old = Some(old);
        }
        if let Some(old) = &self.old
            && !old.settled().await
        {
            return Err(unsettled());
        }
        self.old = None;
        Ok(())
    }

    /// agy 1.6.2 --process-per-session runs session/load in a new worker
    /// after session/close. The ACP front process and its binding stay live.
    pub(super) async fn reload(
        &mut self,
        current: Timestamp,
        input: &mut (impl AsyncWrite + Unpin),
        frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
        conversation: &str,
        policy: &Policy,
        capture: &Capture,
    ) -> Result<(), CliError> {
        // A new worker can discover workspace customizations added by
        // earlier turns. Repeat launch admission before closing the old one.
        config::verify(self.context, Path::new(self.cwd), self.home)?;
        if !frames.bytes.is_empty() {
            return Err(super::invalid_frame());
        }
        tokio::time::timeout(crate::agy::RELOAD_TIMEOUT, async {
            request(
                input,
                &mut frames.output,
                policy,
                capture,
                6,
                "session/close",
                json!({"sessionId":conversation}),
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
            )
            .await
        })
        .await
        .map_err(|_| provider_unavailable())??;
        self.loaded = current;
        Ok(())
    }
}
