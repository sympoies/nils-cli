//! An access-only login is renewed outside agy. The worker keeps the
//! credential it loaded at startup even after its file has been replaced.
use std::path::Path;

use jiff::Timestamp;
use serde_json::json;
use tokio::io::{AsyncBufRead, AsyncWrite};

use super::{Capture, FrameReader, Policy, load, provider_unavailable, request};
use crate::agy::{account, config};
use crate::{CliContext, CliError};

pub(in crate::agy) struct Login<'a> {
    context: &'a CliContext,
    home: &'a Path,
    cwd: &'a str,
    model: Option<&'a str>,
    loaded: Timestamp,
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
            })),
            None if !named => Ok(None),
            _ => Err(expired()),
        }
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
