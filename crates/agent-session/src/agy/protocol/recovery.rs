use std::os::fd::AsRawFd;
use std::time::Duration;

use tokio::io::AsyncBufReadExt;

use super::{Capture, DrainState, Login, login::expired, observe_frame};
use crate::activity::agy_turn::ContinuationRefusal;
use crate::agy::clear::ClearRefusal;
use crate::agy::send::SendRefusal;
use crate::agy::turn::{Command, Outcome, Turns};
use crate::agy::{
    CONTROL_TIMEOUT, RELOAD_TIMEOUT, control, old_worker::OldWorker, provider::Provider,
};
use crate::{CliError, SessionRecord};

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
fn pipe_quiet(output: &tokio::process::ChildStdout) -> Result<bool, CliError> {
    let mut fd = libc::pollfd {
        fd: output.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one initialized descriptor, borrowed for this nonblocking poll.
    match unsafe { libc::poll(&mut fd, 1, 0) } {
        -1 => Err(expired()),
        0 => Ok(true),
        _ => Ok(false),
    }
}

/// Input remains busy (and interruptible) while the bridge waits for the
/// renewal and the single writer reloads.
#[allow(clippy::too_many_arguments)]
pub(in crate::agy) async fn recover(
    provider: &mut Provider,
    live: &control::LiveStatus,
    record: &SessionRecord,
    conversation: &str,
    turns: &mut Turns<'_>,
    capture: &Capture,
    login: &mut Login<'_>,
    state: &mut DrainState,
) -> Result<(), CliError> {
    let deadline = tokio::time::Instant::now() + renewal_wait();
    if turns.take_queued_command().is_some_and(cancel_recovery) {
        turns.finish_recovery();
        return Ok(());
    }
    let front = live.current.borrow().processes.child.pid;
    let mut old = OldWorker::capture(front);
    let clear_state = &mut state.clear_state;
    let Provider {
        input,
        frames,
        policy,
        child,
    } = provider;
    let (expiry, before_close) = loop {
        if !live.gap.get() {
            clear_state.send_pending_closes(input, turns).await;
        }
        if !turns.recovering() || (live.gap.get() && old.is_none()) {
            return Err(expired());
        }
        if tokio::time::Instant::now() >= deadline {
            turns.note_refusal(ContinuationRefusal::NoNewerLogin);
            if live.gap.get() {
                return Err(expired());
            }
            turns.finish_recovery();
            return Ok(());
        }
        // A late frame can be in the assembler, buffered with the end of
        // the turn, or still in the pipe. Check again after the last listing.
        if frames.size == 0
            && frames.output.buffer().is_empty()
            && let Some(expiry) = login.newer_expiry()
        {
            if live.gap.get() {
                break (expiry, None);
            }
            if pipe_quiet(frames.output.get_ref())? {
                let before_close = OldWorker::capture(front);
                if tokio::time::Instant::now() < deadline && pipe_quiet(frames.output.get_ref())? {
                    break (expiry, before_close);
                }
                OldWorker::include(&mut old, before_close);
            }
        }
        tokio::select! {
            biased;
            Some(command) = turns.next_command() => {
                if cancel_recovery(command) {
                    turns.finish_recovery();
                    if live.gap.get() {
                        // Poll the listener to flush the acknowledged interrupt.
                        tokio::task::yield_now().await;
                        return Err(expired());
                    }
                    return Ok(());
                }
            }
            frame = frames.receive(None), if !live.gap.get() => {
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(error) if error.code() == "agy-acp-provider-unavailable" => {
                        confirm_exit(child, frames).await?;
                        live.gap.set(true);
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                if clear_state.abandons(&frame.message, &[conversation]) {
                    clear_state.handle_late_answer(&frame.message, &[conversation]);
                    tokio::task::yield_now().await;
                    continue;
                }
                observe_frame(input, frame, None, conversation, super::MODE, turns, policy, capture).await?;
                if !turns.recovering() {
                    turns.finish_recovery();
                    return Ok(());
                }
            }
            _ = child.wait(), if !live.gap.get() => {
                confirm_exit(child, frames).await?;
                live.gap.set(true);
            }
            _ = tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + RENEWAL_POLL)) => {
                if !live.gap.get() && old.is_some() && tokio::time::Instant::now() < deadline {
                    OldWorker::include(&mut old, OldWorker::capture(front));
                }
            }
        }
    };
    let mut interrupted = false;
    if !live.gap.get() {
        let result = {
            let setup = login.reload(
                before_close,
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
                    Some(command) = turns.next_command() => interrupted |= cancel_recovery(command),
                    result = &mut setup => break result,
                }
            }
        };
        match result {
            Ok(late) => {
                clear_state.send_pending_closes(input, turns).await;
                turns.worker_reloaded(late);
            }
            Err((error, before_close))
                if error.code() == "agy-acp-provider-unavailable"
                    && !login.replacement_blocked
                    && !interrupted =>
            {
                OldWorker::include(&mut old, before_close);
                confirm_exit(child, frames).await?;
                live.gap.set(true);
            }
            Err((error, _)) if error.code() == "agy-acp-provider-unavailable" => {
                return Err(expired());
            }
            Err((error, _)) => return Err(error),
        }
    }

    let replacing = live.gap.get();
    if replacing {
        let old = old.ok_or_else(expired)?;
        let setup = tokio::time::timeout(
            RELOAD_TIMEOUT,
            replace(provider, live, record, conversation, capture, login, old),
        );
        tokio::pin!(setup);
        loop {
            tokio::select! {
                biased;
                Some(command) = turns.next_command() => {
                    if cancel_recovery(command) {
                        tokio::task::yield_now().await;
                        return Err(expired());
                    }
                }
                result = &mut setup => {
                    result.map_err(|_| expired())?.map_err(|_| expired())?;
                    break;
                }
            }
        }
        *clear_state = Default::default();
        turns.worker_reloaded(Default::default());
    }
    if !interrupted {
        tokio::task::yield_now().await;
        interrupted = turns.take_queued_command().is_some_and(cancel_recovery);
    }
    if interrupted || !turns.recovering() {
        turns.finish_recovery();
        return Ok(());
    }
    state.replacement_prompt = replacing;
    turns
        .prompt(&mut provider.input, conversation, CONTINUE)
        .await
        .map_err(|error| if replacing { expired() } else { error })
}

