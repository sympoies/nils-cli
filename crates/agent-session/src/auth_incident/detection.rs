//! Source health is a view of runtime-bound evidence. The session-wide store
//! only needs to remember terminal availability and queue pressure.
use super::{AuthSource, SessionRecord, SourceKind, Store, same_runtime};
use crate::activity::TurnState;
use serde::Serialize;

const CAPACITY: &str = "degraded_queue_capacity";
const FALLBACK: &str = "degraded_terminal_fallback";
const UNAVAILABLE: &str = "degraded_source_unavailable";
const STORE_ERROR: &str = "degraded_store_unavailable";

impl Store {
    pub(super) fn record_terminal(&mut self, captured: bool) -> bool {
        let next = if captured { FALLBACK } else { UNAVAILABLE };
        if self.detection_health.as_deref() == Some(CAPACITY)
            || self.detection_health.as_deref() == Some(next)
        {
            return false;
        }
        self.detection_health = Some(next.into());
        true
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Detection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) auth_detection_health: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_detection_detail: Option<Detail>,
}

impl Detection {
    pub(super) fn store_unavailable() -> Self {
        Self::new(Some(STORE_ERROR))
    }

    pub(super) fn for_runtime(
        store: &Store,
        record: &SessionRecord,
        state: Option<&TurnState>,
    ) -> Self {
        // state_for_view checks launch, generation and replay identity. A
        // console observation can change the displayed source while retaining
        // the accepted semantic event. SessionStart has no semantic event.
        let hook = record.agent == "claude"
            && state.is_some_and(|state| {
                state.source.provider.as_deref() == Some("claude")
                    && (state.source.kind == SourceKind::ProviderHook
                        || state.semantic_event.is_some())
            });
        // Reconciliation can attach the previous launch's last failure to a
        // starting runtime. That turn cannot establish a new native source.
        let carried = state
            .filter(|state| state.source.kind == SourceKind::Runtime)
            .and_then(|state| state.last_turn.as_ref())
            .map(|last| last.completed_at.as_str());
        let native = store.incidents.iter().any(|incident| {
            same_runtime(incident, record)
                && incident.source != AuthSource::TerminalPattern
                && Some(incident.observed_at.as_str()) != carried
        });
        Self::new(match store.detection_health.as_deref() {
            Some(CAPACITY) => Some(CAPACITY),
            _ if hook || native => Some("structured"),
            Some(FALLBACK) => Some(FALLBACK),
            Some(UNAVAILABLE) => Some(UNAVAILABLE),
            _ => None,
        })
    }

    fn new(health: Option<&str>) -> Self {
        Self {
            auth_detection_health: health.map(str::to_owned),
            auth_detection_detail: health.and_then(detail),
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Detail {
    reason: &'static str,
    remedy: &'static str,
}

/// Derive both projections from fixed codes. Never forward arbitrary board input.
pub(crate) fn detail(health: &str) -> Option<Detail> {
    let (reason, remedy) = match health {
        FALLBACK | UNAVAILABLE => (
            "native_source_unconfirmed",
            "check_hooks_and_restart_if_missing",
        ),
        STORE_ERROR => (
            "incident_store_unavailable",
            "restore_incident_store_access",
        ),
        CAPACITY => (
            "incident_queue_full",
            "resolve_pending_incidents_and_notifications",
        ),
        _ => return None,
    };
    Some(Detail { reason, remedy })
}
