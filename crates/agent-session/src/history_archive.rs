//! The history archive record written when a session is archived.

use serde_json::json;

use crate::{CliContext, CliError, SessionRecord, display_metadata, provider_history};

pub(crate) fn prepare_session_archive(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<provider_history::PendingArchive, CliError> {
    let provider_resume = record.provider_resume.as_ref().ok_or_else(|| {
        CliError::data(
            "provider-session-unavailable",
            "session does not have a captured provider session id",
            Some(json!({ "id": record.id })),
        )
    })?;
    let agent_profile = crate::session_agent_profile(record).map(str::to_string);
    let archive = provider_history::ArchivedSession {
        title_mode: display_metadata::title_mode(record),
        schema_version: "agent-session.history-archive.v1".to_string(),
        agy_acp_home: provider_history::agy::binding(record).map(|(_, home)| home.to_owned()),
        history_id: provider_history::stable_history_id(
            &provider_resume.provider,
            agent_profile.as_deref(),
            &provider_resume.session_id,
        ),
        provider: provider_resume.provider.clone(),
        provider_session_id: provider_resume.session_id.clone(),
        agent_profile,
        session_id: Some(record.id.clone()),
        title: record.title.clone(),
        title_state: record.title_state.clone(),
        cwd: record.cwd.clone(),
        created_at: record.created_at.clone(),
        updated_at: record.updated_at.clone(),
        archived_at: jiff::Timestamp::now().to_string(),
        hierarchy: crate::lineage::ArchivedLineage::of(record),
    };
    provider_history::write_archive(
        &provider_history::archive_root(&context.state_dir),
        &archive,
    )
    .map_err(|_| {
        CliError::runtime(
            "history-archive-write-failed",
            "failed to write session archive metadata",
            Some(json!({ "id": record.id })),
        )
    })
}
