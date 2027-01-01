use super::*;
use crate::activity::{Confidence, SourceKind, TurnPhase};
use crate::codex_app_server::{self, guarded};

mod agy;
pub(crate) mod claude;
pub(crate) use claude::require_native_idle as require_claude_native_idle;

pub(super) fn delete_if_idle(
    context: &CliContext,
    args: &cli::DeleteArgs,
) -> Result<DeleteResult, CliError> {
    let machine = board::machine_identity(None, context);
    let children = lineage::guard_children(context, &machine, &args.id, args.orphan_children)?;
    let observed = load_session_record(context, &args.id)?;
    let recovery = issuance::lock(context, &observed)?;
    let _record_lock = acquire_session_record_lock(context, &observed.id)?;
    let record = load_session_record(context, &observed.id)?;
    let expected = args.expected_incarnation.as_deref().unwrap_or_default();
    let actual = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str())
        .filter(|incarnation| !incarnation.is_empty());
    if actual != Some(expected) || ensure_same_session_identity(&observed, &record).is_err() {
        return Err(CliError::data(
            "session-incarnation-conflict",
            "session runtime changed before conditional delete",
            Some(json!({
                "id": record.id,
                "expected_session_incarnation": expected,
                "actual_session_incarnation": actual,
            })),
        ));
    }

    let tmux = resolve_tmux_bin(args.tmux_bin.as_deref());
    require_running(context, &record, &tmux)?;
    let claude = record.agent == "claude"
        && !crate::claude_structured::is_ours(&record)
        && record.runtime.as_ref().is_some_and(|r| r.kind == "tmux");
    let agy = crate::agy::retire::supported(&record);
    if record.mode != "interactive"
        || !(claude || agy || codex_app_server::retirement::supported(context, &record))
    {
        return Err(CliError::data(
            "session-idle-delete-unsupported",
            match record.agent.as_str() {
                "claude" => "conditional idle deletion requires a managed Claude terminal".into(),
                "codex" => "conditional idle deletion requires a live managed Codex proxy".into(),
                "agy" => "conditional idle deletion requires an agy bridge that can hold its idle state; stop the session and resume it on the newer version first".into(),
                agent => format!("conditional idle deletion does not support provider {agent}"),
            },
            Some(json!({"id": record.id})),
        ));
    }
    if persisted_tmux_termination_state(&record)
        .map_err(|_| unknown(&record))?
        .is_some()
    {
        return Err(CliError::runtime(
            "session-termination-in-progress",
            "conditional deletion must recover interrupted termination before removing session state",
            Some(json!({"id": record.id, "action": "retry-delete", "retryable": true})),
        ));
    }

    // The receiver's lifecycle lock serializes both local and relayed message
    // admission, including after the registry snapshot is closed for teardown.
    if args.if_unread_empty {
        coordination::unread::check(context, &record.id, false, "retry_conditional_delete")?;
    }
    ensure_session_lifecycle_mutation_allowed(context, &record)?;

    // The proxy and hook writers can acquire their gates before lifecycle.
    // Probe those gates without waiting while holding lifecycle.
    let (_provider, _requests, _activity, claude_guard, agy_guard) = if claude {
        (
            None,
            None,
            None,
            Some(claude::acquire(context, &record, &tmux)?),
            None,
        )
    } else if agy {
        (
            None,
            None,
            None,
            None,
            Some(agy::acquire(context, &record)?),
        )
    } else {
        let provider = codex_app_server::acquire_account_mutation_gate(context, &record.id)
            .map_err(|error| {
                if error.code() == "codex-account-session-busy" {
                    active(&record, "working")
                } else {
                    unknown(&record)
                }
            })?;
        let requests = codex_app_server::retirement::probe_requests(context, &record)
            .map_err(|_| unknown(&record))?
            .ok_or_else(|| active(&record, "working"))?;
        let activity = acquire_activity(context, &record)?;
        if activity::pending::unsettled(context, &record).ok_or_else(|| unknown(&record))? {
            return Err(active(&record, "provider-event-pending"));
        }
        require_waiting(
            &record,
            activity::controller_state_for_record(context, &record),
        )?;
        let deadline = Instant::now() + crate::send::guarded_hold_budget(&record, false);
        require_codex_idle(&record, deadline)?;
        check_composer(context, &record, &tmux, deadline)?;
        (Some(provider), Some(requests), Some(activity), None, None)
    };

    let session_dir = resolve_session_record_path(context, &record.id)?.session_dir;
    // A scoped MCP server can still belong to the verified Codex process
    // session. Keep the idle fences held through the same pinned teardown
    // as explicit recovery, without retrying against a fresh snapshot.
    let teardown = if cfg!(target_os = "linux") && record.agent == "codex" {
        DeleteSessionOptions::recover_split_scope
    } else {
        DeleteSessionOptions::regular
    };
    let options = teardown(
        PANE_INPUT_COMMAND_TIMEOUT,
        DELETE_TERMINATION_VERIFY_TIMEOUT,
        board::CloseReason::Deleted,
    );
    if let Some(guard) = &claude_guard {
        guard.check_before_teardown(&tmux, &record)?;
    }
    if let Some(guard) = &agy_guard {
        guard.check_before_teardown(context, &record)?;
    }
    recovery.recheck(&record)?;
    let (prepared, mut deleted) = delete_session_locked_with_timeouts_and_prepare(
        context,
        record.clone(),
        session_dir,
        &tmux,
        options,
        |after| {
            if let Some(guard) = &agy_guard {
                guard.verify_workers_ended(after)?;
            }
            recovery.prepare_idle(context, &record, after, &tmux)
        },
    )?;
    recovery.finish(context, prepared, &mut deleted);
    deleted.children = Some(children);
    Ok(deleted)
}

