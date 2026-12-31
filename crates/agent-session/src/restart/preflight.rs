//! Read-only admission under the record lock, before input or stop intent.
use super::*;
use crate::process_observation::inventory;

pub(super) fn check(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<(), CliError> {
    let unknown = || {
        refusal(
            "restart-boundary-unverified",
            "restart refused before stopping: incomplete process inventory or unverified pane identity",
            record,
        )
    };
    let Some(identity) = crate::persisted_tmux_runtime_identity(record).map_err(|_| unknown())?
    else {
        return Ok(());
    };
    let Some(group) = &identity.control_group else {
        return Ok(());
    };
    if crate::persisted_tmux_termination_state(record)
        .map_err(|_| unknown())?
        .is_some()
    {
        return Err(refusal(
            "restart-boundary-unverified",
            "restart refused before stopping: an interrupted termination requires recovery",
            record,
        ));
    }
    if !crate::tmux_pane_identity_matches(
        tmux,
        record,
        &identity.session_id,
        &identity.pane_id,
        identity.pane_pid,
        crate::DELETE_TERMINATION_PROBE_TIMEOUT,
    ) {
        // Recovery can re-enter after a committed stop. The stop verifier
        // still owns clearance of the old boundary before any relaunch.
        return match resume_tmux_status(tmux, record) {
            ResumeStatus::Stopped => Ok(()),
            _ => Err(unknown()),
        };
    }
    #[cfg(not(test))]
    let _ = context;
    #[cfg(test)]
    let fixture = context.state_dir.join("cgroup");
    let root = Path::new("/sys/fs/cgroup");
    #[cfg(test)]
    let root = if fixture.is_dir() { &fixture } else { root };
    let scan = inventory::scan(group, root);
    if !scan.complete {
        return Err(unknown());
    }
    let session = scan.pane_session(&identity).ok_or_else(unknown)?;
    let detached: Vec<_> = scan
        .members
        .iter()
        .filter(|m| m.detached_from(session))
        .collect();
    if detached.is_empty() {
        return Ok(());
    }
    let names = detached
        .iter()
        .map(|m| m.describe())
        .collect::<Vec<_>>()
        .join("; ");
    let blockers: Vec<_> = detached
        .iter()
        .map(|m| json!({"pid":m.pid,"command":m.command}))
        .collect();
    Err(CliError::runtime(
        "restart-detached-processes",
        format!(
            "restart refused before stopping: detached processes in the session boundary: {names}. For SSH masters, use ssh -O stop and wait for existing connections to finish before retrying"
        ),
        Some(json!({"id":record.id,"blockers":blockers})),
    ))
}
