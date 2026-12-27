//! Session previews shared by `serve` list enrichment and `agent-session previews`.
//!
//! The list `last_prompt` projection and the History START/LATEST rows come from the
//! same functions the daemon uses, so the CLI read cannot drift from the Console data.
//! The CLI reads local state and maintains a disposable transcript-selection cache.
use super::prompt_receipts::reply_delivery;
use super::*;
use crate::provider_prompt::SessionPreviews;
use nils_common::cli_contract::{Envelope, OutputFormat};

#[path = "serve_session_previews/discovery_cache.rs"]
mod discovery_cache;

const PREVIEW_WAIT: Duration = Duration::from_secs(15);
const PREVIEW_POLL: Duration = Duration::from_millis(50);

/// Best-effort enrichment: attach each running Codex/Claude session's most recent
/// user prompt to the list projection.
///
/// Cold recovery and bounded backlog catch-up run in the background. Eligible
/// sessions report `last_prompt_state` so a consumer can distinguish pending
/// catch-up from an authoritative empty or unavailable projection. The latest
/// caught-up value remains process-local and is returned in the response only;
/// it is never persisted.
#[derive(Serialize)]
pub(super) struct ListEntry {
    #[serde(flatten)]
    session: SessionView,
    #[serde(skip_serializing_if = "Option::is_none")]
    resume_move: Option<crate::session_record::ResumeMoveLineage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idle_ready_boundary: Option<super::prompt_receipts::idle_boundary::Boundary>,
}

#[derive(Default)]
struct Readiness {
    candidates: Vec<super::prompt_receipts::observation_pace::Candidate>,
    boundaries: HashMap<String, super::prompt_receipts::idle_boundary::Boundary>,
}

pub(super) async fn enrich_for_list(
    state: &ServeState,
    mut sessions: Vec<SessionView>,
    headers: &HeaderMap,
) -> Vec<ListEntry> {
    let mut readiness = Readiness::default();
    enrich(
        &state.context,
        &state.provider_prompt_discovery,
        &mut sessions,
        &mut readiness,
    )
    .await;
    super::prompt_receipts::codex_shell::advertise(state, &mut sessions);
    state.reply_observer.schedule(
        state.context.clone(),
        state.tmux_bin.clone(),
        readiness.candidates,
    );
    let authenticated = super::resume_start::has_machine_bearer(state, headers);
    sessions
        .into_iter()
        .map(|mut session| ListEntry {
            resume_move: session.resume_move.take().filter(|_| authenticated),
            idle_ready_boundary: readiness.boundaries.remove(&session.id),
            session,
        })
        .collect()
}

fn preview_eligible(agent: &str, status: &str) -> bool {
    status != "stopped" && matches!(agent, "codex" | "claude")
}

async fn project_previews(
    context: &CliContext,
    registry: &ProviderPromptDiscoveryRegistry,
    record: &SessionRecord,
) -> Option<SessionPreviews> {
    let projection = registry
        .last_prompt_projection(record, Some(&context.state_dir))
        .await?;
    Some(SessionPreviews {
        last_prompt_state: Some(projection.state),
        last_prompt_continuity: projection.continuity,
        last_prompt: projection.prompt,
        last_message: projection.message,
    })
}

async fn enrich(
    context: &CliContext,
    registry: &ProviderPromptDiscoveryRegistry,
    sessions: &mut [SessionView],
    readiness: &mut Readiness,
) {
    for session in sessions.iter_mut() {
        if !preview_eligible(&session.agent, &session.status) {
            continue;
        }
        let owned = context.clone();
        let id = session.id.clone();
        let observe = session.status == "running";
        let view_incarnation = session.session_incarnation.clone();
        let Ok(Ok((record, projection))) = tokio::task::spawn_blocking(move || {
            let record = load_session_record(&owned, &id)?;
            let projection = if observe
                && record.runtime.as_ref().is_some_and(|runtime| {
                    view_incarnation.as_deref() == Some(runtime.launch_id.as_str())
                }) {
                reply_delivery::projection(&owned, &record)
            } else {
                None
            };
            Ok::<_, CliError>((record, projection))
        })
        .await
        else {
            continue;
        };
        if let Some(boundary) = projection {
            session.capabilities.push(reply_delivery::CAPABILITY);
            let candidate = super::prompt_receipts::observation_pace::Candidate::new(
                &session.id,
                session
                    .session_incarnation
                    .as_deref()
                    .expect("observed list runtime"),
                session.turn_state.as_ref(),
                boundary.is_some(),
            );
            readiness.candidates.push(candidate);
            if let Some(boundary) = boundary {
                readiness.boundaries.insert(session.id.clone(), boundary);
            }
        }
        if let Some(previews) = project_previews(context, registry, &record).await {
            session.previews = previews;
        }
    }
}

pub(super) fn history_catalog(
    context: &CliContext,
    launch_profiles: &AgentLaunchProfiles,
) -> HistoryCatalog {
    HistoryCatalog::new(
        launch_profiles.history_sources(),
        provider_history::archive_root(&context.state_dir),
        provider_history::star_root(&context.state_dir),
    )
    .with_session_state_dir(context.state_dir.clone())
    .with_dsh_sources(launch_profiles.dsh_history_sources())
}

#[derive(Debug, Serialize)]
struct PreviewsResult {
    id: String,
    #[serde(flatten)]
    previews: SessionPreviews,
    #[serde(skip_serializing_if = "Option::is_none")]
    history_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    history_error: Option<&'static str>,
    start: Vec<Value>,
    latest: Vec<Value>,
}

