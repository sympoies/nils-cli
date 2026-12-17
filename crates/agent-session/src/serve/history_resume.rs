//! The managed identity a history resume restores: the archived session id,
//! title, and the archived parent, opener and role.

use serde_json::json;

use crate::{CliContext, CliError, provider_history};

/// Managed identity a history resume restores.
pub(super) struct RestoredHistoryIdentity {
    pub(super) title_mode: crate::display_metadata::TitleMode,
    /// The archived session id, when the archive recorded one and it is free.
    pub(super) id: Option<String>,
    pub(super) title_state: Option<crate::SessionTitleState>,
    /// The archived parent, opener and role, kept across the resume.
    pub(super) lineage: crate::InitialLineage,
}

/// Refuse a conversation a live managed session already owns, so resume never
/// gives one conversation two session ids, and restore the archived session id
/// so peers addressing it keep reaching the conversation.
pub(super) fn history_resume_identity(
    context: &CliContext,
    machine: &str,
    history: &provider_history::HistorySession,
) -> Result<RestoredHistoryIdentity, CliError> {
    if let Some(live_id) = super::live_managed_session_for_history(context, &history.id) {
        return Err(CliError::data(
            "history-session-live",
            "a live session already owns this conversation",
            Some(json!({ "id": live_id })),
        ));
    }
    let id = history
        .archived_session_id
        .clone()
        .filter(|id| crate::validate_id(id).is_ok() && !crate::session_dir(context, id).exists());
    // A title edited after its structured state was captured no longer renders
    // from that state; restore the title alone rather than fail the resume.
    let title_state = history.archived_title_state.clone().filter(|state| {
        crate::canonicalize_structured_title_pair(
            history.title.clone(),
            history.title.is_some(),
            state.clone(),
        )
        .is_ok()
    });
    let lineage = provider_history::read_archive(
        &provider_history::archive_root(&context.state_dir),
        &history.id,
    )
    .map(|archive| archive.hierarchy)
    .unwrap_or_default()
    .restore(machine)?;
    Ok(RestoredHistoryIdentity {
        id,
        title_state,
        title_mode: history.archived_title_mode,
        lineage,
    })
}