/// Neither a broken pipe nor an exhausted setup deadline proves exit. Any
/// unread or truncated frame could still report work by the failed worker.
async fn confirm_exit(
    child: &mut tokio::process::Child,
    frames: &mut super::FrameReader<tokio::io::BufReader<tokio::process::ChildStdout>>,
) -> Result<(), CliError> {
    tokio::time::timeout(CONTROL_TIMEOUT, async {
        child.wait().await.map_err(|_| expired())?;
        if frames.size != 0
            || !frames
                .output
                .fill_buf()
                .await
                .map_err(|_| expired())?
                .is_empty()
        {
            return Err(expired());
        }
        Ok(())
    })
    .await
    .map_err(|_| expired())?
}

async fn replace(
    provider: &mut Provider,
    live: &control::LiveStatus,
    record: &SessionRecord,
    conversation: &str,
    capture: &Capture,
    login: &mut Login<'_>,
    old: OldWorker,
) -> Result<(), CliError> {
    let context = login.context;
    // Stop and delete hold this same lock. Never hold it across ACP setup.
    // The child inherits the pane's group and runtime scope even if the
    // bridge dies before the new identity reaches the record.
    {
        let _lock = loop {
            if let Some(lock) = crate::try_acquire_session_record_lock(context, &record.id)? {
                break lock;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let mut current = crate::load_session_record(context, &record.id)?;
        let mut status = live.current.borrow_mut();
        if !control::replacement_target(&current, &status, conversation)
            || current.agent_bin != record.agent_bin
            || crate::runtime_extra_string(&current, crate::agy::HOME_KEY)
                != crate::runtime_extra_string(record, crate::agy::HOME_KEY)
            || crate::runtime_extra_string(&current, crate::agy::MODEL_KEY) != login.model
            || crate::persisted_tmux_termination_state(&current)
                .map_err(|_| expired())?
                .is_some()
        {
            return Err(expired());
        }
        let expiry = login.newer_expiry().ok_or_else(expired)?;
        if !old.gone() || !live.boundary.as_ref().is_some_and(|b| b.clear(&current)) {
            return Err(expired());
        }
        *provider = Provider::launch(context, record, login.home, true)?;
        let mut next = status.clone();
        next.processes.child = provider.identity(&current)?;
        control::publish(&mut current, &next)?;
        crate::write_session_document(context, &current)?;
        login.rebind(next.processes.child.pid, expiry);
        *status = next;
        live.gap.set(false);
    }
    super::resume(
        &mut provider.input,
        &mut provider.frames.output,
        &provider.policy,
        &record.cwd,
        conversation,
        login.model,
        capture,
    )
    .await?;
    Ok(())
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
