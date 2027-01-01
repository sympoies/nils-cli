//! Post-gate verification for an in-place Claude account switch.

use super::*;
use std::time::{Duration, Instant};

pub(super) struct Failure {
    pub cause: CliError,
    pub stopped: bool,
}

fn unverified() -> Failure {
    Failure {
        cause: CliError::runtime(
            "restart-identity-unverified",
            "could not verify the replacement Claude runtime",
            None,
        ),
        stopped: false,
    }
}

/// The session record lock is held. Do not wait for provider hooks that need it.
/// Check again after the wrapper has had a chance to exit on gate release.
pub(super) fn verify(
    context: &CliContext,
    stopped: &SessionRecord,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<(), Failure> {
    let Some((old, new)) = stopped.runtime.as_ref().zip(record.runtime.as_ref()) else {
        return Err(unverified());
    };
    let Some((account, _)) = crate::claude_account::applied_identity(record) else {
        return Err(unverified());
    };
    if new.launch_id == old.launch_id
        || new.generation <= old.generation
        || record.tmux_session != stopped.tmux_session
        || crate::claude_account::queued_next_account(stopped) != Some(account)
        || crate::claude_account::queued_next_account(record).is_some()
        || record.provider_resume.as_ref().map(|p| &p.session_id)
            != stopped.provider_resume.as_ref().map(|p| &p.session_id)
    {
        return Err(unverified());
    }
    let Ok(Some(identity)) = crate::persisted_tmux_runtime_identity(record) else {
        return Err(unverified());
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let mut seen_live = false;
    let mut lost_pane = false;
    let mut session_missing = false;
    let mut provider_exited = false;
    while !remaining().is_zero() {
        let status = crate::live_status_with_timeout(tmux, &record.tmux_session, remaining());
        if status == "stopped" {
            // A missing tmux session alone does not prove process cleanup.
            session_missing = true;
            if crate::process_observation::runtime(&identity).0
                == crate::ProcessGroupStatus::Stopped
            {
                return Err(exit_failure(true));
            }
        } else if status != "running" {
            // A later cleanup probe cannot undo a recorded provider exit
            // or prove that the replacement process group stopped.
            if provider_exited {
                return Err(exit_failure(false));
            }
            return Err(Failure {
                cause: CliError::runtime(
                    "session-status-unknown",
                    "replacement tmux status is unavailable",
                    None,
                ),
                stopped: false,
            });
        } else if lost_pane {
            return Err(unverified());
        } else if !session_missing && !provider_exited {
            // A pane may disappear between has-session and display-message.
            // Recheck absence before classifying that as uncertain cleanup.
            lost_pane =
                remaining().is_zero() || !live_pane_matches(tmux, record, &identity, remaining());
            provider_exited = crate::startup::provider_exit_code(context, record).is_some();
            if !lost_pane && !provider_exited && seen_live && !remaining().is_zero() {
                return Ok(());
            }
            seen_live = true;
        }
        std::thread::sleep(Duration::from_millis(100).min(remaining()));
    }
    Err(if session_missing || provider_exited {
        exit_failure(false)
    } else {
        unverified()
    })
}

fn exit_failure(stopped: bool) -> Failure {
    Failure {
        cause: CliError::runtime(
            "runtime-exited-during-startup",
            "the replacement Claude runtime exited during startup",
            None,
        ),
        stopped,
    }
}

/// With remain-on-exit, even the original PID can outlive the process in
/// tmux's metadata. Sample pane_dead and identity in one display-message.
fn live_pane_matches(
    tmux: &Path,
    record: &SessionRecord,
    identity: &crate::TmuxRuntimeIdentity,
    timeout: Duration,
) -> bool {
    let mut command = std::process::Command::new(tmux);
    command
        .env("LC_ALL", "C")
        .args(["display-message", "-p", "-t"])
        .arg(crate::managed_tmux_pane_target(&record.tmux_session))
        .arg(format!(
            "{} #{{pane_dead}}",
            crate::TMUX_RUNTIME_IDENTITY_FORMAT
        ));
    let Ok(output) = crate::run_output_with_timeout(command, timeout) else {
        return false;
    };
    let Ok(reply) = std::str::from_utf8(&output.stdout) else {
        return false;
    };
    output.status.success()
        && reply
            .trim_end()
            .strip_suffix(" 0")
            .and_then(crate::parse_tmux_runtime_identity_fields)
            == Some((
                identity.session_id.as_str(),
                identity.pane_id.as_str(),
                identity.pane_pid,
            ))
}
