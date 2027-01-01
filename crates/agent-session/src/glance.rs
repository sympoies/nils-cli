//! Glance projects one session and its terminal tail without changing the runtime.
use super::*;
use crate::auth_incident::recovery;

mod read_cache;
pub(super) use read_cache::ReadCache;
mod serve;
pub(super) use serve::cached;

const GLANCE_COMMAND: &str = "glance";

pub(crate) fn run(context: &CliContext, args: cli::GlanceArgs) -> i32 {
    let format = args.format;
    match crate::glance_session(context, args) {
        Ok(result) => render_single_success(GLANCE_COMMAND, format, &result, render_glance_text),
        Err(err) => render_error(GLANCE_COMMAND, format, err),
    }
}

#[derive(Debug, Serialize)]
pub(super) struct GlanceResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_recovery: Option<recovery::report::Outcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_notice: Option<send::claude_notice::attach::Diagnostic>,
    id: String,
    agent: String,
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title_state: Option<SessionTitleStateView>,
    title_state_supported: bool,
    title_revision: u64,
    tmux_session: String,
    status: String,
    resumable: bool,
    repo_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_resume: Option<ProviderResumeView>,
    tail: String,
    created_at: String,
    updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_terminal_activity_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime_started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_state: Option<activity::TurnState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_denial: Option<agy::LastDenial>,
    #[serde(skip_serializing_if = "Option::is_none")]
    startup: Option<StartupProjection>,
    auto_resume: auto_resume::AutoResumeView,
    #[serde(flatten)]
    coordination: coordination::CoordinationSummary,
}

pub(super) fn glance_session(
    context: &CliContext,
    args: cli::GlanceArgs,
) -> Result<GlanceResult, CliError> {
    let record = load_session_record(context, &args.id)?;
    let tmux_bin = resolve_tmux_bin(args.tmux_bin.as_deref());
    let prior_boot = recorded_runtime_is_from_prior_boot(&record);
    collect(context, record, &tmux_bin, args.tail, prior_boot, None)
}

fn collect(
    context: &CliContext,
    mut record: SessionRecord,
    tmux_bin: &Path,
    tail_lines: usize,
    prior_boot: bool,
    observed: Option<(jiff::Timestamp, read_cache::pane::Observation)>,
) -> Result<GlanceResult, CliError> {
    let (observed_at, observation) = observed.unzip();
    let mut status = if prior_boot {
        "stopped".to_string()
    } else if let Some(observation) = &observation {
        observation.status().to_string()
    } else {
        live_status(tmux_bin, &record.tmux_session)
    };
    launching::settle(context, &record, &mut status);
    let (reconciled, status) =
        reconcile_startup_projection(context, record, status, observed_at.as_ref());
    record = reconciled;
    if status != "running" {
        record = backfill_provider_resume(context, record);
    }
    let (tail, last_terminal_activity_at) = match observation {
        Some(observation) => observation.pane(),
        None => {
            let tail = if status == "running" {
                capture_pane_tail(&record, tail_lines, tmux_bin)?
            } else {
                String::new()
            };
            (tail, last_terminal_activity_at(tmux_bin, &record, &status))
        }
    };
    Ok(GlanceResult {
        auth_recovery: recovery::report::for_record(context, &record),
        native_notice: send::claude_notice::attach::diagnostic(context, &record),
        id: record.id.clone(),
        agent: record.agent.clone(),
        title: record.title.clone(),
        title_state: effective_session_title_state(&record),
        title_state_supported: true,
        title_revision: record.title_revision,
        tmux_session: record.tmux_session.clone(),
        status,
        resumable: is_resumable(&record),
        repo_name: repo_name_from_cwd(&record.cwd),
        provider_resume: record
            .provider_resume
            .as_ref()
            .map(ProviderResumeView::from),
        tail,
        created_at: record.created_at.clone(),
        updated_at: record.updated_at.clone(),
        last_terminal_activity_at,
        runtime_started_at: record
            .runtime
            .as_ref()
            .map(|runtime| runtime.started_at.clone()),
        turn_state: activity::state_for_view(context, &record),
        last_denial: agy::LastDenial::for_record(context, &record),
        startup: startup_projection_for_view(&record),
        auto_resume: auto_resume::view_for_record(context, &record),
        coordination: coordination::public_summary(context, &record.id),
    })
}

pub(super) fn render_glance_text(result: &GlanceResult) -> String {
    let mut text = format!("{} {} [{}]\n", result.id, result.agent, result.status);
    if let Some(notice) = &result.native_notice {
        text.push_str(&notice.text());
    }
    if let Some(outcome) = &result.auth_recovery {
        text.push_str(&outcome.text());
    }
    if let Some(denial) = &result.last_denial {
        text.push_str(&denial.text());
    }
    text.push_str(&result.tail);
    if !result.tail.is_empty() && !result.tail.ends_with('\n') {
        text.push('\n');
    }
    text
}
