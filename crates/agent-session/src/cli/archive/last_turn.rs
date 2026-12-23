//! Whether the last turn of a session's current conversation can still change.

use agent_memory::transcript_import::LastTurn;

use crate::activity::{TurnPhase, state_view::bound_provider_state};
use crate::{CliContext, SessionRecord, tmux_inventory::TmuxSessionSnapshots};

/// One tmux listing for all records. `None` means that tmux did not answer,
/// and then no session counts as stopped.
pub(super) struct Running(Option<TmuxSessionSnapshots>);

impl Running {
    pub(super) fn snapshot() -> Self {
        let tmux = crate::resolve_tmux_bin(None);
        Self(crate::tmux_inventory::tmux_session_snapshots(&tmux))
    }

    pub(super) fn last_turn(&self, context: &CliContext, record: &SessionRecord) -> LastTurn {
        let stopped = self
            .0
            .as_ref()
            .is_some_and(|sessions| !sessions.contains_key(&record.tmux_session));
        if stopped || crate::recorded_runtime_is_from_prior_boot(record) {
            return LastTurn::Store;
        }
        match bound_provider_state(context, record).map(|state| state.phase) {
            Some(TurnPhase::Working | TurnPhase::NeedsInput | TurnPhase::Unresponsive) => {
                LastTurn::Hold
            }
            Some(TurnPhase::Starting | TurnPhase::Waiting | TurnPhase::Unknown) | None => {
                LastTurn::IfEnded
            }
        }
    }
}
