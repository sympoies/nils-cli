//! The managed identity a history resume restores: the archived session id,
//! title, account, parent, opener and role.

use super::{AgentLaunchProfile, AgentLaunchProfiles, history_resume_profile_unavailable};
use serde_json::json;

use crate::{CliContext, CliError, provider_history};

/// Managed identity a history resume restores.
pub(super) struct RestoredHistoryIdentity {
    pub(super) account: crate::history_archive::ArchivedAccount,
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
    if history.is_local_claude(&context.state_dir) {
        return Err(history_resume_not_supported(
            "History cannot restore private Claude settings. Resume the original session in place if available.",
        ));
    }
    // The fresh agy catalog selected the writer or archive. Exact admission
    // rechecks every retained source under lock, including its tmux runtime.
    let owner = if history.provider == "agy" {
        history.agy_managed_owner(&context.state_dir)
    } else {
        super::live_managed_session_for_history(context, &history.id)
    };
    if let Some(live_id) = owner {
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
    let (account, hierarchy) = provider_history::read_archive_for_resume(
        &provider_history::archive_root(&context.state_dir),
        &history.id,
    )
    .map_err(super::history_resume_catalog_error)?
    .map(|archive| (archive.account, archive.hierarchy))
    .unwrap_or_default();
    Ok(RestoredHistoryIdentity {
        id,
        title_state,
        title_mode: history.archived_title_mode,
        account,
        lineage: hierarchy.restore(machine)?,
    })
}

pub(super) fn resolve_profile<'a>(
    profiles: &'a AgentLaunchProfiles,
    id: Option<&str>,
) -> Result<Option<&'a AgentLaunchProfile>, CliError> {
    id.map(|profile_id| {
        let profile = profiles
            .get(profile_id)
            .ok_or_else(|| history_resume_profile_unavailable(profile_id))?;
        if !profile.provider_resume_import_supported() {
            return Err(history_resume_not_supported(
                "the history launch profile does not support provider resume import",
            ));
        }
        if !profile.is_ready() {
            return Err(history_resume_profile_unavailable(profile_id));
        }
        Ok(profile)
    })
    .transpose()
}

pub(super) fn history_resume_not_supported(message: &'static str) -> CliError {
    CliError::data("history-resume-not-supported", message, None)
}

pub(super) fn start_agy(
    context: &CliContext,
    tmux: std::path::PathBuf,
    history: provider_history::HistorySession,
    restored: RestoredHistoryIdentity,
    lifecycle: crate::lifecycle::writer::start::Creation,
) -> Result<(crate::StartView, bool), CliError> {
    use crate::cli;
    if history.agent_profile.is_some() || history.archived_at.is_none() {
        return Err(history_resume_not_supported(
            "agy History resume requires an archived conversation without a launch profile",
        ));
    }
    let args = cli::StartArgs {
        lifecycle,
        model: None,
        session_mode: None,
        replaces: None,
        agy_account: None,
        resume: Some(history.provider_session_id),
        move_id: None,
        check_resume: false,
        initial_resume_account_explicit: None,
        workspace: None,
        app_server_managed: true,
        initial_codex_account: None,
        initial_codex_account_source: None,
        initial_title_state: restored.title_state,
        initial_agent_profile: None,
        initial_provider_config_dir: None,
        initial_claude_account_dir: None,
        initial_profile_auto_resume_supported: None,
        initial_profile_graceful_shutdown: None,
        initial_codex_usage_account: None,
        initial_lineage: Some(restored.lineage),
        agent: crate::AgentKind::Agy,
        cwd: Some(history.cwd.into()),
        title: history.title,
        id: restored.id,
        prompt: None,
        prompt_file: None,
        prompt_stdin: false,
        notice: Default::default(),
        tmux_bin: Some(tmux),
        agent_bin: None,
        agent_args: Vec::new(),
        launch_env: Vec::new(),
        coordination_mode: Default::default(),
        paste_delay_ms: cli::DEFAULT_PASTE_DELAY_MS,
        via_console: false,
        console_operation: Default::default(),
        machine: None,
        account: None,
        agent_profile: None,
        no_parent: false,
        parent: Default::default(),
        forge_initiator: None,
        attest_role: false,
        role: None,
        program: None,
        issues: Vec::new(),
        no_inherit_work: true,
        format: crate::OutputFormat::Json,
        title_mode: match restored.title_mode {
            crate::display_metadata::TitleMode::Auto => "auto",
            crate::display_metadata::TitleMode::Pinned => "pinned",
        }
        .into(),
    };
    crate::start_session(context, args, crate::StartFailureDisposition::ReturnError)
        .map(|view| (view, true))
}