pub(crate) fn run_previews(context: &CliContext, args: cli::PreviewsArgs) -> i32 {
    const COMMAND: &str = "previews";
    let format = args.format;
    match collect(context, &args) {
        Ok(result) => match format {
            OutputFormat::Json => crate::print_json(&Envelope::success(
                schema_version_for(SCHEMA, COMMAND, 1),
                &result,
            )),
            OutputFormat::Text => {
                print!("{}", render_text(&result));
                exit::SUCCESS
            }
        },
        Err(err) => crate::render_error(COMMAND, format, err),
    }
}

fn collect(context: &CliContext, args: &cli::PreviewsArgs) -> Result<PreviewsResult, CliError> {
    let record = load_session_record(context, &args.id)?;
    let launch_profiles = AgentLaunchProfiles::from_environment()?;
    discovery_cache::collect(context, args, &record, &launch_profiles)
}

fn collect_with(
    context: &CliContext,
    args: &cli::PreviewsArgs,
    record: &SessionRecord,
    catalog: &HistoryCatalog,
    registry: &ProviderPromptDiscoveryRegistry,
) -> Result<(PreviewsResult, Option<PathBuf>), CliError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            CliError::runtime(
                "previews-runtime-failed",
                format!("failed to build runtime: {err}"),
                None,
            )
        })?;
    // Only the runtime status and prompt projection feed preview output.
    // Building a list view would also resolve history to compute context usage.
    let status = crate::session_status(context, &crate::resolve_tmux_bin(None), record);
    let (previews, prompt_path) = if preview_eligible(&record.agent, &status) {
        runtime.block_on(collect_prompt(context, registry, record))
    } else {
        (SessionPreviews::default(), None)
    };
    let mut result = PreviewsResult {
        id: record.id.clone(),
        previews,
        history_id: None,
        history_error: None,
        start: Vec::new(),
        latest: Vec::new(),
    };
    let Some(resume) = record.provider_resume.as_ref() else {
        return Ok((result, prompt_path));
    };
    let history_id = provider_history::stable_history_id(
        &resume.provider,
        crate::session_agent_profile(record),
        &resume.session_id,
    );
    match history_rows(catalog, &history_id, args.rows, args.parts.is_some()) {
        Ok((start, latest)) => {
            result.start = start;
            result.latest = latest;
        }
        Err(HistoryError::NotFound) => result.history_error = Some("history-not-found"),
        Err(_) => result.history_error = Some("history-read-failed"),
    }
    result.history_id = Some(history_id);
    Ok((result, prompt_path))
}

async fn collect_prompt(
    context: &CliContext,
    registry: &ProviderPromptDiscoveryRegistry,
    record: &SessionRecord,
) -> (SessionPreviews, Option<PathBuf>) {
    let mut previews = SessionPreviews::default();
    let mut projected_key = None;
    let deadline = Instant::now() + PREVIEW_WAIT;
    loop {
        // Refresh the one record while the projection catches up, without
        // invoking list reconciliation and its session record writes.
        let owned = context.clone();
        let id = record.id.clone();
        if let Ok(Ok(current)) =
            tokio::task::spawn_blocking(move || load_session_record(&owned, &id)).await
            && let Some(projected) = project_previews(context, registry, &current).await
        {
            previews = projected;
            projected_key = ProviderPromptDiscoveryKey::from_record(&current);
        }
        if previews.last_prompt_state != Some(LastPromptState::Pending)
            || Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(PREVIEW_POLL).await;
    }

    let path = async {
        let key = projected_key
            .filter(|key| ProviderPromptDiscoveryKey::from_record(record).as_ref() == Some(key))?;
        let slot = registry.entries.lock().await.get(&key).cloned()?;
        slot.lock()
            .await
            .source
            .as_ref()
            .map(|source| source.path().to_owned())
    }
    .await;
    (previews, path)
}

/// The History START (oldest forward page) and LATEST (newest page) rows, read through
/// the catalog call the serve `/history/sessions/{id}/messages` route uses.
fn history_rows(
    catalog: &HistoryCatalog,
    history_id: &str,
    rows: usize,
    include_parts: bool,
) -> Result<(Vec<Value>, Vec<Value>), HistoryError> {
    let page = |direction| {
        catalog
            .messages_with_mailbox_events(history_id, None, rows, direction, include_parts)
            .map(|page| page.messages)
    };
    Ok((
        page(HistoryMessageDirection::Forward)?,
        page(HistoryMessageDirection::Latest)?,
    ))
}

fn render_text(result: &PreviewsResult) -> String {
    let mut out = format!("session {}\n", result.id);
    if let Some(state) = result.previews.last_prompt_state {
        out.push_str(&format!("last_prompt_state: {state:?}\n").to_lowercase());
    }
    if let Some(prompt) = &result.previews.last_prompt {
        out.push_str(&format!("last_prompt: {}\n", prompt.text));
    }
    if let Some(error) = result.history_error {
        out.push_str(&format!("history: {error}\n"));
    }
    for (label, rows) in [("START", &result.start), ("LATEST", &result.latest)] {
        for row in rows {
            let field = |key| row[key].as_str().unwrap_or("-");
            out.push_str(&format!(
                "{label} {} {} {}\n",
                field("role"),
                field("row_class"),
                field("text").replace('\n', " ")
            ));
        }
    }
    out
}

#[cfg(test)]
#[path = "serve_session_previews_tests.rs"]
mod tests;
