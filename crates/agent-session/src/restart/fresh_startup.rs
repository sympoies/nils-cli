//! Plan relaunches without treating a reserved provider ID as an existing conversation.
use super::*;

pub(crate) fn eligible(context: &CliContext, record: &SessionRecord) -> bool {
    record.mode == "interactive"
        && record.provider_resume.is_none()
        && crate::codex_app_server::runtime_is_supported(record)
        && crate::codex_account::view_for_record(record).state == "failed"
        && crate::codex_account::queued_switch_repair(record).is_some()
        && crate::codex_app_server::thread_attached_path(record).is_some_and(|path| !path.exists())
        && crate::activity::state_for_view(context, record).is_some_and(|state| {
            state.phase == crate::activity::TurnPhase::Starting && state.current_turn.is_none()
        })
}

pub(crate) struct LaunchPlan {
    pub(crate) agent: AgentKind,
    pub(crate) args: Vec<String>,
    pub(crate) conversation: Option<String>,
}

impl LaunchPlan {
    /// An unused Claude ID still needs the writer lock, but has no history to time.
    pub(crate) fn restores_history(&self) -> bool {
        self.conversation.is_some()
            && !(self.agent == AgentKind::Claude
                && self.args.first().is_some_and(|arg| arg == "--session-id"))
    }
}

pub(crate) fn conversation_guards(
    context: &CliContext,
    record: &SessionRecord,
    plan: &LaunchPlan,
    tmux: &Path,
) -> Result<(Option<std::fs::File>, Vec<std::fs::File>), CliError> {
    let Some(id) = plan.conversation.as_deref() else {
        return Ok((None, Vec::new()));
    };
    let conversation = crate::start_resume::conversation_lock(context, plan.agent, id)?;
    let sources =
        crate::start_resume::guard_other_writers(context, plan.agent, id, Some(record), tmux)?;
    Ok((Some(conversation), sources))
}

/// Check capacity, settings and conversation ownership before provider exit.
/// The relaunch repeats these checks after the stop.
pub(crate) fn ensure_relaunchable(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<(), CliError> {
    crate::admission::check_relaunch(context, record)?;
    // A replacement may already fill the limit even without this session.
    // Never hold the host admission lock across provider exit or teardown.
    drop(crate::admission::reserve(
        context,
        Some(tmux),
        Some(&record.id),
    )?);
    crate::startup::claude_settings::launch_args(record, &record.agent_args, None)?;
    #[cfg(target_os = "linux")]
    super::preflight::check(context, record, tmux)?;
    let (Some(agent), Some(resume)) =
        (AgentKind::from_name(&record.agent), &record.provider_resume)
    else {
        return Ok(());
    };
    let plan = LaunchPlan {
        agent,
        args: Vec::new(),
        conversation: Some(resume.session_id.clone()),
    };
    conversation_guards(context, record, &plan, tmux).map(drop)
}

pub(crate) fn launch_plan(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<LaunchPlan, CliError> {
    crate::claude_structured::refuse(record)?;
    if eligible(context, record) {
        crate::validate_stored_agent_args(record, AgentKind::Codex)?;
        return Ok(LaunchPlan {
            agent: AgentKind::Codex,
            args: Vec::new(),
            conversation: None,
        });
    }
    crate::session_config_dir::local_claude::validate(&context.state_dir, record)?;
    let (resume, agent) = crate::validate_resume_metadata(record)?;
    crate::admission::check_relaunch(context, record)?;
    // Shared by restart before provider exit and resume before runtime retirement.
    crate::startup::claude_settings::launch_args(record, &record.agent_args, None)?;
    // Inspect the outgoing runtime's directory before applying any queued
    // account. Keep the canonical resume identity and its conversation locks.
    let args = if agent == AgentKind::Claude
        && resume.capture_method == "claude-explicit-session-id"
        && crate::activity::state_view::claude_before_first_turn(context, record)
        && crate::session_effective_provider_config_dir(record).is_some_and(|config| {
            crate::cli::resume_move::claude_transcript_absent(&config, &resume.session_id)
        }) {
        vec!["--session-id".into(), resume.session_id.clone()]
    } else {
        resume.resume_args.clone()
    };
    Ok(LaunchPlan {
        agent,
        args,
        conversation: Some(resume.session_id.clone()),
    })
}

pub(crate) fn release_bootstrap(
    bootstrap: Option<crate::codex_app_server::CreateBootstrapGuard>,
    lock: crate::SessionRecordLock,
) {
    if let Some(bootstrap) = bootstrap {
        bootstrap.finish(|| drop(lock));
    } else {
        drop(lock);
    }
}
