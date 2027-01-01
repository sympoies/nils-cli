//! Linux restarts share the stop journal and boot bookkeeping, but cannot
//! freeze or signal a spawn scope, even if it was clear at admission.
#[cfg(target_os = "linux")]
use super::*;
#[cfg(not(target_os = "linux"))]
pub(crate) use crate::stop_session_runtime_locked as stop_locked;

// A tmux hangup can leave the attached provider finishing its own shutdown.
#[cfg(target_os = "linux")]
const RESTART_TERMINATION_VERIFY_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(target_os = "linux")]
pub(crate) fn stop_locked(
    context: &CliContext,
    record: &mut SessionRecord,
    tmux: &Path,
) -> Result<(), CliError> {
    let id = record.id.clone();
    lifecycle::attempt(context, &id, "stop", || {
        ensure_session_lifecycle_mutation_allowed(context, record)?;
        runtime_environment::boot_recovery::mark_stopped(context, record)?;
        let mut options = TmuxOptions::regular(
            (
                PANE_INPUT_COMMAND_TIMEOUT,
                RESTART_TERMINATION_VERIFY_TIMEOUT,
            ),
            true,
        );
        options.restart = true;
        split_scope::terminate_tmux_session_inner(context, record, tmux, None, options).map_err(
            |reason| {
                session_termination_error(record, reason, SessionTerminationOperation::RuntimeStop)
            },
        )
    })
}
