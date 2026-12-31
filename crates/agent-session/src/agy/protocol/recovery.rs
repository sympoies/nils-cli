use std::os::fd::AsRawFd;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncWrite};

use super::{Capture, ClearState, FrameReader, Login, Policy, observe_frame};
use crate::CliError;
use crate::activity::agy_turn::ContinuationRefusal;
use crate::agy::clear::ClearRefusal;
use crate::agy::send::SendRefusal;
use crate::agy::turn::{Command, Outcome, Turns};

const CONTINUE: &str = "Continue the interrupted task from the recorded conversation history. Do not repeat completed work or completed tool calls.";

/// agy fails a request with about 300 s of the access-only login remaining,
/// and the renewal authority renews only inside that last 300 s: the pulled
/// renewal lands after the failure. The wait covers the 300 s renewal window
/// plus one 60 s pull budget. Renewals observed after the failure reached the
/// replica 34-52 s later, inside that budget.
const RENEWAL_WAIT: Duration = Duration::from_secs(360);
/// How often the wait re-reads the login file.
const RENEWAL_POLL: Duration = Duration::from_millis(250);

fn renewal_wait() -> Duration {
    // Tests inject a short limit so an expired login reaches the end of the
    // wait quickly instead of waiting minutes.
    std::env::var("NILS_AGENT_SESSION_TEST_AGY_RENEWAL_WAIT_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(RENEWAL_WAIT)
}

/// A synchronous process scan can leave bytes in the pipe before Tokio
/// has refreshed readiness. Leave the read itself to the same frame reader.
pub(in crate::agy) fn output_quiet(
    output: &tokio::io::BufReader<tokio::process::ChildStdout>,
) -> Result<bool, CliError> {
    if !output.buffer().is_empty() {
        return Ok(false);
    }
    let mut fd = libc::pollfd {
        fd: output.get_ref().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one initialized descriptor, borrowed for this nonblocking poll.
    match unsafe { libc::poll(&mut fd, 1, 0) } {
        -1 => Err(super::provider_unavailable()),
        0 => Ok(true),
        _ => Ok(false),
    }
}

/// Synchronize the fixture's second write with either readiness check.
#[cfg(test)]
fn split_write(before_close: bool) {
    use std::{fs, path::Path};
    if std::env::var_os("NILS_AGENT_SESSION_TEST_AGY_CAPTURE_STATE").is_some()
        && Path::new("write-before-close").exists() == before_close
        && !Path::new("capture-done-marker").exists()
    {
        fs::write("capture-go", b"go\n").unwrap();
        assert_eq!(fs::read_to_string("capture-done").unwrap(), "0\n");
        fs::write("capture-done-marker", []).unwrap();
    }
}

/// Input remains busy (and interruptible) while the bridge waits for the
/// renewal and the single writer reloads.
#[allow(clippy::too_many_arguments)]
pub(super) async fn resume<R: AsyncBufRead + Unpin>(
    input: &mut (impl AsyncWrite + Unpin),
    frames: &mut FrameReader<R>,
    conversation: &str,
    mode: &str,
    turns: &mut Turns<'_>,
    policy: &Policy,
    capture: &Capture,
    login: Option<&mut Login<'_>>,
    clear_state: &mut ClearState,
    output_quiet: fn(&R) -> Result<bool, CliError>,
) -> Result<(), CliError> {
    // The control task can have already queued an interrupt for the original
    // prompt. It cannot enqueue more work while this synchronous check runs.
    if turns.take_queued_command().is_some_and(cancel_recovery) {
        turns.finish_recovery();
        return Ok(());
    }
    let Some(login) = login else {
        turns.finish_recovery();
        return Ok(());
    };
    // The renewal authority can renew only after the failure it replaces.
    // Wait a bounded time for the pulled login instead of checking once.
    let deadline = tokio::time::Instant::now() + renewal_wait();
    let (expiry, old) = loop {
        clear_state.send_pending_closes(input, turns).await;
        #[cfg(test)]
        split_write(false);
        // Late work can be partly assembled, buffered behind the terminal
        // frame, or waiting in the pipe. Recheck after the worker scan.
        if frames.size == 0
            && let Some(expiry) = login.newer_expiry()
            && output_quiet(&frames.output)?
        {
            let old = login.capture_worker();
            #[cfg(test)]
            split_write(true);
            if tokio::time::Instant::now() < deadline && output_quiet(&frames.output)? {
                break (expiry, old);
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            turns.note_refusal(ContinuationRefusal::NoNewerLogin);
            turns.finish_recovery();
            return Ok(());
        }
        tokio::select! {
            biased;
            // An interrupt ends the wait at once. A send stays refused and
            // the wait continues.
            Some(command) = turns.next_command() => {
                if cancel_recovery(command) {
                    turns.finish_recovery();
                    return Ok(());
                }
            }
            // Late work of the failed worker, or the end of the provider's
            // output, ends the wait at once.
            frame = frames.receive(None) => {
                let observed = match frame {
                    Ok(frame) => {
                        if clear_state.abandons(&frame.message, &[conversation]) {
                            // A refused clear's late session/new answer, or an
                            // update for a conversation that attempt would have
                            // created: the shared handler records what the frame
                            // names and the wait keeps waiting for the renewal
                            // (#4934).
                            clear_state.handle_late_answer(&frame.message, &[conversation]);
                            tokio::task::yield_now().await;
                            continue;
                        }
                        observe_frame(input, frame, None, conversation, mode, turns, policy, capture)
                            .await
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = observed {
                    turns.close();
                    return Err(error);
                }
                if !turns.recovering() {
                    turns.finish_recovery();
                    return Ok(());
                }
            }
            _ = tokio::time::sleep(remaining.min(RENEWAL_POLL)) => {}
        }
    };
    if !turns.recovering() {
        turns.finish_recovery();
        return Ok(());
    }

    let mut interrupted = false;
    let late = {
        let setup = login.reload(
            old,
            expiry,
            input,
            frames,
            conversation,
            policy,
            capture,
            clear_state,
        );
        tokio::pin!(setup);
        loop {
            tokio::select! {
                biased;
                // Once setup starts, let it settle even if the operator
                // suppresses the follow-up. No session/cancel goes to setup.
                Some(command) = turns.next_command() => interrupted |= cancel_recovery(command),
                result = &mut setup => {
                    match result {
                        Ok(late) => break late,
                        Err(error) => {
                            turns.close();
                            return Err(error);
                        }
                    }
                }
            }
        }
    };

    clear_state.send_pending_closes(input, turns).await;
    turns.worker_reloaded(late);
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
        Command::ReadyWorker(reply) => {
            let _ = reply.send(Err(SendRefusal::Busy));
            false
        }
    }
}
