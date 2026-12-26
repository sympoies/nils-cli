//! One message for a failed turn whose session only background work keeps busy.
//! The running process can already use the verified publication, while a
//! restart would end that work.
use super::*;
use crate::SessionRecordLock;
use crate::send_guard::key;

/// The receipt's reason while only background work holds the restart back.
const BACKGROUND_WORK: &str = "background_work";

/// Name background work as the deferral's reason, and report whether the
/// continuation may be sent now.
pub(super) fn admit(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    receipt: &mut Receipt,
) -> bool {
    if receipt.last_reason.as_deref() != Some("working") {
        return false;
    }
    let Some(composer_empty) = idle::claude::beside_background_work(context, record, tmux) else {
        return false;
    };
    receipt.last_reason = Some(BACKGROUND_WORK.into());
    composer_empty && receipt.continuation.is_none()
}

/// Send the continuation at most once. The durable send claim is keyed by
/// runtime and publication: it survives a crash before the receipt is saved,
/// and a later incident of a process that already had this publication cannot
/// start a loop.
pub(super) fn submit(
    context: &CliContext,
    record: &SessionRecord,
    incident_id: &str,
    receipt: &Receipt,
    lock: SessionRecordLock,
    tmux: &Path,
) -> Result<(), CliError> {
    let (Some(runtime), Some(publication)) = (&record.runtime, &receipt.replacement) else {
        return Ok(());
    };
    let key = format!(
        "auth-continuation-{}-{}",
        runtime.launch_id, publication.snapshot_id
    );
    let claimed = || key::check(context, record, Some(&key)).is_err();
    let outcome = if claimed() {
        drop(lock);
        "unknown"
    } else {
        match crate::send::daemon_notice::send_auth_continuation(context, record, lock, &key, tmux)
        {
            Ok(()) => "submitted",
            // Refused before the claim, so nothing was sent. A later tick may try.
            Err(_) if !claimed() => return Ok(()),
            Err(_) => "unknown",
        }
    };
    // The send released the record lock for provider hooks. Add only this
    // field to whatever they committed meanwhile.
    let _lock =
        crate::acquire_session_record_lock_timed(context, &record.id, Duration::from_millis(250))?;
    let current = crate::load_session_record(context, &record.id)?;
    let mut store = read(context, &current)?;
    if let Some(stored) = store
        .incidents
        .iter_mut()
        .find(|incident| incident.incident_id == incident_id)
        .and_then(|incident| incident.same_account_recovery.as_mut())
        .filter(|stored| stored.operation_id == receipt.operation_id)
    {
        stored.continuation = Some(outcome.into());
        save(context, &current, &store)?;
    }
    Ok(())
}
