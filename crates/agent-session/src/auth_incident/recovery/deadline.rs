//! The explicit result of a recovery that passed its deadline undecided.
use super::*;

/// The quarantine holds and no controller decides it soon. The receipt's
/// `last_reason` names the condition; recovery keeps watching for its end.
pub(in crate::auth_incident) const RESULT: &str = "recovery_deadline";

pub(in crate::auth_incident) fn tick(
    context: &CliContext,
    expected: &SessionRecord,
    now: i64,
) -> Result<(), CliError> {
    if !read(context, expected)?
        .incidents
        .iter()
        .any(|incident| undecided(incident, expected, now))
    {
        return Ok(());
    }
    let _lock = crate::acquire_session_record_lock_timed(
        context,
        &expected.id,
        Duration::from_millis(250),
    )?;
    let record = crate::load_session_record(context, &expected.id)?;
    let mut store = read(context, &record)?;
    let mut changed = false;
    for incident in &mut store.incidents {
        if undecided(incident, &record, now) {
            incident.settle(PATH_CONTROLLER, RESULT, &jiff::Timestamp::now().to_string());
            changed = true;
        }
    }
    if changed {
        save(context, &record, &store)?;
    }
    Ok(())
}

fn undecided(incident: &AuthIncident, record: &SessionRecord, now: i64) -> bool {
    same_runtime(incident, record)
        && incident.status == "auth_failed"
        && incident.recovery_result.is_none()
        && incident.same_account_recovery.as_ref().is_some_and(|r| {
            now >= r.deadline_epoch && matches!(r.state.as_str(), "deferred_until_idle" | "blocked")
        })
        && !super::super::failover::pending(incident, record, now)
}
