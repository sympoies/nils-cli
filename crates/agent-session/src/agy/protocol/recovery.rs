use tokio::io::{AsyncBufRead, AsyncWrite};

use super::{Capture, FrameReader, Login, Policy};
use crate::CliError;
use crate::agy::clear::ClearRefusal;
use crate::agy::send::SendRefusal;
use crate::agy::turn::{Command, Outcome, Turns};

const CONTINUE: &str = "Continue the interrupted task from the recorded conversation history. Do not repeat completed work or completed tool calls.";

/// Input remains busy (and interruptible) while the single writer reloads.
pub(super) async fn resume(
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut FrameReader<impl AsyncBufRead + Unpin>,
    conversation: &str,
    turns: &mut Turns<'_>,
    policy: &Policy,
    capture: &Capture,
    login: Option<&mut Login<'_>>,
) -> Result<(), CliError> {
    // The control task can have already queued an interrupt for the original
    // prompt. It cannot enqueue more work while this synchronous check runs.
    if turns.take_queued_command().is_some_and(cancel_recovery) {
        turns.finish_recovery();
        return Ok(());
    }
    let Some((login, expiry)) = login.and_then(|login| {
        let expiry = login.newer_expiry()?;
        Some((login, expiry))
    }) else {
        turns.finish_recovery();
        return Ok(());
    };
    if !turns.recovering() {
        return Ok(());
    }

    let mut interrupted = false;
    {
        let setup = login.reload(expiry, input, frames, conversation, policy, capture);
        tokio::pin!(setup);
        loop {
            tokio::select! {
                biased;
                // Once setup starts, let it settle even if the operator
                // suppresses the follow-up. No session/cancel goes to setup.
                Some(command) = turns.next_command() => interrupted |= cancel_recovery(command),
                result = &mut setup => {
                    if let Err(error) = result {
                        turns.close();
                        return Err(error);
                    }
                    break;
                }
            }
        }
    }

    turns.worker_reloaded();
    if !interrupted {
        // Let the socket handle an interrupt that was ready alongside the
        // final setup response before the new prompt takes the active slot.
        tokio::task::yield_now().await;
        interrupted = turns.take_queued_command().is_some_and(cancel_recovery);
    }
    if interrupted || !turns.recovering() {
        turns.finish_recovery();
        return Ok(());
    }
    turns.prompt(input, conversation, CONTINUE).await
}

fn cancel_recovery(command: Command) -> bool {
    match command {
        Command::Interrupt(reply) => {
            let _ = reply.send(Ok(Outcome::Interrupted));
            true
        }
        Command::Send { reply, .. } => {
            let _ = reply.send(Err(SendRefusal::Busy));
            false
        }
        // The reload owns the single writer; the clear retries from idle.
        Command::Clear { reply } => {
            let _ = reply.send(Err(ClearRefusal::Busy));
            false
        }
    }
}