pub(crate) fn require_running(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<(), CliError> {
    match session_status(context, tmux, record).as_str() {
        "running" => Ok(()),
        "stopped" => Err(active(record, "stopped")),
        _ => Err(unknown(record)),
    }
}

struct ActivityFence {
    _activity: activity::ActivityLock,
    _ingress: fs::File,
}

fn acquire_activity(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<ActivityFence, CliError> {
    let activity = activity::acquire_coordination_activity_lock(context, &record.id)
        .map_err(|_| unknown(record))?;
    let ingress = activity::pending::probe_lock(context, &record.id)
        .map_err(|_| unknown(record))?
        .ok_or_else(|| active(record, "provider-event-pending"))?;
    // Each provider then judges unsettled events itself: Claude treats a Stop
    // with an observed native idle proof as settled, Codex does not.
    Ok(ActivityFence {
        _activity: activity,
        _ingress: ingress,
    })
}

fn check_composer(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    deadline: Instant,
) -> Result<(), CliError> {
    send_guard::Admission {
        stopped_idle: &Default::default(),
        context,
        record,
        args: &send_guard::GuardArgs {
            require_empty_composer: true,
            ..Default::default()
        },
        tmux_bin: tmux,
        verify_composer: false,
        deadline,
    }
    .check_preserving_draft("admission")
    .map_err(|error| match error.code() {
        "send-composer-not-empty" | "send-composer-unobservable" => error,
        _ => unknown(record),
    })
}

fn require_codex_idle(record: &SessionRecord, deadline: Instant) -> Result<(), CliError> {
    let thread = guarded::Client::connect(record, deadline)
        .and_then(|mut client| client.idle_thread(false))
        .map_err(|error| match error {
            guarded::Error::NotIdle => active(record, "working"),
            _ => unknown(record),
        })?;
    // Guarded sends also admit a loaded thread in systemError. Retirement
    // requires the provider's explicit idle status.
    if thread
        .pointer("/thread/status/type")
        .and_then(Value::as_str)
        != Some("idle")
    {
        return Err(unknown(record));
    }
    Ok(())
}

fn require_waiting(
    record: &SessionRecord,
    state: Option<activity::TurnState>,
) -> Result<(), CliError> {
    let state = state.ok_or_else(|| unknown(record))?;
    match state.phase {
        TurnPhase::Waiting
            if state.current_turn.is_none()
                && state.source.kind == SourceKind::ProviderHook
                && state.source.confidence == Confidence::Authoritative =>
        {
            Ok(())
        }
        TurnPhase::Working | TurnPhase::NeedsInput | TurnPhase::Starting => {
            Err(active(record, "working"))
        }
        _ => Err(unknown(record)),
    }
}

/// The refusal names the failed predicate; `state` carries the same slug.
fn active(record: &SessionRecord, state: &str) -> CliError {
    let message = match state {
        "working" => "session is not idle: a turn is in progress",
        "provider-event-pending" => "session is not idle: a provider event is still being recorded",
        "completion-evidence-pending" => {
            "session is not idle: its last turn has no native idle proof yet"
        }
        "provider-tool-pending" => "session is not idle: a provider tool call is still open",
        "permission-prompt" => "session is not idle: a permission prompt is waiting",
        "needs-input" => "session is not idle: the provider is waiting for input",
        "stopped" => "session is not idle: its runtime is stopped",
        _ => "session is not a running, idle runtime",
    };
    CliError::data(
        "session-state-mismatch",
        message,
        Some(json!({"id": record.id, "state": state})),
    )
}

fn unknown(record: &SessionRecord) -> CliError {
    CliError::runtime(
        "session-status-unknown",
        "running session idleness could not be verified",
        Some(json!({"id": record.id, "state": "unknown"})),
    )
}
