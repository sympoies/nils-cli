use super::{ActivityFence, acquire_activity, active, require_waiting, unknown};
use crate::activity::{pending, state_view::bound_provider_state};
use crate::agy::retire;
use crate::{
    CliContext, CliError, DELETE_TERMINATION_VERIFY_POLL_INTERVAL,
    DELETE_TERMINATION_VERIFY_TIMEOUT, SessionRecord, SessionTerminationFailure,
    SessionTerminationOperation, TmuxProcessIdentity, session_termination_error,
};
use std::{thread, time::Instant};

/// Held under the caller's session record lock through verified teardown.
/// The agy pane is read-only, so there is no composer to check.
pub(super) struct Guard {
    reservation: retire::Reservation,
    _activity: ActivityFence,
    workers: Vec<TmuxProcessIdentity>,
}

pub(super) fn acquire(context: &CliContext, record: &SessionRecord) -> Result<Guard, CliError> {
    // The bridge comes first: activity is recorded after the fact, so it can
    // still say waiting while the bridge has begun a turn.
    let reservation = retire::reserve(context, record)
        .map_err(|_| unknown(record))?
        .ok_or_else(|| active(record, "working"))?;
    let activity = acquire_activity(context, record)?;
    if pending::unsettled(context, record).ok_or_else(|| unknown(record))? {
        return Err(active(record, "provider-event-pending"));
    }
    require_waiting(record, bound_provider_state(context, record))?;
    let workers = retire::workers(record).ok_or_else(|| unknown(record))?;
    Ok(Guard {
        reservation,
        _activity: activity,
        workers,
    })
}

impl Guard {
    pub(super) fn check_before_teardown(
        &self,
        context: &CliContext,
        record: &SessionRecord,
    ) -> Result<(), CliError> {
        if self.reservation.held(context, record) {
            Ok(())
        } else {
            Err(unknown(record))
        }
    }

    /// The common teardown proves the bridge and the agy front process. The
    /// session state stays until the workers are proved to have ended too.
    pub(super) fn verify_workers_ended(&self, record: &SessionRecord) -> Result<(), CliError> {
        let deadline = Instant::now() + DELETE_TERMINATION_VERIFY_TIMEOUT;
        while self.workers.iter().any(retire::running) {
            if Instant::now() >= deadline {
                return Err(session_termination_error(
                    record,
                    SessionTerminationFailure::ProcessStillRunning,
                    SessionTerminationOperation::Delete,
                ));
            }
            thread::sleep(DELETE_TERMINATION_VERIFY_POLL_INTERVAL);
        }
        Ok(())
    }
}
