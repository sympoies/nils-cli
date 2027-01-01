use crate::*;

#[cfg(target_os = "linux")]
pub(crate) mod cgroup_membership;
pub(crate) mod restart;
pub(crate) mod split_scope;
#[cfg(all(test, target_os = "linux"))]
mod vanished_cgroup_tests;

#[cfg(target_os = "linux")]
pub(super) const CGROUP_MEMBERSHIP_OBSERVATION_DURATION: Duration = Duration::from_millis(100);

pub(super) fn retire_confirmed_broker(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
    state: Option<TmuxTerminationState>,
) -> Result<(), CliError> {
    if matches!(state, Some(TmuxTerminationState::KillConfirmed { .. })) {
        coordination::retire_after_verified_stop(context, record, tmux_bin)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn prepare_macos_process_runtime(
    identity: &TmuxRuntimeIdentity,
) -> Result<PinnedProcessRuntime, SessionTerminationFailure> {
    Ok(PinnedProcessRuntime {
        macos_pane: current_macos_pane(identity)?,
    })
}

#[cfg(target_os = "macos")]
fn current_macos_pane(
    identity: &TmuxRuntimeIdentity,
) -> Result<TmuxProcessIdentity, SessionTerminationFailure> {
    let group = identity
        .process_group_id
        .filter(|group| *group > 1 && *group != unsafe { libc::getpgrp() })
        .ok_or(SessionTerminationFailure::RuntimeIdentityUnavailable)?;
    if identity.macos_boot_id.is_none()
        || identity.macos_boot_id != capture_macos_boot_id()
        || identity.pane_pid <= 1
    {
        return Err(SessionTerminationFailure::RuntimeIdentityUnavailable);
    }
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            identity.pane_pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return Err(SessionTerminationFailure::ProcessIdentityUnavailable);
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != identity.pane_pid as u32
        || info.pbi_pgid != group as u32
        || info.pbi_status == libc::SZOMB
    {
        return Err(SessionTerminationFailure::RuntimeIdentityMismatch);
    }
    let start_time = info
        .pbi_start_tvsec
        .checked_mul(1_000_000)
        .and_then(|seconds| seconds.checked_add(info.pbi_start_tvusec))
        .filter(|start| *start > 0)
        .ok_or(SessionTerminationFailure::ProcessIdentityUnavailable)?;
    Ok(TmuxProcessIdentity {
        pid: identity.pane_pid,
        start_time,
    })
}

pub(super) fn tmux_kill_captured_runtime_with_timeout(
    tmux_bin: &Path,
    identity: &TmuxRuntimeIdentity,
    pinned: &PinnedProcessRuntime,
    timeout: Duration,
) -> Result<TmuxIdentityKillOutcome, SessionTerminationFailure> {
    #[cfg(target_os = "macos")]
    {
        if current_macos_pane(identity)? != pinned.macos_pane {
            return Err(SessionTerminationFailure::RuntimeIdentityMismatch);
        }
        let group = identity
            .process_group_id
            .ok_or(SessionTerminationFailure::RuntimeIdentityUnavailable)?;
        // The exact tmux identity guard runs before the group signal, while
        // the same-boot, same-start-time pane still anchors that group.
        let guarded_kill = format!(
            "run-shell \"/bin/kill -KILL -- -{group}\"; kill-session -t {}",
            identity.session_id,
        );
        tmux_kill_identity(tmux_bin, identity, timeout, Some(guarded_kill))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pinned;
        tmux_kill_identity_with_timeout(tmux_bin, identity, timeout)
    }
}

/// Whether a `cgroup.kill` write error indicates the kernel has already marked
/// the scope dead (`ENOENT` from `cgroup_kn_lock_live`) or deactivated its
/// kernfs node (`ENODEV`) during an in-flight `rmdir`.
#[cfg(target_os = "linux")]
fn cgroup_kill_error_may_be_in_flight_removal(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(libc::ENODEV | libc::ENOENT))
}

/// Only a positively observed removal proves the scope's stop: a removal state
/// that cannot be read must never count as removed.
#[cfg(target_os = "linux")]
fn scope_removal_proves_stop(removed: Result<bool, SessionTerminationFailure>) -> bool {
    matches!(removed, Ok(true))
}

/// During `rmdir` of an emptied scope, kernfs deactivates `cgroup.kill`
/// (`ENODEV`) before the directory dentry's link count drops to zero. Poll the
/// pinned directory fd within `timeout` until removal is positively observed;
/// fail closed immediately if the removal state becomes unreadable.
#[cfg(target_os = "linux")]
fn scope_removal_proves_stop_within<F>(timeout: Duration, mut check: F) -> bool
where
    F: FnMut() -> Result<bool, SessionTerminationFailure>,
{
    let started_at = Instant::now();
    loop {
        match check() {
            Ok(true) => return true,
            Err(_) => return false,
            Ok(false) => {}
        }
        let remaining = timeout.saturating_sub(started_at.elapsed());
        if remaining.is_zero() {
            return false;
        }
        thread::sleep(DELETE_TERMINATION_VERIFY_POLL_INTERVAL.min(remaining));
    }
}

pub(super) fn terminate_captured_process_runtime(
    identity: &TmuxRuntimeIdentity,
    pinned_runtime: &mut PinnedProcessRuntime,
    verify_timeout: Duration,
) -> Result<(), SessionTerminationFailure> {
    #[cfg(target_os = "linux")]
    {
        let process_session_id = identity
            .process_session_id
            .ok_or(SessionTerminationFailure::RuntimeIdentityUnavailable)?;
        if process_session_id <= 1 || process_session_id == unsafe { libc::getsid(0) } {
            return Err(SessionTerminationFailure::RuntimeIdentityUnavailable);
        }
        for process in &pinned_runtime.outside {
            split_scope::verify_session_member(&process.identity, process_session_id)?;
        }
        let thaw_after_kill = pinned_runtime
            .control_group
            .as_mut()
            .is_some_and(|control_group| {
                let thaw_after_kill = control_group.thaw_on_drop;
                control_group.thaw_on_drop = false;
                thaw_after_kill
            });
        let control_group = pinned_runtime
            .control_group
            .as_ref()
            .ok_or(SessionTerminationFailure::RuntimeIdentityUnavailable)?;
        match write_control_group_file_io(&control_group.kill_fd, b"1") {
            Ok(()) => {}
            // The tmux kill can end every member first, and the manager then
            // removes the empty scope: its files fail with ENODEV while kernfs
            // drains before unlinking the directory. The pinned directory
            // proves that stop; the checks below still verify it.
            Err(err) if cgroup_kill_error_may_be_in_flight_removal(&err) => {
                if !scope_removal_proves_stop_within(verify_timeout, || {
                    pinned_control_group_was_removed(&control_group.directory_fd)
                }) {
                    return Err(SessionTerminationFailure::VerificationFailed);
                }
            }
            Err(_) => {
                if !scope_removal_proves_stop(pinned_control_group_was_removed(
                    &control_group.directory_fd,
                )) {
                    return Err(SessionTerminationFailure::VerificationFailed);
                }
            }
        }
        signal_pinned_process_runtime(pinned_runtime, process_session_id)?;
        if thaw_after_kill {
            let control_group = pinned_runtime
                .control_group
                .as_ref()
                .ok_or(SessionTerminationFailure::RuntimeIdentityUnavailable)?;
            if !thaw_pinned_control_group(control_group) {
                return Err(SessionTerminationFailure::VerificationFailed);
            }
            signal_pinned_process_runtime(pinned_runtime, process_session_id)?;
        }
        verify_stopped_pinned_process_runtime(pinned_runtime, verify_timeout)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pinned_runtime;
        verify_stopped_process_runtime(identity, verify_timeout)
    }
}

#[cfg(target_os = "linux")]
fn signal_pinned_process_runtime(
    pinned_runtime: &PinnedProcessRuntime,
    session_id: libc::pid_t,
) -> Result<(), SessionTerminationFailure> {
    if pinned_runtime.processes.is_empty() {
        return Err(SessionTerminationFailure::RuntimeIdentityUnavailable);
    }
    for process in &pinned_runtime.processes {
        if process.identity.pid <= 1 {
            return Err(SessionTerminationFailure::RuntimeIdentityUnavailable);
        }
        pidfd_send_signal(&process.pidfd, libc::SIGKILL, true)?;
    }
    for process in &pinned_runtime.outside {
        split_scope::signal_session_member(process, session_id, libc::SIGKILL)?;
    }
    Ok(())
}

pub(super) fn tmux_kill_identity_with_timeout(
    tmux_bin: &Path,
    identity: &TmuxRuntimeIdentity,
    timeout: Duration,
) -> Result<TmuxIdentityKillOutcome, SessionTerminationFailure> {
    tmux_kill_identity(tmux_bin, identity, timeout, None)
}

fn tmux_kill_identity(
    tmux_bin: &Path,
    identity: &TmuxRuntimeIdentity,
    timeout: Duration,
    guarded_kill: Option<String>,
) -> Result<TmuxIdentityKillOutcome, SessionTerminationFailure> {
    let plain_kill = guarded_kill.is_none();
    #[cfg(target_os = "macos")]
    let group_termination = !plain_kill;
    let condition = format!(
        "#{{&&:#{{==:#{{session_id}},{}}},#{{&&:#{{==:#{{pane_id}},{}}},#{{==:#{{pane_pid}},{}}}}}}}",
        identity.session_id, identity.pane_id, identity.pane_pid
    );
    #[cfg(target_os = "macos")]
    let condition = if group_termination {
        format!("#{{&&:#{{==:#{{pane_dead}},0}},{condition}}}")
    } else {
        condition
    };
    let mut command = ProcessCommand::new(tmux_bin);
    command
        .arg("if-shell")
        .arg("-F")
        .arg("-t")
        .arg(&identity.pane_id)
        .arg(condition)
        .arg(guarded_kill.unwrap_or_else(|| format!("kill-session -t {}", identity.session_id)))
        .arg(format!(
            "display-message -p {TMUX_RUNTIME_IDENTITY_CHANGED_OUTPUT}"
        ));
    let output = run_output_with_timeout(command, timeout).map_err(|err| {
        if err.kind() == io::ErrorKind::TimedOut {
            SessionTerminationFailure::KillTimeout
        } else {
            SessionTerminationFailure::KillError
        }
    })?;
    if !output.status.success() {
        // Group termination can remove the last pane/session before tmux's
        // following kill-session command. Accept only verified old-boundary
        // absence, never a fallback kill by the reusable managed name.
        #[cfg(target_os = "macos")]
        if group_termination
            && verify_stopped_process_runtime(identity, timeout).is_ok()
            && verified_tmux_status_with_timeout(tmux_bin, &identity.session_id, timeout)
                == "stopped"
        {
            return Ok(TmuxIdentityKillOutcome::KillConfirmed);
        }
        // The runtime can end on its own between the identity capture and this
        // command, so tmux no longer finds the pane to guard. The numeric
        // session id is never reused by the server, so its verified absence is
        // the boundary the kill would have produced.
        if plain_kill
            && verified_tmux_status_with_timeout(tmux_bin, &identity.session_id, timeout)
                == "stopped"
        {
            return Ok(TmuxIdentityKillOutcome::KillConfirmed);
        }
        return Err(SessionTerminationFailure::KillFailed);
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| SessionTerminationFailure::VerificationFailed)?;
    match stdout.trim() {
        "" => Ok(TmuxIdentityKillOutcome::KillConfirmed),
        TMUX_RUNTIME_IDENTITY_CHANGED_OUTPUT => Ok(TmuxIdentityKillOutcome::IdentityChanged),
        _ => Err(SessionTerminationFailure::VerificationFailed),
    }
}
