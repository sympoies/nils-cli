//! Startup settling from the bridge's own observed readiness (#5097).
//!
//! A new structured session stays `starting` until something reports readiness;
//! without one, a client that waits for an idle phase never sends its first
//! prompt. The bridge is that reporter: once its conversation is connected
//! and its tracker repeatedly proves no turn is open, the shared startup
//! transition settles the phase through [`settle_starting_observed`], which
//! keeps every guard — the exact runtime and generation, no current turn, no
//! pending attention and a healthy runtime — and revalidates the observation
//! under the activity lock the settle waits behind, so a bridge that closes
//! admission mid-wait never receives the authoritative write. No turn or completion is
//! invented, a turn that starts at the same time wins, and `starting` never
//! changes on age alone. A session that starts with a prompt spawns no
//! observer: its own turn owns the phase from the first observation, and no
//! readiness report competes with that projection.
//!
//! Like the turn projector, the observation runs on its own worker thread:
//! the settle takes the activity lock, and the bridge loop never waits on
//! the session lock.

use std::time::{Duration, Instant};

use crate::CliContext;
use crate::SessionRecord;
use crate::activity::state_view::settle_starting_observed;
use crate::activity::{TurnPhase, controller_state_for_record};

use super::turn::{SharedView, View};

/// How long the worker keeps looking for the observed idle bridge. A turn
/// that is still open when the window ends owns its own phase projection, so
/// nothing has to settle afterwards.
const SETTLE_WINDOW: Duration = Duration::from_secs(10);
const SETTLE_POLL: Duration = Duration::from_millis(100);
/// A settle needs the idle bridge observed repeatedly: a bridge that closes
/// admission right after the handshake is briefly idle on its first
/// observations, and only its own close proves it never was.
const SETTLE_OBSERVATIONS: u32 = 3;

/// Report the bridge's readiness from a worker thread: an observed idle
/// bridge settles the startup phase, and nothing else ever does.
pub(crate) fn spawn(context: CliContext, record: SessionRecord, view: SharedView) {
    std::thread::spawn(move || {
        settle(
            context,
            record,
            view,
            #[cfg(test)]
            None,
        )
    });
}

/// Visible to the sibling test module: the contention regression drives this
/// observer over a record no bridge owns instead of racing a launched one.
pub(crate) fn settle(
    context: CliContext,
    record: SessionRecord,
    view: SharedView,
    #[cfg(test)] before_lock: Option<std::sync::mpsc::Sender<()>>,
) {
    let deadline = Instant::now() + SETTLE_WINDOW;
    let mut idle_streak: u32 = 0;
    loop {
        // A closed bridge never proves idle, and a lost lock proves nothing.
        let observed = view.lock().ok().map(|view| *view);
        match observed {
            None | Some(View::Closed) => return,
            // Whatever moved the phase already owns it: a recorded turn, a
            // completion or another readiness observation.
            Some(View::Idle) => {
                idle_streak = idle_streak.saturating_add(1);
                if idle_streak < SETTLE_OBSERVATIONS {
                    // The first observations only count: the bridge may
                    // still close admission in the next interval.
                } else if let Some(state) = controller_state_for_record(&context, &record) {
                    if state.phase != TurnPhase::Starting {
                        return;
                    }
                    // The settle waits behind the same activity lock as every
                    // writer, and that wait can outlive this observation: the
                    // remaining window bounds the acquisition, and the
                    // revalidation re-reads the view under the lock, so a
                    // bridge that closed admission in between — or a window
                    // that expired — never receives the authoritative write.
                    // The observed revision still lets a turn that began in
                    // the same interval win.
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let revalidate = || {
                        Instant::now() < deadline
                            && view
                                .lock()
                                .ok()
                                .is_some_and(|observed| *observed == View::Idle)
                    };
                    #[cfg(test)]
                    if let Some(signal) = &before_lock {
                        signal.send(()).expect("notify contention test");
                    }
                    if settle_starting_observed(
                        &context,
                        &record,
                        state.revision,
                        remaining,
                        &revalidate,
                    )
                    .unwrap_or(false)
                    {
                        return;
                    }
                }
            }
            // A turn, a reservation or a replaced worker owns the phase for
            // now; its own projection ends the wait.
            _ => idle_streak = 0,
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(SETTLE_POLL);
    }
}
