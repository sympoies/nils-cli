use super::*;

mod boundary;
use boundary::{Boundary, SkippedProcess};

#[cfg(target_os = "linux")]
pub(crate) mod codex_daemons;
pub(crate) mod idle;
mod issuance;
pub(crate) use idle::require_claude_native_idle;
#[cfg(target_os = "macos")]
pub(super) mod macos_codex_daemons;
#[cfg(target_os = "macos")]
pub(super) mod macos_orphans;
mod shared_daemons;
pub(crate) mod stopped;

pub(super) fn recover_interrupted_tmux_terminations_at_cgroup_root(
    context: &CliContext,
    cgroup_root: &Path,
) -> Result<(), CliError> {
    let sessions_root = context.state_dir.join("sessions");
    if !sessions_root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(&sessions_root)
        .map_err(|err| session_io_error("session-recovery-list-failed", &sessions_root, err))?
    {
        let entry = entry
            .map_err(|err| session_io_error("session-recovery-list-failed", &sessions_root, err))?;
        let record_path = entry.path().join("session.json");
        if !entry.path().is_dir() || !record_path.is_file() {
            continue;
        }
        let serialized = fs::read(&record_path).map_err(|err| {
            session_io_error("session-recovery-record-read-failed", &record_path, err)
        })?;
        let has_termination_marker = serde_json::from_slice::<Value>(&serialized)
            .ok()
            .and_then(|value| {
                value
                    .as_object()
                    .map(|object| object.contains_key(DELETE_TMUX_TERMINATION_STATE_KEY))
            })
            .unwrap_or(false);
        if !has_termination_marker {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        let record = load_session_record(context, &id)?;
        let Some(_lock) = try_acquire_session_record_lock(context, &record.id)? else {
            continue;
        };
        let mut record = load_session_record(context, &record.id)?;
        lifecycle::writer::close::startup(context, &record, cgroup_root)?;
        recover_interrupted_tmux_termination_locked_at_cgroup_root(
            context,
            &mut record,
            cgroup_root,
        )
        .map_err(|reason| {
            session_termination_error(&record, reason, SessionTerminationOperation::Delete)
        })?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DeleteSessionOptions {
    pub(super) kill_timeout: Duration,
    pub(super) verify_timeout: Duration,
    pub(super) close_reason: board::CloseReason,
    pub(super) recover_split_cgroup: bool,
}

impl DeleteSessionOptions {
    pub(super) fn regular(
        kill_timeout: Duration,
        verify_timeout: Duration,
        close_reason: board::CloseReason,
    ) -> Self {
        Self {
            kill_timeout,
            verify_timeout,
            close_reason,
            recover_split_cgroup: false,
        }
    }

    pub(super) fn recover_split_scope(
        kill_timeout: Duration,
        verify_timeout: Duration,
        close_reason: board::CloseReason,
    ) -> Self {
        Self {
            kill_timeout,
            verify_timeout,
            close_reason,
            recover_split_cgroup: true,
        }
    }
}

pub(super) fn capture_tmux_runtime_identity(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
    timeout: Duration,
) -> Result<TmuxRuntimeProbe, SessionTerminationFailure> {
    capture_tmux_identity(context, record, tmux_bin, timeout, true)
}

/// Capture the runtime identity, resolving a probe that lost a race with the
/// runtime's own exit.
///
/// The identity is read through several tmux and process probes. When the
/// session closes between them (the first `display-message` saw it), a later
/// probe fails with an unavailable or mismatched identity even though nothing
/// is left to identify. Re-check the exact session: a positively absent
/// session is a stopped runtime, not an identity that cannot be established.
fn capture_tmux_identity(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
    timeout: Duration,
    capture_process_boundary: bool,
) -> Result<TmuxRuntimeProbe, SessionTerminationFailure> {
    match capture_tmux_identity_once(context, record, tmux_bin, timeout, capture_process_boundary) {
        Err(
            SessionTerminationFailure::RuntimeIdentityUnavailable
            | SessionTerminationFailure::RuntimeIdentityMismatch,
        ) if verified_tmux_status_with_timeout(
            tmux_bin,
            &format!("={}", record.tmux_session),
            timeout,
        ) == "stopped" =>
        {
            Ok(TmuxRuntimeProbe::Stopped)
        }
        probe => probe,
    }
}

fn capture_tmux_identity_once(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
    timeout: Duration,
    capture_process_boundary: bool,
) -> Result<TmuxRuntimeProbe, SessionTerminationFailure> {
    #[cfg(test)]
    if let Some(probe) = tmux_probe_fixture::read(tmux_bin) {
        return probe;
    }
    let launch_id = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str())
        .filter(|launch_id| !launch_id.is_empty())
        .map(ToOwned::to_owned);
    let mut command = ProcessCommand::new(tmux_bin);
    command
        .env("LC_ALL", "C")
        .arg("display-message")
        .arg("-p")
        .arg("-t")
        .arg(managed_tmux_pane_target(&record.tmux_session))
        .arg(TMUX_RUNTIME_IDENTITY_FORMAT);
    let output = run_output_with_timeout(command, timeout)
        .map_err(|_| SessionTerminationFailure::VerificationFailed)?;
    if !output.status.success() {
        return if tmux_output_reports_absent(&output) {
            Ok(TmuxRuntimeProbe::Stopped)
        } else {
            Err(SessionTerminationFailure::VerificationFailed)
        };
    }
    let output = String::from_utf8(output.stdout)
        .map_err(|_| SessionTerminationFailure::RuntimeIdentityUnavailable)?;
    if output.trim().is_empty() {
        let exact_session_target = format!("={}", record.tmux_session);
        return match verified_tmux_status_with_timeout(tmux_bin, &exact_session_target, timeout)
            .as_str()
        {
            "stopped" => Ok(TmuxRuntimeProbe::Stopped),
            "running" => Err(SessionTerminationFailure::RuntimeIdentityUnavailable),
            _ => Err(SessionTerminationFailure::VerificationFailed),
        };
    }
    let (session_id, pane_id, pane_pid) = parse_tmux_runtime_identity_fields(&output)
        .ok_or(SessionTerminationFailure::RuntimeIdentityUnavailable)?;
    #[cfg(target_os = "linux")]
    let (pane_start_time_ticks, pane_pidfd) = pin_live_linux_process_incarnation(pane_pid)?;
    #[cfg(target_os = "linux")]
    let pane_start_time = Some(pane_start_time_ticks);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let pane_start_time = None;

    let expected_state_dir = display_path(&context.state_dir);
    let expected = [
        ("AGENT_SESSION_ID", record.id.as_str()),
        ("AGENT_SESSION_STATE_DIR", expected_state_dir.as_str()),
    ];
    for (name, expected_value) in expected {
        let value = tmux_environment_value(tmux_bin, session_id, name, timeout)?;
        if value != expected_value {
            return Err(SessionTerminationFailure::RuntimeIdentityMismatch);
        }
    }
    if let Some(expected_launch_id) = launch_id.as_deref()
        && tmux_environment_value(tmux_bin, session_id, "AGENT_SESSION_RUNTIME_ID", timeout)?
            != expected_launch_id
    {
        return Err(SessionTerminationFailure::RuntimeIdentityMismatch);
    }
    let process_group_id = process_group_id(pane_pid)?;
    if process_group_id <= 1 || process_group_id == unsafe { libc::getpgrp() } {
        return Err(SessionTerminationFailure::RuntimeIdentityUnavailable);
    }
    let process_session_id = if capture_process_boundary {
        process_session_id(pane_pid)?
    } else {
        None
    };
    let process_session_members = if capture_process_boundary {
        process_session_members(process_session_id, pane_pid)?
    } else {
        Vec::new()
    };
    let control_group = if capture_process_boundary {
        linux_process_control_group(pane_pid)?
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let cgroup_mount = control_group
        .as_ref()
        .and_then(|_| capture_linux_cgroup_mount_identity());
    #[cfg(not(target_os = "linux"))]
    let cgroup_mount = None;
    let pid_namespace = if capture_process_boundary {
        linux_process_identity_namespace(pane_pid)?
    } else {
        None
    };

    if !tmux_pane_identity_matches(tmux_bin, record, session_id, pane_id, pane_pid, timeout) {
        return Err(SessionTerminationFailure::RuntimeIdentityMismatch);
    }
    #[cfg(target_os = "linux")]
    verify_pinned_linux_process_incarnation(pane_pid, pane_start_time_ticks, &pane_pidfd)?;
    #[cfg(target_os = "macos")]
    let pane_start_time = macos_recaptured_start(record, pane_pid)?;
    Ok(TmuxRuntimeProbe::Running(Box::new(TmuxRuntimeIdentity {
        macos_boot_id: capture_macos_boot_id(),
        launch_id,
        session_id: session_id.to_string(),
        pane_id: pane_id.to_string(),
        pane_pid,
        pane_start_time,
        process_group_id: Some(process_group_id),
        process_session_id,
        process_session_members,
        control_group_members: Vec::new(),
        control_group,
        cgroup_mount,
        pid_namespace,
    })))
}

// Graceful shutdown persists this probe directly. Keep the broker's launch
// identity intact, including an absent start time, and reject a replaced or reused PID.
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
fn macos_recaptured_start(
    record: &SessionRecord,
    pane_pid: libc::pid_t,
) -> Result<Option<u64>, SessionTerminationFailure> {
    let Some(TmuxRuntimeIdentity {
        pane_pid: saved_pid,
        pane_start_time: Some(start),
        ..
    }) = persisted_tmux_runtime_identity(record)?
    else {
        return Ok(None);
    };
    if saved_pid != pane_pid {
        return Err(SessionTerminationFailure::RuntimeIdentityMismatch);
    }
    match coordination::process_start(pane_pid as u32) {
        Some(current) if current == start => Ok(Some(start)),
        Some(_) => Err(SessionTerminationFailure::RuntimeIdentityMismatch),
        None => Err(SessionTerminationFailure::RuntimeIdentityUnavailable),
    }
}

#[derive(Debug, Serialize)]
struct ProcessSummary {
    pid: libc::pid_t,
    /// Executable name only: arguments and environment can contain secrets.
    command: String,
    start_time: Option<u64>,
    boundary: &'static str,
    cgroup: Option<String>,
    observed_at: Option<u64>,
}

impl ProcessSummary {
    fn diagnostic(&self) -> String {
        let start = self
            .start_time
            .map_or_else(|| "unknown".to_string(), |value| value.to_string());
        let observed = self
            .observed_at
            .map_or_else(|| "unknown".to_string(), |value| value.to_string());
        format!(
            "pid {}, start time {}, boundary {}, cgroup {}, observed at Unix time {}",
            self.pid,
            start,
            self.boundary,
            self.cgroup.as_deref().unwrap_or("unknown"),
            observed
        )
    }
}

#[derive(Default)]
struct ProcessScan {
    processes: Vec<ProcessSummary>,
    shared_daemons: Vec<shared_daemons::RetainedDaemon>,
    #[cfg(target_os = "macos")]
    orphan_pids: Vec<libc::pid_t>,
    complete: bool,
    inspected: usize,
    skipped: Vec<SkippedProcess>,
    boundary: Boundary,
    reasons: std::collections::BTreeMap<&'static str, usize>,
}

#[derive(Debug, Default, Serialize)]
pub struct ProcessInventory {
    pub complete: bool,
    pub inspected_processes: usize,
    pub uninspected_processes: usize,
    pub skipped_processes: Vec<SkippedProcess>,
    pub boundary: Boundary,
    pub reasons: std::collections::BTreeMap<&'static str, usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retained_shared_daemons: Vec<shared_daemons::RetainedDaemon>,
}

impl ProcessScan {
    fn incomplete(&mut self, reason: &'static str) {
        self.complete = false;
        *self.reasons.entry(reason).or_default() += 1;
    }

    fn skip(&mut self, pid: libc::pid_t, reason: &'static str, _start_time: Option<u64>) {
        self.incomplete(reason);
        self.skipped.push(SkippedProcess {
            pid,
            reason,
            #[cfg(any(target_os = "linux", test))]
            start_time: _start_time,
            membership: "unknown",
        });
    }

    fn read_failed(&mut self, pid: libc::pid_t, error: &io::Error, start_time: Option<u64>) {
        let reason = if error.kind() == io::ErrorKind::PermissionDenied {
            "permission-denied"
        } else {
            "process-read-failed"
        };
        self.skip(pid, reason, start_time);
    }

    fn inventory(&self) -> ProcessInventory {
        let mut reasons = self.reasons.clone();
        if !self.complete && reasons.is_empty() {
            reasons.insert("scan-unavailable", 1);
        }
        let mut skipped_processes = self.skipped.clone();
        skipped_processes.sort_by_key(|process| process.pid);
        ProcessInventory {
            complete: self.complete,
            inspected_processes: self.inspected,
            uninspected_processes: skipped_processes.len(),
            skipped_processes,
            boundary: self.boundary.clone(),
            reasons,
            retained_shared_daemons: self.shared_daemons.clone(),
        }
    }
}

fn inventory_warning(inventory: &ProcessInventory) -> String {
    let pointer = "see JSON process_inventory.skipped_processes and process_inventory.boundary\n";
    if inventory.complete {
        return if inventory.boundary.populated == Some(true) {
            pointer.into()
        } else {
            String::new()
        };
    }
    // Scan-wide failures add a reason without a corresponding skipped PID.
    let suffix = if inventory.boundary.populated == Some(false)
        && !inventory.skipped_processes.is_empty()
        && inventory.reasons.values().sum::<usize>() == inventory.skipped_processes.len()
        && inventory
            .skipped_processes
            .iter()
            .all(|process| process.membership == "outside")
    {
        "all uninspected processes are outside the session boundary"
    } else {
        "additional processes may remain"
    };
    let reasons = inventory
        .reasons
        .iter()
        .map(|(reason, count)| format!("{reason}: {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "process inventory incomplete (inspected: {}, uninspected: {}; {}); {suffix}\n{pointer}",
        inventory.inspected_processes, inventory.uninspected_processes, reasons
    )
}

pub(super) fn run_delete(context: &CliContext, args: cli::DeleteArgs) -> i32 {
    use lifecycle::writer::close;
    let tmux = resolve_tmux_bin(args.tmux_bin.as_deref());
    let scope = match args.request.key().and_then(|key| {
        close::enter(
            context,
            &args.id,
            key,
            false,
            close::Options {
                orphan_children: args.orphan_children,
                stopped: args.if_stopped,
                idle: args.if_idle,
                unread: args.if_unread_empty,
                incarnation: args.expected_incarnation.as_deref(),
                split: args.recover_split_cgroup,
                leave: args.leave_processes,
                tmux: Some(&tmux),
                ..Default::default()
            },
        )
    }) {
        Ok(scope) => scope,
        Err(error) => return render_error(DELETE_COMMAND, args.format, error),
    };
    if scope.complete {
        return render_single_success(
            DELETE_COMMAND,
            args.format,
            &json!({"id":args.id,"deleted":true,"outcome":"Complete"}),
            |v| format!("deleted {}\n", v["id"].as_str().unwrap_or_default()),
        );
    }
    if !scope.active() {
        cli::archive::transition::before(context, &args.id, &tmux, "cli");
    }
    if args.if_stopped || args.if_idle {
        return match crate::lifecycle::attempt(context, &args.id, "delete", || {
            if args.if_idle {
                idle::delete_if_idle(context, &args)
            } else {
                delete_if_stopped(context, &args)
            }
        }) {
            Ok(result) => {
                render_single_success(DELETE_COMMAND, args.format, &result, render_delete_text)
            }
            Err(error) => render_error(DELETE_COMMAND, args.format, error),
        };
    }
    if args.recover_split_cgroup {
        return match crate::lifecycle::attempt(context, &args.id, "delete", || {
            delete_recovering_split_cgroup(context, &args)
        }) {
            Ok(result) => {
                render_single_success(DELETE_COMMAND, args.format, &result, render_delete_text)
            }
            Err(error) => render_error(DELETE_COMMAND, args.format, error),
        };
    }
    if args.leave_processes {
        return match crate::lifecycle::attempt(context, &args.id, "delete", || {
            delete_leaving_processes(context, &args)
        }) {
            Ok(result) => render_single_success(DELETE_COMMAND, args.format, &result, |result| {
                let mut text = format!(
                    "deleted {} (tmux stopped; process termination not verified)\n",
                    result.deleted.id
                );
                for process in &result.survivors {
                    text.push_str(&format!(
                        "left running: {} {}\n",
                        process.pid, process.command
                    ));
                }
                text.push_str(&shared_daemons::render_retained(
                    &result.deleted.process_inventory,
                ));
                text.push_str(&inventory_warning(&result.deleted.process_inventory));
                for child in result
                    .deleted
                    .children
                    .iter()
                    .flat_map(|children| &children.orphaned)
                {
                    text.push_str(&format!("orphaned child: {}\n", child.session_id));
                }
                text
            }),
            Err(error) => render_error(DELETE_COMMAND, args.format, error),
        };
    }
    match delete_session_guarding_children(
        context,
        &board::machine_identity(None, context),
        &args.id,
        resolve_tmux_bin(args.tmux_bin.as_deref()),
        args.orphan_children,
    ) {
        Ok(result) => {
            render_single_success(DELETE_COMMAND, args.format, &result, render_delete_text)
        }
        Err(err) => render_error(DELETE_COMMAND, args.format, err),
    }
}

fn delete_recovering_split_cgroup(
    context: &CliContext,
    args: &cli::DeleteArgs,
) -> Result<DeleteResult, CliError> {
    let children = lineage::guard_children(
        context,
        &board::machine_identity(None, context),
        &args.id,
        args.orphan_children,
    )?;
    let observed = load_session_record(context, &args.id)?;
    let _lock = acquire_session_record_lock(context, &observed.id)?;
    let resolved = resolve_session_record_path(context, &observed.id)?;
    let record = read_session_record(&resolved.record_path)?;
    ensure_same_session_identity(&observed, &record)?;
    validate_record_id(&record, &resolved.expected_id, &resolved.record_path)?;
    crate::coordination::handover::participant::unreserved(context, &record.id)?;
    ensure_session_deletion_supported(&record)?;
    ensure_session_lifecycle_mutation_allowed(context, &record)?;
    if !cfg!(target_os = "linux") {
        return Err(CliError::runtime(
            "split-scope-recovery-unsupported",
            "split-scope recovery is supported only on Linux",
            Some(json!({"id": record.id, "retryable": false})),
        ));
    }
    let result = delete_session_locked_with_split_scope_recovery(
        context,
        record,
        resolved.session_dir,
        &resolve_tmux_bin(args.tmux_bin.as_deref()),
    )?;
    Ok(DeleteResult {
        children: Some(children),
        ..result
    })
}

fn delete_if_stopped(
    context: &CliContext,
    args: &cli::DeleteArgs,
) -> Result<DeleteResult, CliError> {
    let machine = board::machine_identity(None, context);
    let children = lineage::guard_children(context, &machine, &args.id, args.orphan_children)?;
    let observed = load_session_record(context, &args.id)?;
    let recovery = issuance::lock(context, &observed)?;
    let _record_lock = acquire_session_record_lock(context, &observed.id)?;
    let record = load_session_record(context, &observed.id)?;
    ensure_same_session_identity(&observed, &record)?;
    let resolved = resolve_session_record_path(context, &record.id)?;

    crate::coordination::handover::participant::unreserved(context, &record.id)?;
    let stopped = stopped::observe_stopped_runtime(
        context,
        &record,
        args.expected_incarnation.as_deref().unwrap_or_default(),
        &resolve_tmux_bin(args.tmux_bin.as_deref()),
    )?;

    if args.if_unread_empty {
        coordination::unread::check(context, &record.id, false, "retry_conditional_delete")?;
    }
    let prepared = recovery.prepare(context, &record, stopped, false)?;
    let registry_fence = SessionRegistryFence::from_record(&record);
    let mut deleted = finish_session_delete(
        context,
        record,
        resolved.session_dir,
        registry_fence,
        board::CloseReason::Deleted,
    )?;
    recovery.finish(context, prepared, &mut deleted);
    deleted.killed = false;
    deleted.termination_scope = "none";
    deleted.children = Some(children);
    Ok(deleted)
}

fn conditional_state_mismatch(record: &SessionRecord, state: &str) -> CliError {
    CliError::data(
        "session-state-mismatch",
        "session is not stopped and quiescent",
        Some(json!({ "id": record.id, "state": state })),
    )
}

fn conditional_status_unknown(record: &SessionRecord) -> CliError {
    CliError::runtime(
        "session-status-unknown",
        "session stopped state could not be verified",
        Some(json!({ "id": record.id, "state": "unknown" })),
    )
}

#[derive(Serialize)]
struct RecoveryDeleteResult {
    #[serde(flatten)]
    deleted: DeleteResult,
    survivors: Vec<ProcessSummary>,
    survivor_scan_complete: bool,
}

/// Explicitly relinquish management of processes, without broadening signaling
/// authority. This path never signals a PID or a process group.
fn delete_leaving_processes(
    context: &CliContext,
    args: &cli::DeleteArgs,
) -> Result<RecoveryDeleteResult, CliError> {
    let children = lineage::guard_children(
        context,
        &board::machine_identity(None, context),
        &args.id,
        args.orphan_children,
    )?;
    let observed = load_session_record(context, &args.id)?;
    let _lock = acquire_session_record_lock(context, &observed.id)?;
    let resolved = resolve_session_record_path(context, &observed.id)?;
    let record = read_session_record(&resolved.record_path)?;
    ensure_same_session_identity(&observed, &record)?;
    validate_record_id(&record, &resolved.expected_id, &resolved.record_path)?;
    crate::coordination::handover::participant::unreserved(context, &record.id)?;
    ensure_session_deletion_supported(&record)?;
    ensure_session_lifecycle_mutation_allowed(context, &record)?;
    if let Some(runtime) = crate::structured_runtime::for_record(&record) {
        runtime.require_verified_teardown(&record)?;
    }
    let tmux = resolve_tmux_bin(args.tmux_bin.as_deref());
    let error =
        |reason| session_termination_error(&record, reason, SessionTerminationOperation::Delete);
    // Do not abandon a frozen or partially killed transaction. Its durable
    // recovery still owns those processes and its thaw obligations.
    if persisted_tmux_termination_state(&record)
        .map_err(error)?
        .is_some()
    {
        return Err(CliError::runtime(
            "session-termination-in-progress",
            "ordinary deletion must recover the interrupted termination before leaving processes",
            Some(json!({"id": record.id, "action": "retry-delete", "retryable": true})),
        ));
    }
    lifecycle::writer::close::freeze(context, &record)?;
    match capture_tmux_identity(
        context,
        &record,
        &tmux,
        DELETE_TERMINATION_PROBE_TIMEOUT,
        false,
    )
    .map_err(error)?
    {
        TmuxRuntimeProbe::Running(identity) => {
            if persisted_tmux_runtime_identity(&record)
                .map_err(error)?
                .is_some_and(|old| !old.same_runtime_target(&identity))
            {
                return Err(error(SessionTerminationFailure::RuntimeIdentityMismatch));
            }
            match tmux_kill_identity_with_timeout(&tmux, &identity, PANE_INPUT_COMMAND_TIMEOUT)
                .map_err(error)?
            {
                TmuxIdentityKillOutcome::KillConfirmed => {}
                TmuxIdentityKillOutcome::IdentityChanged => {
                    return Err(error(SessionTerminationFailure::RuntimeIdentityChanged));
                }
            }
            // A reused managed name and the captured numeric target must both
            // be absent. Never kill a replacement target on this recovery path.
            verify_tmux_target_stopped(&tmux, &identity, DELETE_TERMINATION_VERIFY_TIMEOUT)
                .map_err(error)?;
        }
        TmuxRuntimeProbe::Stopped => {}
    }
    let target = format!("={}", record.tmux_session);
    if verified_tmux_status_with_timeout(&tmux, &target, DELETE_TERMINATION_PROBE_TIMEOUT)
        != "stopped"
    {
        return Err(error(SessionTerminationFailure::TmuxStatusUnavailable));
    }
    let scan = receipt_scan(&record, Some(context));
    let inventory = scan.inventory();
    let fence = SessionRegistryFence::from_record(&record);
    let mut deleted = commit_session_delete(
        context,
        record,
        resolved.session_dir,
        fence,
        board::CloseReason::Deleted,
        inventory,
    )?;
    // Compatibility field: ordinary deletion uses true only after verifying
    // every retained boundary. Explicit recovery cannot make that claim.
    deleted.killed = false;
    deleted.termination_scope = "tmux-only";
    deleted.children = Some(children);
    Ok(RecoveryDeleteResult {
        deleted,
        survivors: scan.processes,
        survivor_scan_complete: scan.complete,
    })
}

pub(super) fn prepare_session_close(
    context: &CliContext,
    record: &mut SessionRecord,
    tmux_bin: &Path,
    verify_timeout: Duration,
) -> Result<(), CliError> {
    #[cfg(target_os = "macos")]
    macos_orphans::terminate(context, record)?;
    gracefully_shutdown_profiled_tmux_session(context, record, tmux_bin, verify_timeout).map_err(
        |reason| session_termination_error(record, reason, SessionTerminationOperation::Delete),
    )
}

pub(super) fn finish_session_delete(
    context: &CliContext,
    record: SessionRecord,
    session_dir: PathBuf,
    registry_fence: SessionRegistryFence,
    close_reason: board::CloseReason,
) -> Result<DeleteResult, CliError> {
    crate::coordination::handover::participant::unreserved(context, &record.id)?;
    ensure_session_deletion_supported(&record)?;
    let scan = receipt_scan(&record, Some(context));
    finish_session_delete_with_scan(
        context,
        record,
        session_dir,
        registry_fence,
        close_reason,
        scan,
    )
}

fn finish_session_delete_with_scan(
    context: &CliContext,
    record: SessionRecord,
    session_dir: PathBuf,
    registry_fence: SessionRegistryFence,
    close_reason: board::CloseReason,
    scan: ProcessScan,
) -> Result<DeleteResult, CliError> {
    #[cfg(target_os = "macos")]
    if !scan.orphan_pids.is_empty() {
        return Err(macos_orphans::refusal(&record, scan));
    }
    if !scan.processes.is_empty() {
        return Err(termination_error_with_scan(
            &record,
            SessionTerminationFailure::ProcessStillRunning,
            SessionTerminationOperation::Delete,
            scan,
        ));
    }
    commit_session_delete(
        context,
        record,
        session_dir,
        registry_fence,
        close_reason,
        scan.inventory(),
    )
}

fn commit_session_delete(
    context: &CliContext,
    record: SessionRecord,
    session_dir: PathBuf,
    registry_fence: SessionRegistryFence,
    close_reason: board::CloseReason,
    process_inventory: ProcessInventory,
) -> Result<DeleteResult, CliError> {
    crate::coordination::handover::participant::unreserved(context, &record.id)?;
    ensure_session_deletion_supported(&record)?;
    ensure_session_lifecycle_mutation_allowed(context, &record)
        .map_err(|error| contention::close_error(error, close_reason))?;
    // Built while the record's state is readable; appended to the closed
    // ledger only after the removal commits, and never failing it.
    let runtime = crate::structured_runtime::for_record(&record);
    if let Some(runtime) = runtime {
        runtime.verify_stopped(&record).map_err(|reason| {
            session_termination_error(&record, reason, SessionTerminationOperation::Delete)
        })?;
    }
    lifecycle::writer::close::removing(context, &record)?;
    let closed = board::closed_record(context, &record, close_reason);
    coordination::revoke(context, &record)
        .map_err(|error| contention::close_error(error, close_reason))?;
    codex_app_server::cleanup_runtime_files(context, &record)?;
    if let Some(runtime) = runtime {
        runtime.cleanup(context, &record)?;
    }
    // Every form of a delete ends here, and the clear receipts are still readable.
    cli::archive::deleted::note(context, &record);
    let cleanup_pending = commit_session_directory_delete(context, &record.id, &session_dir)?;
    #[cfg(test)]
    tests::issuance::after_rename(context);
    lifecycle::writer::close::removed(context, &record)?;
    board::record_close(context, closed);
    Ok(DeleteResult {
        recovery: None,
        children: None,
        id: record.id,
        tmux_session: record.tmux_session,
        killed: true,
        deleted: true,
        session_dir: display_path(&session_dir),
        cleanup_pending,
        registry_fence,
        process_inventory,
        termination_scope: "recorded-boundaries",
    })
}

pub(super) fn session_termination_error(
    record: &SessionRecord,
    reason: SessionTerminationFailure,
    operation: SessionTerminationOperation,
) -> CliError {
    let scan = if operation == SessionTerminationOperation::Delete {
        receipt_scan(record, None)
    } else {
        ProcessScan::default()
    };
    termination_error_with_scan(record, reason, operation, scan)
}

impl SessionTerminationFailure {
    fn action(&self, operation: SessionTerminationOperation) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::ProcessSessionMemberCgroupMismatch(_) => {
                "inspect-processes-or-delete-with-leave-processes"
            }
            Self::RuntimeIdentityMismatch => "resolve-runtime-identity-mismatch",
            Self::RuntimeIdentityUnavailable
            | Self::ProcessIdentityUnavailable
            | Self::ObservedProcessUnavailable(_) => "manual-runtime-verification-required",
            _ => operation.retry_action(),
        }
    }
}

fn termination_error_with_scan(
    record: &SessionRecord,
    reason: SessionTerminationFailure,
    operation: SessionTerminationOperation,
    scan: ProcessScan,
) -> CliError {
    let mut details = json!({
        "id": record.id, "tmux_session": record.tmux_session,
        "reason": reason.reason(), "retryable": reason.retryable(),
        "action": reason.action(operation),
    });
    #[cfg(not(target_os = "linux"))]
    let split = false;
    #[cfg(target_os = "linux")]
    let split = matches!(
        reason,
        SessionTerminationFailure::ProcessSessionMemberCgroupMismatch(_)
    );
    if split {
        details["check"] = json!("process-session-member-cgroup");
    }
    let inventory = scan.inventory();
    if operation == SessionTerminationOperation::Delete {
        details["blocking_processes"] = json!(scan.processes);
        details["process_scan_complete"] = json!(scan.complete);
        details["process_inventory"] = json!(inventory);
        // Ownership/identity errors still require their original remedy.
        if !scan.processes.is_empty()
            && matches!(
                reason,
                SessionTerminationFailure::VerificationFailed
                    | SessionTerminationFailure::ProcessStillRunning
                    | SessionTerminationFailure::ObservedProcessRunning(_)
                    | SessionTerminationFailure::ObservedProcessUnavailable(_)
                    | SessionTerminationFailure::ObservedProcessStatusUnavailable(_)
                    | SessionTerminationFailure::ProcessIdentityUnavailable
                    | SessionTerminationFailure::RuntimeIdentityUnavailable
                    | SessionTerminationFailure::ProcessStatusUnavailable
            )
        {
            details["retryable"] = json!(false);
            details["action"] = json!("inspect-processes-or-delete-with-leave-processes");
        }
    }
    let observation = match reason {
        #[cfg(target_os = "linux")]
        SessionTerminationFailure::ProcessSessionMemberCgroupMismatch(ref member) => {
            format!("; {member}")
        }
        SessionTerminationFailure::ObservedProcessRunning(observation)
        | SessionTerminationFailure::ObservedTmuxRunning(observation)
        | SessionTerminationFailure::ObservedProcessUnavailable(observation)
        | SessionTerminationFailure::ObservedProcessStatusUnavailable(observation) => {
            format!("; {}", observation.describe(record))
        }
        _ => String::new(),
    };
    let marker_observations = scan
        .processes
        .iter()
        .map(|process| format!("; {}", process.diagnostic()))
        .collect::<String>();
    let error = CliError::runtime(
        "session-termination-failed",
        format!(
            "{}{observation}{marker_observations}; session metadata was retained",
            reason.message()
        ),
        Some(details),
    );
    let recovery_hint = if split {
        "Inspect the runtime process tree and cgroup membership. The owner may stop or relocate the out-of-boundary processes, or explicitly use delete --leave-processes to remove only the verified tmux session while retaining those processes."
    } else {
        ""
    };
    if matches!(
        operation,
        SessionTerminationOperation::Resume | SessionTerminationOperation::RuntimeStop
    ) && matches!(reason, SessionTerminationFailure::ObservedProcessRunning(_))
    {
        return error.with_hint(
            "Have the runtime owner verify and resolve the survivors in the original process namespace. Once tmux is stopped and the recorded boundary is clear, retry resume. For a populated cgroup with no visible members, see the session lifecycle runbook.",
        );
    }
    if operation != SessionTerminationOperation::Delete {
        return if recovery_hint.is_empty() {
            error
        } else {
            error.with_hint(recovery_hint)
        };
    }
    let mut hint = scan
        .processes
        .iter()
        .map(|process| {
            format!(
                "blocking process: {} {}\n",
                process.diagnostic(),
                process.command
            )
        })
        .collect::<String>();
    if !recovery_hint.is_empty() {
        hint.push_str(recovery_hint);
        hint.push('\n');
    }
    hint.push_str(&shared_daemons::render_retained(&inventory));
    hint.push_str(&inventory_warning(&inventory));
    if inventory.complete && inventory.boundary.populated != Some(true) {
        hint.push_str("see JSON error.details.process_inventory.boundary\n");
    }
    if !scan.processes.is_empty() {
        hint.push_str("inspect associated processes or use delete --leave-processes\n");
    }
    error.with_hint(hint.trim_end())
}

fn receipt_scan(record: &SessionRecord, context: Option<&CliContext>) -> ProcessScan {
    let scan = associated_processes(record, context);
    #[cfg(target_os = "linux")]
    let scan = boundary::observe(
        scan,
        record,
        Path::new("/sys/fs/cgroup"),
        Path::new("/proc"),
        |pid| {
            let identity = read_linux_process_identity(pid).ok()??;
            (!identity.zombie).then_some(identity.start_time)
        },
    );
    scan
}

fn associated_processes(record: &SessionRecord, context: Option<&CliContext>) -> ProcessScan {
    let Some(runtime) = record
        .runtime
        .as_ref()
        .filter(|runtime| !runtime.launch_id.is_empty())
    else {
        return ProcessScan::default();
    };
    let policy = context.and_then(|context| daemon_policy(record, context));
    scan_processes(&record.id, &runtime.launch_id, policy.as_ref())
}

fn daemon_policy(
    record: &SessionRecord,
    context: &CliContext,
) -> Option<shared_daemons::DaemonPaths> {
    if !marker_only_boundary(record) {
        return None;
    }
    shared_daemons::DaemonPaths::for_session(Path::new(&record.cwd), &context.state_dir)
}

fn marker_only_boundary(record: &SessionRecord) -> bool {
    match (
        persisted_tmux_runtime_identity(record),
        persisted_prior_tmux_runtime_identities(record),
    ) {
        (Ok(identity), Ok(prior)) => identity
            .iter()
            .chain(&prior)
            .all(|i| i.control_group.is_none()),
        _ => false,
    }
}

fn matches_runtime(bytes: &[u8], id: &str, runtime: &str) -> bool {
    let id = format!("AGENT_SESSION_ID={id}");
    let runtime = format!("AGENT_SESSION_RUNTIME_ID={runtime}");
    bytes
        .split(|byte| *byte == 0)
        .any(|entry| entry == id.as_bytes())
        && bytes
            .split(|byte| *byte == 0)
            .any(|entry| entry == runtime.as_bytes())
}

pub(super) fn command_name(command: &str) -> String {
    Path::new(command.trim())
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .take(80)
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .collect()
}

#[cfg(target_os = "linux")]
fn scan_processes(
    id: &str,
    runtime: &str,
    policy: Option<&shared_daemons::DaemonPaths>,
) -> ProcessScan {
    scan_linux_processes(
        id,
        runtime,
        Path::new("/proc"),
        policy,
        fs::read,
        read_linux_process_identity,
    )
}

#[cfg(target_os = "linux")]
fn scan_linux_processes(
    id: &str,
    runtime: &str,
    root: &Path,
    policy: Option<&shared_daemons::DaemonPaths>,
    read_environment: impl Fn(PathBuf) -> io::Result<Vec<u8>>,
    mut read_identity: impl FnMut(
        libc::pid_t,
    )
        -> Result<Option<LinuxProcessIdentity>, SessionTerminationFailure>,
) -> ProcessScan {
    let mut scan = ProcessScan {
        complete: true,
        ..Default::default()
    };
    let Ok(entries) = fs::read_dir(root) else {
        return ProcessScan::default();
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    for entry in entries {
        if Instant::now() >= deadline {
            scan.incomplete("time-budget-exhausted");
            break;
        }
        if scan.processes.len() + scan.shared_daemons.len() >= 128 {
            scan.incomplete("entry-limit-reached");
            break;
        }
        let Ok(entry) = entry else {
            scan.incomplete("process-list-failed");
            continue;
        };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        if pid <= 1 || pid == unsafe { libc::getpid() } {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.uid() != unsafe { libc::geteuid() } {
            continue;
        }
        let before = match read_identity(pid) {
            Ok(Some(identity)) if !identity.zombie => identity,
            Ok(_) => continue,
            Err(_) => {
                scan.skip(pid, "process-identity-unavailable", None);
                continue;
            }
        };
        let bytes = match read_environment(entry.path().join("environ")) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                scan.read_failed(pid, &error, Some(before.start_time));
                continue;
            }
        };
        scan.inspected += 1;
        if !matches_runtime(&bytes, id, runtime) {
            continue;
        }
        let command =
            fs::read_to_string(entry.path().join("comm")).unwrap_or_else(|_| "unknown".into());
        let shared_daemon = shared_daemons::linux_shared_daemon(&entry.path(), &bytes, policy);
        let cgroup = marker_cgroup_path(&entry.path());
        // Recheck incarnation after reading diagnostics; reused PIDs must not
        // acquire a former process's runtime marker or command.
        if matches!(read_identity(pid), Ok(Some(after)) if after.start_time == before.start_time && !after.zombie)
        {
            if let Some(command) = shared_daemon {
                scan.shared_daemons.push(shared_daemons::RetainedDaemon {
                    pid,
                    command,
                    reason: "shared-daemon-retained",
                });
            } else {
                scan.processes.push(ProcessSummary {
                    pid,
                    command: command_name(&command),
                    start_time: Some(before.start_time),
                    boundary: "session-marker/runtime-marker",
                    cgroup,
                    observed_at: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|time| time.as_secs()),
                });
            }
        } else {
            scan.incomplete("process-changed");
        }
    }
    scan.processes.sort_by_key(|process| process.pid);
    scan.shared_daemons.sort_by_key(|process| process.pid);
    scan
}

#[cfg(any(target_os = "linux", test))]
fn marker_cgroup_path(process: &Path) -> Option<String> {
    let text = fs::read_to_string(process.join("cgroup")).ok()?;
    let mut paths = text.lines().filter_map(|line| line.strip_prefix("0::"));
    let path = paths.next()?;
    if paths.next().is_some()
        || !Path::new(path).is_absolute()
        || Path::new(path).components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
        || path.chars().any(char::is_control)
    {
        return None;
    }
    Some(path.to_owned())
}

#[cfg(target_os = "macos")]
fn scan_processes(
    id: &str,
    runtime: &str,
    policy: Option<&shared_daemons::DaemonPaths>,
) -> ProcessScan {
    let Some(argument_limit) = macos_argument_limit() else {
        return ProcessScan::default();
    };
    let mut command = ProcessCommand::new("/bin/ps");
    command.args(["-axo", "pid=,uid=,stat=,ppid=,comm="]);
    let output = match macos_process_listing(command) {
        Ok(output) => output,
        Err(error) => return failed_macos_process_listing(&error),
    };
    if !output.status.success() {
        return failed_macos_process_listing(&io::Error::other("process listing failed"));
    }
    scan_macos_processes(id, runtime, &output.stdout, policy, |pid| {
        macos_process_arguments(pid, argument_limit)
    })
}

#[cfg(any(target_os = "macos", test))]
fn macos_process_listing(command: ProcessCommand) -> io::Result<std::process::Output> {
    // The 4 KiB tmux-probe cap silently omits later PIDs from a full ps table.
    // Keep inventory separately bounded and never accept a truncated prefix.
    run_output_with_timeout_and_strict_cap(command, Duration::from_secs(1), 1024 * 1024)
}

#[cfg(any(target_os = "macos", test))]
fn failed_macos_process_listing(error: &io::Error) -> ProcessScan {
    let mut scan = ProcessScan::default();
    scan.incomplete(if error.kind() == io::ErrorKind::InvalidData {
        "process-list-output-limit"
    } else {
        "process-list-failed"
    });
    scan
}

#[cfg(any(target_os = "macos", test))]
fn scan_macos_processes(
    id: &str,
    runtime: &str,
    listing: &[u8],
    policy: Option<&shared_daemons::DaemonPaths>,
    mut read_arguments: impl FnMut(libc::pid_t) -> io::Result<Vec<u8>>,
) -> ProcessScan {
    let mut scan = ProcessScan {
        complete: true,
        ..Default::default()
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    for line in String::from_utf8_lossy(listing).lines() {
        if Instant::now() >= deadline {
            scan.incomplete("time-budget-exhausted");
            break;
        }
        let mut fields = line.split_whitespace();
        let Some(pid) = fields
            .next()
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        if fields.next().and_then(|uid| uid.parse::<u32>().ok()) != Some(unsafe { libc::geteuid() })
            || pid <= 1
            || pid == unsafe { libc::getpid() }
        {
            continue;
        }
        if fields.next().is_none_or(|state| state.starts_with('Z')) {
            continue;
        }
        let parent = fields.next().and_then(|field| field.parse::<u32>().ok());
        let bytes = match read_arguments(pid) {
            Ok(bytes) => bytes,
            Err(error) => {
                scan.read_failed(pid, &error, None);
                continue;
            }
        };
        classify_macos_environment(
            &mut scan,
            pid,
            &fields.collect::<Vec<_>>().join(" "),
            &bytes,
            (id, runtime),
            (parent == Some(1), policy),
        );
        if scan.processes.len() + scan.shared_daemons.len() >= 128 {
            scan.incomplete("entry-limit-reached");
            break;
        }
    }
    scan.processes.sort_by_key(|process| process.pid);
    scan
}

#[cfg(any(target_os = "macos", test))]
fn classify_macos_environment(
    scan: &mut ProcessScan,
    pid: libc::pid_t,
    command: &str,
    bytes: &[u8],
    (id, runtime): (&str, &str),
    (orphan, policy): (bool, Option<&shared_daemons::DaemonPaths>),
) {
    match macos_environment(bytes) {
        Some(environment) => {
            scan.inspected += 1;
            if matches_runtime(environment, id, runtime) {
                if orphan
                    && let Some(command) = macos_shared_daemon(pid, bytes, environment, policy)
                {
                    scan.shared_daemons.push(shared_daemons::RetainedDaemon {
                        pid,
                        command,
                        reason: "shared-daemon-retained",
                    });
                    return;
                }
                #[cfg(target_os = "macos")]
                if orphan {
                    scan.orphan_pids.push(pid);
                }
                scan.processes.push(ProcessSummary {
                    pid,
                    command: command_name(command),
                    start_time: None,
                    boundary: "session-marker/runtime-marker",
                    cgroup: None,
                    observed_at: None,
                });
            }
        }
        // A successful argv read can still omit the environment under SIP.
        None => scan.skip(pid, "argv-only-or-sip-redacted", None),
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_shared_daemon(
    _pid: libc::pid_t,
    bytes: &[u8],
    environment: &[u8],
    policy: Option<&shared_daemons::DaemonPaths>,
) -> Option<String> {
    let executable = bytes.get(4..)?.split(|byte| *byte == 0).next()?;
    let executable = Path::new(std::str::from_utf8(executable).ok()?);
    if shared_daemons::sccache_server(executable, environment) {
        return Some("sccache".to_string());
    }
    #[cfg(target_os = "macos")]
    if executable.file_name().is_some_and(|name| name == "codex")
        && let Some(command) = macos_codex_daemons::classify(_pid)
    {
        return Some(command.to_owned());
    }
    shared_daemons::gnupg_executable(executable, policy)
}

#[cfg(target_os = "macos")]
pub(super) fn macos_pane_matches(record: &SessionRecord, pid: libc::pid_t) -> bool {
    let (Some(launch), Some(limit)) = (record.launch_id(), macos_argument_limit()) else {
        return false;
    };
    macos_process_arguments(pid, limit).is_ok_and(|bytes| {
        macos_environment(&bytes).is_some_and(|env| matches_runtime(env, &record.id, launch))
    })
}

#[cfg(target_os = "macos")]
fn macos_process_arguments(pid: libc::pid_t, argument_limit: usize) -> io::Result<Vec<u8>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // Darwin rejects a procargs buffer larger than KERN_ARGMAX, even
    // when the process arguments would fit in that buffer.
    let mut bytes = vec![0u8; argument_limit];
    let mut length = bytes.len();
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            bytes.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    bytes.truncate(length);
    Ok(bytes)
}

#[cfg(target_os = "macos")]
fn macos_argument_limit() -> Option<usize> {
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    let mut limit: libc::c_int = 0;
    let mut length = std::mem::size_of_val(&limit);
    let status = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&mut limit as *mut libc::c_int).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0 && length == std::mem::size_of_val(&limit))
        .then(|| usize::try_from(limit).ok())
        .flatten()
        .filter(|limit| *limit > 4 && *limit <= 1024 * 1024)
}

#[cfg(any(target_os = "macos", test))]
fn macos_environment(bytes: &[u8]) -> Option<&[u8]> {
    let argc = i32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?);
    if argc < 0 {
        return None;
    }
    let mut offset = 4;
    offset += bytes.get(offset..)?.iter().position(|byte| *byte == 0)? + 1;
    while bytes.get(offset) == Some(&0) {
        offset += 1;
    }
    for _ in 0..argc {
        offset += bytes.get(offset..)?.iter().position(|byte| *byte == 0)? + 1;
    }
    bytes.get(offset..).filter(|environment| {
        environment
            .split(|byte| *byte == 0)
            .any(|entry| entry.contains(&b'='))
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn scan_processes(_: &str, _: &str, _: Option<&shared_daemons::DaemonPaths>) -> ProcessScan {
    ProcessScan::default()
}

#[cfg(test)]
mod tests {
    mod boundary;
    #[cfg(target_os = "linux")]
    mod codex_daemons;
    pub(super) mod issuance;
    #[cfg(target_os = "macos")]
    mod macos_close;
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn absent_managed_name_requires_a_stopped_process_boundary() {
        let _isolation = nils_test_support::isolate_forge_identity();
        let stub = nils_test_support::StubBinDir::new();
        let tmux = stub.path().join("tmux");
        // Exercise a real probe delayed beyond the former 100 ms ceiling.
        stub.write_exe(
            "tmux",
            "#!/bin/sh\nsleep 0.25\nprintf \"can't find session: %s\\n\" \"$3\" >&2\nexit 1\n",
        );

        let pane = crate::tests::TestProcessGroup::spawn();
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(serde_json::json!({
            "session_id": "$7", "pane_id": "%7", "pane_pid": pane.pid(),
            "process_group_id": pane.pid()
        }))
        .unwrap();
        let result =
            crate::verify_stopped_tmux_runtime(&tmux, "managed-fixture", &identity, Duration::ZERO);
        assert!(matches!(
            result,
            Err(crate::SessionTerminationFailure::ObservedProcessRunning(_))
        ));
        drop(pane);
        assert!(
            crate::verify_stopped_tmux_runtime(&tmux, "managed-fixture", &identity, Duration::ZERO)
                .is_ok()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refusal_identifies_the_observed_recorded_process() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, None);
        let record = load_session_record(&context, &id).unwrap();
        let pid = std::process::id() as libc::pid_t;
        let current = crate::read_linux_process_identity(pid).unwrap().unwrap();
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": pid,
            "process_session_id": current.session_id,
            "process_session_members": [{"pid": pid, "start_time": current.start_time}]
        }))
        .unwrap();
        let reason = crate::verify_stopped_process_runtime(&identity, Duration::ZERO).unwrap_err();
        let error = session_termination_error(&record, reason, SessionTerminationOperation::Delete);
        let message = error.0.message;
        assert!(message.contains("identity"), "{message}");
        assert!(message.contains(&pid.to_string()), "{message}");
        assert!(
            message.contains(&current.start_time.to_string()),
            "{message}"
        );
        assert!(message.contains("Unix time"), "{message}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reused_pid_is_not_a_recorded_survivor() {
        let pid = std::process::id() as libc::pid_t;
        let current = crate::read_linux_process_identity(pid).unwrap().unwrap();
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": pid,
            "process_session_id": 2000000000,
            "process_session_members": [{"pid": pid, "start_time": current.start_time + 1}]
        }))
        .unwrap();
        assert!(crate::verify_stopped_process_runtime(&identity, Duration::ZERO).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refusal_names_unverified_cgroup_absence() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, None);
        let record = load_session_record(&context, &id).unwrap();
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": 2000000000,
            "control_group": {"path": "/nonexistent-fixture", "device": 1, "inode": 1}
        }))
        .unwrap();
        let reason = crate::verify_stopped_process_runtime(&identity, Duration::ZERO).unwrap_err();
        let error = session_termination_error(&record, reason, SessionTerminationOperation::Delete);
        assert!(
            error
                .0
                .message
                .contains("cgroup: unknown (no verified mount provenance)")
        );
        assert!(error.0.message.contains("Unix time"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refusal_preserves_unknown_cgroup_after_tmux_timeout() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, None);
        let record = load_session_record(&context, &id).unwrap();
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": 2000000000,
            "control_group": {"path": "/nonexistent-fixture", "device": 1, "inode": 1}
        }))
        .unwrap();
        let stub = nils_test_support::StubBinDir::new();
        stub.write_exe(
            "tmux",
            r#"#!/bin/sh
if [ -e "$0.absent" ]; then
    exec sleep 5
fi
: > "$0.absent"
echo "can't find session: $3" >&2
exit 1
"#,
        );
        let tmux = stub.path().join("tmux");
        let reason =
            crate::verify_stopped_tmux_runtime(&tmux, "fixture", &identity, Duration::from_secs(1))
                .unwrap_err();
        assert!(
            matches!(
                reason,
                SessionTerminationFailure::ObservedProcessStatusUnavailable(_)
            ),
            "assertion failed: expected an unknown process observation, got {reason:?}"
        );
        let error = session_termination_error(&record, reason, SessionTerminationOperation::Delete);
        assert!(
            error
                .0
                .message
                .contains("cgroup: unknown (no verified mount provenance)")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refusal_reports_later_unreadable_boundary_after_survivor_exits() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, None);
        let record = load_session_record(&context, &id).unwrap();
        let stub = nils_test_support::StubBinDir::new();
        stub.write_exe(
            "tmux",
            "#!/bin/sh\necho \"can't find session\" >&2\nexit 1\n",
        );
        let tmux = stub.path().join("tmux");
        let _status = crate::tmux_probe_fixture::install_status(
            &tmux,
            crate::tmux_probe_fixture::Status::Stopped,
        );
        let mut child = std::process::Command::new("sleep")
            .arg("0.25")
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let current = crate::read_linux_process_identity(pid).unwrap().unwrap();
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": pid,
            "process_session_members": [{"pid": pid, "start_time": current.start_time}],
            "control_group": {"path": "/nonexistent-fixture", "device": 1, "inode": 1}
        }))
        .unwrap();
        let reason =
            crate::verify_stopped_tmux_runtime(&tmux, "fixture", &identity, Duration::from_secs(1))
                .unwrap_err();
        child.wait().unwrap();
        let error = session_termination_error(&record, reason, SessionTerminationOperation::Delete);
        assert!(error.0.message.contains(&format!("pid {pid}")));
        assert!(
            error
                .0
                .message
                .contains("later cgroup: unknown (no verified mount provenance)")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refusal_reports_tmux_stopped_after_earlier_running_observation() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, None);
        let record = load_session_record(&context, &id).unwrap();
        let tmux = tmp.path().join("tmux-fixture");
        let running = crate::tmux_probe_fixture::install_status(
            &tmux,
            crate::tmux_probe_fixture::Status::Running,
        );
        let tmux_for_thread = tmux.clone();
        let transition = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(running);
            crate::tmux_probe_fixture::install_status(
                &tmux_for_thread,
                crate::tmux_probe_fixture::Status::Stopped,
            )
        });
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": 2000000000,
            "control_group": {"path": "/nonexistent-fixture", "device": 1, "inode": 1}
        }))
        .unwrap();
        let reason =
            crate::verify_stopped_tmux_runtime(&tmux, "fixture", &identity, Duration::from_secs(1))
                .unwrap_err();
        let _stopped = transition.join().unwrap();
        let error = session_termination_error(&record, reason, SessionTerminationOperation::Delete);
        assert!(error.0.message.contains("tmux verification: present"));
        assert!(error.0.message.contains("later tmux verification: stopped"));
        assert!(error.0.message.contains("later cgroup: unknown"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refusal_reports_boundary_stopped_after_earlier_survivor() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, None);
        let record = load_session_record(&context, &id).unwrap();
        let tmux = tmp.path().join("tmux-fixture");
        let stopped = crate::tmux_probe_fixture::install_status(
            &tmux,
            crate::tmux_probe_fixture::Status::Stopped,
        );
        let transition = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(stopped);
        });
        let mut child = std::process::Command::new("sleep")
            .arg("0.4")
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let current = crate::read_linux_process_identity(pid).unwrap().unwrap();
        let identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": pid,
            "process_session_id": 2000000000,
            "process_session_members": [{"pid": pid, "start_time": current.start_time}]
        }))
        .unwrap();
        let reason =
            crate::verify_stopped_tmux_runtime(&tmux, "fixture", &identity, Duration::from_secs(1))
                .unwrap_err();
        transition.join().unwrap();
        child.wait().unwrap();
        let error = session_termination_error(&record, reason, SessionTerminationOperation::Delete);
        assert!(error.0.message.contains(&format!("pid {pid}")));
        assert!(error.0.message.contains("later session: stopped"));
        assert!(
            error
                .0
                .message
                .contains("later tmux verification: unreadable")
        );
    }

    /// A tmux whose `display-message` still reports a live pane but whose later
    /// probes find nothing, with `has-session` answering as given.
    fn closing_session_tmux(dir: &Path, pane_pid: u32, session_present: bool) -> PathBuf {
        let tmux = dir.join("tmux");
        let has_session = if session_present {
            "exit 0"
        } else {
            "echo \"can't find session: $3\" >&2; exit 1"
        };
        fs::write(
            &tmux,
            format!(
                "#!/bin/sh\ncase \"$1\" in\ndisplay-message) printf '$91 %%91 {pane_pid}\\n'; exit 0 ;;\nhas-session) {has_session} ;;\nesac\nexit 1\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
        tmux
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_graceful_shutdown_refuses_replaced_pane_pid() {
        let (tmp, context, mut record) = session_fixture();
        let runtime = &mut record.runtime.as_mut().unwrap().extra;
        runtime.insert(AGENT_PROFILE_RUNTIME_KEY.into(), json!("fixture"));
        runtime.insert(
            AGENT_PROFILE_GRACEFUL_SHUTDOWN_RUNTIME_KEY.into(),
            json!(PROFILE_GRACEFUL_SHUTDOWN_DOUBLE_CTRL_C),
        );
        let original = crate::tests::TestProcessGroup::spawn();
        let saved = json!({
            "launch_id": record.launch_id(), "session_id": "$91", "pane_id": "%91",
            "pane_pid": original.pid(),
            "pane_start_time": coordination::process_start(original.pid()).unwrap(),
        });
        record
            .extra
            .insert(DELETE_TMUX_IDENTITY_KEY.into(), saved.clone());
        write_session_record(&context, &record).unwrap();
        drop(original);

        // A respawn keeps the session, pane and environment but replaces the process.
        let replacement = crate::tests::TestProcessGroup::spawn();
        let tmux = tmp.path().join("tmux");
        let calls = tmp.path().join("calls");
        fs::write(
            &tmux,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\n{}if [ \"$1\" = has-session ]; then exit 0; fi\nexit 42\n",
                shell_words::quote(&display_path(&calls)),
                crate::tests::deletion_identity_script(&context, &record, replacement.pid()),
            ),
        )
        .unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();

        let result = gracefully_shutdown_profiled_tmux_session(
            &context,
            &mut record,
            &tmux,
            Duration::from_secs(1),
        );
        let stored = load_session_record(&context, &record.id).unwrap();
        let calls = fs::read_to_string(calls).unwrap();
        assert_eq!(
            (
                result,
                &stored.extra[DELETE_TMUX_IDENTITY_KEY],
                calls.contains("send-keys")
            ),
            (
                Err(SessionTerminationFailure::RuntimeIdentityMismatch),
                &saved,
                false
            )
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn macos_recapture_preserves_launch_start_evidence() {
        let (_tmp, _context, mut record) = session_fixture();
        let pid = std::process::id();
        let start = coordination::process_start(pid).unwrap();
        let capture = |record: &SessionRecord| macos_recaptured_start(record, pid as libc::pid_t);
        record.extra.insert(
            DELETE_TMUX_IDENTITY_KEY.into(),
            json!({"launch_id": record.launch_id(), "session_id": "$7", "pane_id": "%7", "pane_pid": pid}),
        );
        assert_eq!(capture(&record), Ok(None));
        record.extra.get_mut(DELETE_TMUX_IDENTITY_KEY).unwrap()["pane_pid"] = json!(pid + 1);
        assert_eq!(capture(&record), Ok(None));
        record.extra.get_mut(DELETE_TMUX_IDENTITY_KEY).unwrap()["pane_start_time"] = json!(start);
        assert_eq!(
            capture(&record),
            Err(SessionTerminationFailure::RuntimeIdentityMismatch)
        );
        record.extra.get_mut(DELETE_TMUX_IDENTITY_KEY).unwrap()["pane_pid"] = json!(pid);
        assert_eq!(capture(&record), Ok(Some(start)));
        record.extra.get_mut(DELETE_TMUX_IDENTITY_KEY).unwrap()["pane_start_time"] =
            json!(start + 1);
        assert_eq!(
            capture(&record),
            Err(SessionTerminationFailure::RuntimeIdentityMismatch)
        );
    }

    #[test]
    fn identity_capture_reports_a_session_that_closed_mid_probe_as_stopped() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = crate::tests::test_context(tmp.path());
        let id = crate::tests::create_test_record_id(&context, AgentKind::Codex, None, None);
        let record = load_session_record(&context, &id).unwrap();
        let pane = crate::tests::TestProcessGroup::spawn();

        // `show-environment` fails after `display-message` saw the pane. The
        // session is now absent, so nothing remains whose identity is unknown.
        let tmux = closing_session_tmux(tmp.path(), pane.pid(), false);
        assert!(matches!(
            crate::capture_tmux_runtime_identity(&context, &record, &tmux, Duration::from_secs(1)),
            Ok(crate::TmuxRuntimeProbe::Stopped)
        ));

        // A session that is still present keeps the failure closed.
        let tmux = closing_session_tmux(tmp.path(), pane.pid(), true);
        assert_eq!(
            crate::capture_tmux_runtime_identity(&context, &record, &tmux, Duration::from_secs(1))
                .err(),
            Some(crate::SessionTerminationFailure::RuntimeIdentityUnavailable)
        );
    }

    #[test]
    fn plain_kill_accepts_a_session_that_closed_before_the_guarded_command() {
        let tmp = tempfile::TempDir::new().unwrap();
        let identity = crate::TmuxRuntimeIdentity {
            macos_boot_id: crate::capture_macos_boot_id(),
            launch_id: None,
            session_id: "$91".to_owned(),
            pane_id: "%91".to_owned(),
            pane_pid: 4242,
            pane_start_time: None,
            process_group_id: Some(4242),
            process_session_id: None,
            process_session_members: Vec::new(),
            control_group_members: Vec::new(),
            control_group: None,
            cgroup_mount: None,
            pid_namespace: None,
        };

        // `if-shell` fails because tmux no longer finds the pane to guard.
        let tmux = closing_session_tmux(tmp.path(), 4242, false);
        assert_eq!(
            crate::tmux_kill_identity_with_timeout(&tmux, &identity, Duration::from_secs(1)).ok(),
            Some(crate::TmuxIdentityKillOutcome::KillConfirmed)
        );

        // A session that is still present is a real kill failure.
        let tmux = closing_session_tmux(tmp.path(), 4242, true);
        assert_eq!(
            crate::tmux_kill_identity_with_timeout(&tmux, &identity, Duration::from_secs(1)).err(),
            Some(crate::SessionTerminationFailure::KillFailed)
        );
    }

    #[test]
    fn macos_process_listing_finds_marked_candidates_after_four_kib() {
        let uid = unsafe { libc::geteuid() };
        let mut listing = String::new();
        for pid in 100..300 {
            listing.push_str(&format!("{pid} {uid} S 42 /bin/ordinary-process\n"));
        }
        let survivor_pid = 999_999;
        assert!(listing.len() > 4096);
        listing.push_str(&format!(
            "{survivor_pid} {uid} S 42 /bin/detached-provider\n"
        ));
        let mut command = ProcessCommand::new("/bin/sh");
        command.args(["-c", &format!("printf '%s' '{listing}'")]);
        let output = macos_process_listing(command).unwrap();
        let scan = scan_macos_processes("session", "runtime", &output.stdout, None, |pid| {
            let mut arguments = 1i32.to_ne_bytes().to_vec();
            arguments.extend_from_slice(b"/bin/provider\0\0provider\0");
            arguments.extend_from_slice(if pid == survivor_pid {
                b"AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0"
            } else {
                b"OTHER=value\0"
            });
            Ok(arguments)
        });
        assert!(scan.complete);
        assert_eq!(scan.processes.len(), 1);
        assert_eq!(scan.processes[0].pid, survivor_pid);
        assert_eq!(scan.processes[0].command, "detached-provider");
    }

    #[test]
    fn macos_marker_inventory_retains_only_reparented_listed_daemons() {
        let tmp = tempfile::tempdir().unwrap();
        let executable = tmp.path().join("dirmngr");
        fs::write(&executable, b"fixture").unwrap();
        let policy = shared_daemons::DaemonPaths::fixture(tmp.path());
        let uid = unsafe { libc::geteuid() };
        let listing =
            format!("41000 {uid} S 1 daemon\n41001 {uid} S 42 daemon\n41002 {uid} S 1 daemon\n");
        for allow in [true, false] {
            let scan = scan_macos_processes(
                "session",
                "runtime",
                listing.as_bytes(),
                allow.then_some(&policy),
                |pid| {
                    let mut bytes = 1i32.to_ne_bytes().to_vec();
                    bytes.extend_from_slice(if pid == 41002 {
                        b"/nonexistent/other-daemon"
                    } else {
                        executable.as_os_str().as_encoded_bytes()
                    });
                    bytes.extend_from_slice(
                        b"\0daemon\0AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0",
                    );
                    Ok(bytes)
                },
            );
            assert_eq!(scan.shared_daemons.len(), usize::from(allow));
            assert_eq!(scan.processes.len(), if allow { 2 } else { 3 });
            if allow {
                assert_eq!(scan.shared_daemons[0].pid, 41000);
            }
        }
    }

    #[test]
    fn macos_process_listing_rejects_overflow_instead_of_returning_a_prefix() {
        let mut command = ProcessCommand::new("/bin/sh");
        command.args(["-c", "printf '%1048577s' ''"]);
        let error = macos_process_listing(command).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let scan = failed_macos_process_listing(&error);
        assert!(!scan.complete);
        assert!(scan.processes.is_empty());
        assert_eq!(scan.inventory().reasons["process-list-output-limit"], 1);
        assert!(scan.inventory().skipped_processes.is_empty());
    }

    // A locally built child keeps its environment inspectable under macOS
    // SIP; platform executables may intentionally hide theirs from sysctl.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_marker_child() {
        if std::env::var_os("NILS_TEST_MARKER_CHILD").is_some() {
            thread::sleep(Duration::from_secs(30));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_platform_child_reports_redaction_as_incomplete() {
        struct PlatformChild(std::process::Child);
        impl Drop for PlatformChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let runtime = uuid::Uuid::new_v4().to_string();
        let child = PlatformChild(
            ProcessCommand::new("/bin/sleep")
                .arg("30")
                .env("AGENT_SESSION_ID", "platform-marker")
                .env("AGENT_SESSION_RUNTIME_ID", &runtime)
                .spawn()
                .unwrap(),
        );
        let mut scan = ProcessScan {
            complete: true,
            ..Default::default()
        };
        let bytes = match macos_process_arguments(
            child.0.id() as libc::pid_t,
            macos_argument_limit().unwrap(),
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                scan.read_failed(child.0.id() as libc::pid_t, &error, None);
                assert!(!scan.complete);
                assert_eq!(scan.inventory().uninspected_processes, 1);
                assert_eq!(
                    scan.inventory().reasons[if error.kind() == io::ErrorKind::PermissionDenied {
                        "permission-denied"
                    } else {
                        "process-read-failed"
                    }],
                    1
                );
                assert!(scan.processes.is_empty());
                return;
            }
        };
        let redacted = macos_environment(&bytes).is_none();
        classify_macos_environment(
            &mut scan,
            child.0.id() as libc::pid_t,
            "/bin/sleep",
            &bytes,
            ("platform-marker", &runtime),
            (false, None),
        );
        if redacted {
            assert!(!scan.complete);
            assert_eq!(scan.inventory().uninspected_processes, 1);
            assert_eq!(scan.inventory().reasons["argv-only-or-sip-redacted"], 1);
            assert!(scan.processes.is_empty());
        } else {
            // Hosts with unrestricted inspection must detect the live marker.
            assert!(scan.complete);
            assert_eq!(scan.processes.len(), 1);
            assert_eq!(scan.processes[0].pid, child.0.id() as libc::pid_t);
            assert_eq!(scan.processes[0].command, "sleep");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn delete_scan_rejects_reused_pid_instead_of_reporting_stale_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let pid = 41;
        let process = tmp.path().join(pid.to_string());
        fs::create_dir(&process).unwrap();
        fs::write(
            process.join("environ"),
            b"AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0",
        )
        .unwrap();
        fs::write(process.join("comm"), "provider\n").unwrap();
        for replacement_start in [100, 101] {
            let mut reads = 0;
            let scan = scan_linux_processes(
                "session",
                "runtime",
                tmp.path(),
                None,
                fs::read,
                |observed| {
                    assert_eq!(observed, pid);
                    reads += 1;
                    Ok(Some(LinuxProcessIdentity {
                        pid,
                        process_group_id: pid,
                        session_id: pid,
                        start_time: if reads == 1 { 100 } else { replacement_start },
                        zombie: false,
                    }))
                },
            );
            assert_eq!(reads, 2, "identity must be checked after reading markers");
            if replacement_start == 100 {
                assert_eq!(scan.processes.len(), 1);
                assert_eq!(scan.processes[0].pid, pid);
                assert_eq!(scan.processes[0].command, "provider");
            } else {
                assert!(
                    scan.processes.is_empty(),
                    "reused PID must not inherit old markers or command"
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn marker_only_survivor_refusal_identifies_escaped_scope() {
        let (tmp, context, mut record) = session_fixture();
        let recorded: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": 42000,
            "control_group": {"path": "/recorded.scope", "device": 1, "inode": 1}
        }))
        .unwrap();
        crate::persist_tmux_runtime_identity(&mut record, &recorded).unwrap();
        let pid = 41000;
        let process = tmp.path().join(pid.to_string());
        fs::create_dir(&process).unwrap();
        fs::write(
            process.join("environ"),
            format!(
                "AGENT_SESSION_ID={}\0AGENT_SESSION_RUNTIME_ID={}\0",
                record.id,
                record.runtime.as_ref().unwrap().launch_id,
            ),
        )
        .unwrap();
        fs::write(process.join("comm"), "worker\n").unwrap();
        fs::write(process.join("cgroup"), "0::/escaped.scope\n").unwrap();
        let scan = scan_linux_processes(
            &record.id,
            &record.runtime.as_ref().unwrap().launch_id,
            tmp.path(),
            None,
            fs::read,
            |observed| {
                Ok(Some(LinuxProcessIdentity {
                    pid: observed,
                    process_group_id: observed,
                    session_id: observed,
                    start_time: 12345,
                    zombie: false,
                }))
            },
        );
        let directory = session_dir(&context, &record.id);
        let error = finish_session_delete_with_scan(
            &context,
            record.clone(),
            directory.clone(),
            SessionRegistryFence::from_record(&record),
            board::CloseReason::Deleted,
            scan,
        )
        .unwrap_err();
        assert!(error.0.message.contains("41000") && error.0.message.contains("12345"));
        assert!(error.0.message.contains("session-marker/runtime-marker"));
        assert!(error.0.message.contains("/escaped.scope"));
        assert!(!error.0.message.contains("AGENT_SESSION_ID="));
        let details = error.0.details.as_ref().unwrap();
        let survivor = &details["blocking_processes"][0];
        assert_eq!(survivor["pid"], pid);
        assert_eq!(survivor["start_time"], 12345);
        assert_eq!(survivor["boundary"], "session-marker/runtime-marker");
        assert_eq!(survivor["cgroup"], "/escaped.scope");
        assert!(survivor["observed_at"].as_u64().is_some());
        let hint = error.0.hint.unwrap();
        assert!(hint.contains("41000") && hint.contains("12345"));
        assert!(hint.contains("session-marker/runtime-marker") && hint.contains("/escaped.scope"));
        assert!(directory.join("session.json").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn marker_survivor_with_unreadable_cgroup_still_refuses() {
        let (tmp, context, record) = session_fixture();
        let pid = 41001;
        let process = tmp.path().join(pid.to_string());
        fs::create_dir(&process).unwrap();
        fs::write(
            process.join("environ"),
            format!(
                "AGENT_SESSION_ID={}\0AGENT_SESSION_RUNTIME_ID={}\0",
                record.id,
                record.runtime.as_ref().unwrap().launch_id,
            ),
        )
        .unwrap();
        fs::write(process.join("comm"), "worker\n").unwrap();
        let scan = scan_linux_processes(
            &record.id,
            &record.runtime.as_ref().unwrap().launch_id,
            tmp.path(),
            None,
            fs::read,
            |observed| {
                Ok(Some(LinuxProcessIdentity {
                    pid: observed,
                    process_group_id: observed,
                    session_id: observed,
                    start_time: 12346,
                    zombie: false,
                }))
            },
        );
        let directory = session_dir(&context, &record.id);
        let error = finish_session_delete_with_scan(
            &context,
            record.clone(),
            directory.clone(),
            SessionRegistryFence::from_record(&record),
            board::CloseReason::Deleted,
            scan,
        )
        .unwrap_err();
        assert!(error.0.message.contains("cgroup unknown"));
        assert_eq!(
            error.0.details.unwrap()["blocking_processes"][0]["cgroup"],
            json!(null)
        );
        assert!(error.0.hint.unwrap().contains("cgroup unknown"));
        assert!(directory.join("session.json").exists());
    }

    #[cfg(target_os = "linux")]
    fn cache_daemon_scan(commands: &[(&str, u32, &[u8])]) -> ProcessScan {
        cache_daemon_scan_with_boundary(commands, true)
    }

    #[cfg(target_os = "linux")]
    fn cache_daemon_scan_with_boundary(
        commands: &[(&str, u32, &[u8])],
        allowed: bool,
    ) -> ProcessScan {
        let tmp = tempfile::tempdir().unwrap();
        let package = tmp.path().join("package");
        fs::create_dir(&package).unwrap();
        let policy = shared_daemons::DaemonPaths::fixture(&package);
        for (index, (executable, parent, arguments)) in commands.iter().enumerate() {
            let pid = 41000 + index;
            let process = tmp.path().join(pid.to_string());
            fs::create_dir(&process).unwrap();
            let mut environment =
                b"AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0".to_vec();
            if *executable == "/opt/bin/sccache" {
                environment.extend_from_slice(b"SCCACHE_START_SERVER=1\0");
            }
            fs::write(process.join("environ"), environment).unwrap();
            fs::write(
                process.join("comm"),
                std::path::Path::new(executable)
                    .file_name()
                    .unwrap()
                    .as_encoded_bytes(),
            )
            .unwrap();
            fs::write(
                process.join("stat"),
                format!("{pid} (sccache) S {parent} 0 0"),
            )
            .unwrap();
            fs::write(process.join("cmdline"), arguments).unwrap();
            let name = Path::new(executable).file_name().unwrap().to_str().unwrap();
            let target = if shared_daemons::is_gnupg(name) {
                let target = package.join(name);
                fs::write(&target, b"fixture").unwrap();
                target
            } else {
                PathBuf::from(*executable)
            };
            std::os::unix::fs::symlink(target, process.join("exe")).unwrap();
        }
        scan_linux_processes(
            "session",
            "runtime",
            tmp.path(),
            allowed.then_some(&policy),
            fs::read,
            |pid| {
                Ok(Some(LinuxProcessIdentity {
                    pid,
                    process_group_id: pid,
                    session_id: pid,
                    start_time: 100,
                    zombie: false,
                }))
            },
        )
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shared_cache_daemon_allows_delete_and_reports_retention() {
        let scan = cache_daemon_scan(&[("/opt/bin/sccache", 1, b"/opt/bin/sccache\0")]);
        assert!(
            scan.processes.is_empty(),
            "shared daemon must not block deletion"
        );
        let (_tmp, context, record) = session_fixture();
        let directory = session_dir(&context, &record.id);
        let result = finish_session_delete_with_scan(
            &context,
            record.clone(),
            directory.clone(),
            SessionRegistryFence::from_record(&record),
            board::CloseReason::Deleted,
            scan,
        )
        .unwrap();
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(
            value["process_inventory"]["retained_shared_daemons"][0],
            json!({"pid": 41000, "command": "sccache", "reason": "shared-daemon-retained"})
        );
        assert!(render_delete_text(&result).contains("shared-daemon-retained: 41000 sccache"));
        assert!(!directory.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn renamed_daemon_copy_remains_a_blocking_survivor() {
        let tmp = tempfile::tempdir().unwrap();
        let package = tmp.path().join("package");
        fs::create_dir(&package).unwrap();
        let executable = tmp.path().join("dirmngr");
        fs::write(&executable, b"fixture").unwrap();
        let process = tmp.path().join("41000");
        fs::create_dir(&process).unwrap();
        fs::write(
            process.join("environ"),
            b"AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0",
        )
        .unwrap();
        fs::write(process.join("comm"), "dirmngr\n").unwrap();
        fs::write(process.join("stat"), "41000 (dirmngr) S 1 0 0").unwrap();
        std::os::unix::fs::symlink(executable, process.join("exe")).unwrap();
        let policy = shared_daemons::DaemonPaths::fixture(&package);
        let scan = scan_linux_processes(
            "session",
            "runtime",
            tmp.path(),
            Some(&policy),
            fs::read,
            |pid| {
                Ok(Some(LinuxProcessIdentity {
                    pid,
                    process_group_id: pid,
                    session_id: pid,
                    start_time: 100,
                    zombie: false,
                }))
            },
        );
        let (_tmp, context, record) = session_fixture();
        let error = finish_session_delete_with_scan(
            &context,
            record.clone(),
            session_dir(&context, &record.id),
            SessionRegistryFence::from_record(&record),
            board::CloseReason::Deleted,
            scan,
        )
        .unwrap_err();
        assert!(error.0.message.contains("surviving processes"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn marker_only_boundary_rejects_recorded_cgroup_and_unreadable_identity() {
        let (_tmp, _context, mut record) = session_fixture();
        let mut identity: crate::TmuxRuntimeIdentity = serde_json::from_value(json!({
            "session_id": "$91", "pane_id": "%91", "pane_pid": 42000,
            "control_group": {"path": "/tmux-spawn-11111111-1111-4111-8111-111111111111.scope", "device": 1, "inode": 1}
        }))
        .unwrap();
        identity.launch_id = record
            .runtime
            .as_ref()
            .map(|runtime| runtime.launch_id.clone());
        let mut no_group = identity.clone();
        no_group.control_group = None;
        crate::persist_tmux_runtime_identity(&mut record, &no_group).unwrap();
        assert!(marker_only_boundary(&record));
        crate::persist_tmux_runtime_identity(&mut record, &identity).unwrap();
        assert!(
            persisted_tmux_runtime_identity(&record)
                .unwrap()
                .unwrap()
                .control_group
                .is_some()
        );
        assert!(!marker_only_boundary(&record));
        assert_eq!(
            cache_daemon_scan_with_boundary(
                &[("/usr/bin/dirmngr", 1, b"dirmngr\0")],
                marker_only_boundary(&record)
            )
            .processes
            .len(),
            1
        );
        record.extra.insert(
            crate::DELETE_TMUX_IDENTITY_KEY.to_owned(),
            json!("unreadable"),
        );
        assert!(!marker_only_boundary(&record));
        assert_eq!(
            cache_daemon_scan_with_boundary(
                &[("/usr/bin/dirmngr", 1, b"dirmngr\0")],
                marker_only_boundary(&record)
            )
            .processes
            .len(),
            1
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shared_gnupg_daemon_allows_delete_and_reports_retention() {
        for name in ["gpg-agent", "dirmngr", "keyboxd"] {
            let executable = format!("/usr/bin/{name}");
            let scan = cache_daemon_scan(&[(&executable, 1, b"daemon\0--daemon\0")]);
            let (_tmp, context, record) = session_fixture();
            let directory = session_dir(&context, &record.id);
            let result = finish_session_delete_with_scan(
                &context,
                record.clone(),
                directory,
                SessionRegistryFence::from_record(&record),
                board::CloseReason::Deleted,
                scan,
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(result).unwrap()["process_inventory"]["retained_shared_daemons"]
                    [0],
                json!({"pid": 41000, "command": name, "reason": "shared-daemon-retained"})
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shared_cache_daemon_does_not_hide_other_survivors() {
        for candidate in [
            ("/opt/bin/worker", 1, b"worker\0".as_slice()),
            (
                "/opt/bin/unlisted-daemon",
                1,
                b"unlisted-daemon\0".as_slice(),
            ),
            ("/usr/bin/dirmngr", 42, b"dirmngr\0".as_slice()),
            ("/work/sccache", 1, b"sccache\0".as_slice()),
            ("/opt/bin/sccache", 42, b"sccache\0".as_slice()),
            ("/opt/bin/sccache", 1, b"sccache\0rustc\0".as_slice()),
        ] {
            let scan = cache_daemon_scan(&[("/opt/bin/sccache", 1, b"sccache\0"), candidate]);
            assert_eq!(scan.processes.len(), 1);
            assert_eq!(scan.processes[0].pid, 41001);
            let (_tmp, context, record) = session_fixture();
            let directory = session_dir(&context, &record.id);
            let error = finish_session_delete_with_scan(
                &context,
                record.clone(),
                directory.clone(),
                SessionRegistryFence::from_record(&record),
                board::CloseReason::Deleted,
                scan,
            )
            .unwrap_err();
            assert!(error.0.message.contains("surviving processes"));
            let details = error.0.details.unwrap();
            assert_eq!(details["blocking_processes"].as_array().unwrap().len(), 1);
            assert_eq!(
                details["process_inventory"]["retained_shared_daemons"][0]["reason"],
                "shared-daemon-retained"
            );
            assert!(directory.join("session.json").exists());
        }
    }

    #[test]
    fn runtime_markers_require_exact_values_and_both_names() {
        assert!(matches_runtime(
            b"AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0",
            "session",
            "runtime"
        ));
        assert!(!matches_runtime(
            b"AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime-other\0",
            "session",
            "runtime"
        ));
        assert!(!matches_runtime(
            b"AGENT_SESSION_RUNTIME_ID=runtime\0",
            "session",
            "runtime"
        ));
        assert_eq!(command_name("/usr/bin/provider\n"), "provider");
    }

    #[test]
    fn macos_procargs_skips_executable_padding_and_all_arguments() {
        let mut bytes = 2i32.to_ne_bytes().to_vec();
        bytes.extend_from_slice(b"/bin/provider\0\0\0provider\0AGENT_SESSION_ID=argument\0AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0");
        assert_eq!(
            macos_environment(&bytes).unwrap(),
            b"AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0"
        );
        assert!(matches_runtime(
            macos_environment(&bytes).unwrap(),
            "session",
            "runtime"
        ));
        assert!(!matches_runtime(
            macos_environment(&bytes).unwrap(),
            "argument",
            "runtime"
        ));
        assert!(macos_environment(&[0, 0]).is_none());
        let mut omitted = 1i32.to_ne_bytes().to_vec();
        omitted.extend_from_slice(b"/bin/provider\0\0provider\0");
        assert!(macos_environment(&omitted).is_none());
    }

    #[test]
    fn macos_process_inventory_distinguishes_redacted_and_readable_environments() {
        for environment in [
            None,
            Some("OTHER=value\0"),
            Some("AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0"),
        ] {
            let mut bytes = 1i32.to_ne_bytes().to_vec();
            bytes.extend_from_slice(b"/bin/provider\0\0provider\0");
            if let Some(environment) = environment {
                bytes.extend_from_slice(environment.as_bytes());
            }
            let mut scan = ProcessScan {
                complete: true,
                ..Default::default()
            };
            classify_macos_environment(
                &mut scan,
                41,
                "/bin/provider",
                &bytes,
                ("session", "runtime"),
                (false, None),
            );
            let inventory = scan.inventory();
            if let Some(environment) = environment {
                assert_eq!(inventory.complete, true);
                assert_eq!(inventory.inspected_processes, 1);
                assert_eq!(inventory.uninspected_processes, 0);
                assert!(inventory.reasons.is_empty());
                let marked = environment.starts_with("AGENT_SESSION_ID=");
                assert_eq!(scan.processes.len(), usize::from(marked));
                if marked {
                    assert_eq!(scan.processes[0].command, "provider");
                }
            } else {
                assert_eq!(inventory.complete, false);
                assert_eq!(inventory.inspected_processes, 0);
                assert_eq!(inventory.uninspected_processes, 1);
                assert_eq!(inventory.reasons["argv-only-or-sip-redacted"], 1);
                let value = serde_json::to_value(&inventory).unwrap();
                assert_eq!(
                    value["skipped_processes"],
                    json!([{"pid": 41, "reason": "argv-only-or-sip-redacted", "membership": "unknown"}])
                );
                assert!(scan.processes.is_empty());
            }
        }
    }
    fn session_fixture() -> (tempfile::TempDir, CliContext, SessionRecord) {
        let tmp = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let record = create_record(RecordRequest {
            context: &context,
            agent: AgentKind::Claude,
            mode: "interactive",
            coordination_mode: cli::CoordinationMode::Advisory,
            title: None,
            title_state: None,
            explicit_id: Some("detached-survivor"),
            cwd: tmp.path(),
            prompt: None,
            log_file_name: None,
            provider_resume: None,
            agent_args: Vec::new(),
            agent_bin: None,
        })
        .unwrap()
        .record;
        (tmp, context, record)
    }

    #[test]
    fn delete_text_describes_verified_stop_instead_of_a_kill_command() {
        let result = DeleteResult {
            recovery: None,
            children: None,
            termination_scope: "recorded-boundaries",
            process_inventory: super::ProcessInventory {
                complete: true,
                ..Default::default()
            },
            id: "stopped-session".to_string(),
            tmux_session: "hs-codex-stopped-session".to_string(),
            killed: true,
            deleted: true,
            session_dir: "/state/sessions/stopped-session".to_string(),
            cleanup_pending: false,
            registry_fence: SessionRegistryFence {
                session_id: "stopped-session".to_string(),
                tmux_session: "hs-codex-stopped-session".to_string(),
                runtime_launch_id: None,
                runtime_generation: None,
            },
        };

        assert_eq!(
            render_delete_text(&result),
            "deleted stopped-session (tmux stopped: yes)\n"
        );
    }

    #[test]
    fn delete_incomplete_inventory_success_is_explicit_in_json_and_text() {
        let (tmp, context, record) = session_fixture();
        let directory = session_dir(&context, &record.id);
        fs::write(
            context.state_dir.join("admission.json"),
            br#"{"max_active_sessions":1}"#,
        )
        .unwrap();
        let tmux = tmp.path().join("tmux");
        let _running =
            tmux_probe_fixture::install_status(&tmux, tmux_probe_fixture::Status::Running);
        let capacity = || {
            let (snapshot, _) = admission::snapshot(&context, Some(&tmux)).unwrap();
            serde_json::to_value(snapshot).unwrap()
        };
        assert_eq!(capacity()["active_sessions"], 1);
        assert_eq!(
            admission::reserve(&context, Some(&tmux), None)
                .err()
                .unwrap()
                .code(),
            "session-capacity-exceeded"
        );
        let mut scan = ProcessScan {
            complete: true,
            inspected: 3,
            ..Default::default()
        };
        scan.read_failed(42, &io::Error::from(io::ErrorKind::PermissionDenied), None);
        scan.skip(41, "argv-only-or-sip-redacted", None);
        let result = finish_session_delete_with_scan(
            &context,
            record.clone(),
            directory.clone(),
            SessionRegistryFence::from_record(&record),
            board::CloseReason::Deleted,
            scan,
        )
        .unwrap();
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["termination_scope"], "recorded-boundaries");
        assert_eq!(value["process_inventory"]["complete"], false);
        assert_eq!(value["process_inventory"]["inspected_processes"], 3);
        assert_eq!(value["process_inventory"]["uninspected_processes"], 2);
        assert_eq!(
            value["process_inventory"]["reasons"]["permission-denied"],
            1
        );
        assert_eq!(
            value["process_inventory"]["reasons"]["argv-only-or-sip-redacted"],
            1
        );
        let text = render_delete_text(&result);
        assert!(text.contains("process inventory incomplete"));
        assert!(text.contains("permission-denied: 1"));
        assert!(text.contains("process_inventory.skipped_processes"));
        assert_eq!(
            value["process_inventory"]["skipped_processes"][0]["pid"],
            41
        );
        assert_eq!(
            value["process_inventory"]["skipped_processes"][1]["pid"],
            42
        );
        assert!(text.contains("additional processes may remain"));
        assert!(result.deleted);
        assert!(result.killed);
        assert!(!directory.join("session.json").exists());
        assert_eq!(capacity()["active_sessions"], 0);
        // Admission owns this assertion. Process termination is covered by the
        // teardown tests; an injected inventory avoids unrelated host processes.
        let replacement = admission::create_record_with_lineage(
            RecordRequest {
                context: &context,
                agent: AgentKind::Claude,
                mode: "interactive",
                coordination_mode: cli::CoordinationMode::Advisory,
                title: None,
                title_state: None,
                explicit_id: Some("replacement"),
                cwd: tmp.path(),
                prompt: None,
                log_file_name: None,
                provider_resume: None,
                agent_args: Vec::new(),
                agent_bin: None,
            },
            None,
            None,
            None,
            Some(&tmux),
            None,
        )
        .unwrap();
        assert_eq!(replacement.record.id, "replacement");
        drop(replacement);
        assert_eq!(capacity()["active_sessions"], 1);
    }

    #[test]
    fn delete_incomplete_inventory_preserves_retry_for_unobserved_failures() {
        let (_tmp, _context, record) = session_fixture();
        let mut scan = ProcessScan::default();
        scan.read_failed(42, &io::Error::from(io::ErrorKind::PermissionDenied), None);
        let error = termination_error_with_scan(
            &record,
            SessionTerminationFailure::VerificationFailed,
            SessionTerminationOperation::Delete,
            scan,
        );
        let details = error.0.details.unwrap();
        assert_eq!(details["retryable"], true);
        assert_eq!(details["action"], "retry-delete");
        assert_eq!(details["process_inventory"]["complete"], false);
        assert_eq!(details["process_inventory"]["uninspected_processes"], 1);
        assert_eq!(
            details["process_inventory"]["skipped_processes"],
            json!([{
                "pid": 42, "reason": "permission-denied", "membership": "unknown"
            }])
        );
        assert_eq!(
            details["process_inventory"]["reasons"]["permission-denied"],
            1
        );
        assert!(error.0.hint.unwrap().contains("permission-denied: 1"));
    }

    #[test]
    fn ordinary_delete_retains_state_after_pane_stop_when_detached_markers_survive() {
        struct Survivor(std::process::Child);
        impl Drop for Survivor {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let (_tmp, context, record) = session_fixture();
        let directory = session_dir(&context, &record.id);
        let fence = SessionRegistryFence::from_record(&record);
        #[cfg(not(target_os = "macos"))]
        let mut command = {
            let mut command = ProcessCommand::new("sleep");
            command.arg("30");
            command
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = ProcessCommand::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "delete_recovery::tests::macos_marker_child"])
                .env("NILS_TEST_MARKER_CHILD", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command
        };
        command.env("AGENT_SESSION_ID", &record.id).env(
            "AGENT_SESSION_RUNTIME_ID",
            &record.runtime.as_ref().unwrap().launch_id,
        );
        // Detach from the caller's POSIX session before exec. The fixture owns
        // the child handle and always reaps it, including on assertion failure.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let mut survivor = Survivor(command.spawn().unwrap());
        let error = finish_session_delete(
            &context,
            record,
            directory.clone(),
            fence,
            board::CloseReason::Deleted,
        )
        .unwrap_err();
        assert_eq!(error.code(), "session-termination-failed");
        let details = error.0.details.unwrap();
        assert_eq!(details["reason"], "process-still-running");
        assert_eq!(details["retryable"], false);
        assert!(
            details["blocking_processes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|process| process["pid"] == survivor.0.id()
                    && process["command"]
                        .as_str()
                        .is_some_and(|name| !name.is_empty()))
        );
        assert!(directory.join("session.json").exists());
        assert!(survivor.0.try_wait().unwrap().is_none());
    }
}

#[derive(Debug, Serialize)]
pub struct DeleteResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<issuance::Outcome>,
    /// The children check of a user delete or archive
    /// (`session-lineage-work-v2`); absent on internal cleanup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<lineage::ChildrenCheck>,
    pub(super) id: String,
    pub(super) tmux_session: String,
    pub(super) killed: bool,
    pub deleted: bool,
    pub termination_scope: &'static str,
    pub process_inventory: ProcessInventory,
    pub(super) session_dir: String,
    #[serde(skip)]
    pub cleanup_pending: bool,
    #[serde(skip)]
    pub(super) registry_fence: SessionRegistryFence,
}

pub(super) fn render_delete_text(result: &DeleteResult) -> String {
    let mut text = format!(
        "deleted {} (tmux stopped: {})\n",
        result.id,
        if result.killed { "yes" } else { "no" }
    );
    match result.recovery {
        Some(issuance::Outcome::Published) => text.push_str("recovery evidence published\n"),
        Some(issuance::Outcome::Unavailable { .. }) => text.push_str("recovery unavailable\n"),
        None => {}
    }
    for child in result
        .children
        .iter()
        .flat_map(|children| &children.orphaned)
    {
        text.push_str(&format!("orphaned child: {}\n", child.session_id));
    }
    text.push_str(&shared_daemons::render_retained(&result.process_inventory));
    text.push_str(&inventory_warning(&result.process_inventory));
    text
}
