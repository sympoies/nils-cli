//! How a provider turn becomes the open one.
use super::*;

/// The turn began with a prompt of its own. A turn that a later hook opened
/// again, or whose prompt was never recorded, does not carry this.
const PROMPT_SUBMITTED: &str = "prompt_submitted";

impl CurrentTurn {
    pub(crate) fn began_with_prompt(&self) -> bool {
        self.extra.contains_key(PROMPT_SUBMITTED)
    }
}

impl LastTurn {
    pub(crate) fn began_with_prompt(&self) -> bool {
        self.extra.contains_key(PROMPT_SUBMITTED)
    }
}

/// Open the turn that a submitted prompt starts. A prompt event of the turn
/// that ended last is late: it opens that turn again, not a new one.
pub(super) fn by_prompt(document: &mut ActivityDocument, event: &TurnEvent, at: &str) {
    let late = event.provider_turn_id.is_some()
        && document
            .state
            .last_turn
            .as_ref()
            .is_some_and(|last| last.provider_turn_id == event.provider_turn_id);
    open_provider_turn(document, event.provider_turn_id.clone(), at);
    if event.provider == AgentKind::Claude.as_str()
        && event.source_kind == SourceKind::ProviderHook
        && !late
        && let Some(current) = document.state.current_turn.as_mut()
    {
        current.extra.insert(PROMPT_SUBMITTED.into(), json!(true));
    }
}

/// Close any open turn as interrupted and open `provider_turn_id` in its place.
pub(super) fn open_provider_turn(
    document: &mut ActivityDocument,
    provider_turn_id: Option<String>,
    at: &str,
) {
    if let Some(current) = document.state.current_turn.take() {
        document.state.last_turn = Some(LastTurn {
            provider_turn_id: current.provider_turn_id,
            started_at: Some(current.started_at),
            completed_at: at.to_string(),
            outcome: "interrupted".to_string(),
            extra: current.extra,
        });
    }
    if document.state.source.provider.as_deref() == Some("codex") {
        document.open_tool_calls.close_at_turn_end();
    }
    document.finished_tool_calls.clear();
    document.pending_attention.clear();
    document.overflow_attention = None;
    document.state.current_turn = Some(CurrentTurn {
        provider_turn_id,
        started_at: at.to_string(),
        last_progress_at: None,
        attention: None,
        extra: Map::new(),
    });
}
