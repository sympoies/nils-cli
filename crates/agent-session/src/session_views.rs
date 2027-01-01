//! Session list traversal; CLI-only request-local usage discovery.
use super::*;

pub(crate) mod launching;
mod serve_cache;
#[cfg(test)]
pub(super) use serve_cache::default_session_collector;
pub(super) use serve_cache::serve_collector;

pub(super) fn list_sessions(
    context: &CliContext,
    tmux_bin: Option<&Path>,
) -> Result<Vec<SessionView>, CliError> {
    list_sessions_with_shadow_sampling(context, tmux_bin, false, true, InventorySource::Main)
}

enum InventorySource<'a> {
    Main,
    Cached(&'a crate::glance::ReadCache),
    LiveRetitle(&'a tmux_inventory::serve::Snapshot),
}

pub(super) fn list_sessions_for_live_retitle(
    context: &CliContext,
    tmux: &Path,
) -> Result<Option<Vec<SessionView>>, CliError> {
    let Some(snapshot) = tmux_inventory::serve::refresh(tmux)
        .filter(tmux_inventory::serve::Snapshot::fresh_for_admission)
    else {
        return Ok(None);
    };
    list_sessions_with_shadow_sampling(
        context,
        Some(tmux),
        true,
        false,
        InventorySource::LiveRetitle(&snapshot),
    )
    .map(Some)
}

fn list_sessions_with_shadow_sampling(
    context: &CliContext,
    tmux_bin: Option<&Path>,
    schedule_shadow_sampling: bool,
    query_scoped_usage: bool,
    source: InventorySource<'_>,
) -> Result<Vec<SessionView>, CliError> {
    let mut records = Vec::new();
    let mut query = query_scoped_usage.then(context_usage::Query::default);
    visit_with_usage(
        context,
        tmux_bin,
        schedule_shadow_sampling,
        query.as_mut(),
        source,
        &mut |view| {
            records.push(view?);
            Ok(())
        },
    )?;
    records.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(records)
}

/// Build one view per session directory, in directory order, handing each
/// per-entry result to `visit`. `list` stops at the first failed entry; the
/// session board (`board.rs`) instead skips and counts it. An error from the
/// sessions root itself, or one `visit` returns, ends the walk.
pub(super) fn visit_session_views(
    context: &CliContext,
    tmux_bin: Option<&Path>,
    schedule_shadow_sampling: bool,
    visit: &mut dyn FnMut(Result<SessionView, CliError>) -> Result<(), CliError>,
) -> Result<(), CliError> {
    visit_with_usage(
        context,
        tmux_bin,
        schedule_shadow_sampling,
        None,
        InventorySource::Main,
        visit,
    )
}

fn visit_with_usage(
    context: &CliContext,
    tmux_bin: Option<&Path>,
    schedule_shadow_sampling: bool,
    mut query: Option<&mut context_usage::Query>,
    source: InventorySource<'_>,
    visit: &mut dyn FnMut(Result<SessionView, CliError>) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let sessions_root = context.state_dir.join("sessions");
    if !sessions_root.exists() {
        return Ok(());
    }
    let tmux_bin = tmux_bin
        .map(Path::to_path_buf)
        .unwrap_or_else(|| resolve_tmux_bin(None));
    let serve_snapshot = match source {
        InventorySource::Main | InventorySource::LiveRetitle(_) => None,
        InventorySource::Cached(cache) => cache.snapshot(&tmux_bin),
    };
    let main_snapshot = matches!(source, InventorySource::Main)
        .then(|| tmux_session_snapshots(&tmux_bin))
        .flatten();
    let snapshots = match source {
        InventorySource::Main => main_snapshot.as_ref(),
        InventorySource::Cached(_) => serve_snapshot
            .as_deref()
            .map(|snapshot| &snapshot.inventory),
        InventorySource::LiveRetitle(snapshot) => Some(&snapshot.inventory),
    };
    let coordination_registry = coordination::public_summary_registry_snapshot(context);
    for entry in fs::read_dir(&sessions_root).map_err(|err| {
        CliError::runtime(
            "session-list-failed",
            format!("failed to read {}: {err}", sessions_root.display()),
            Some(json!({ "path": display_path(&sessions_root) })),
        )
    })? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                visit(Err(CliError::runtime(
                    "session-list-failed",
                    format!("failed to read session entry: {err}"),
                    None,
                )))?;
                continue;
            }
        };
        if entry.path().is_dir() {
            let entry_name = entry.file_name().to_string_lossy().to_string();
            let record_path = entry.path().join("session.json");
            if record_path.is_file() {
                let record =
                    ensure_record_in_session_dir(context, &record_path, &entry.path(), &entry_name)
                        .and_then(|resolved| {
                            let record = read_session_record(&resolved.record_path)?;
                            validate_record_id(
                                &record,
                                &resolved.expected_id,
                                &resolved.record_path,
                            )?;
                            Ok(record)
                        });
                let record = match record {
                    Ok(record) => record,
                    Err(err) => {
                        visit(Err(err))?;
                        continue;
                    }
                };
                if let InventorySource::LiveRetitle(snapshot) = source
                    && match persisted_tmux_runtime_identity(&record) {
                        Ok(Some(expected)) => snapshot
                            .managed(&record.tmux_session)
                            .is_none_or(|pane| !pane.matches_runtime(&expected)),
                        Ok(None) => false,
                        Err(_) => true,
                    }
                {
                    continue;
                }
                let cached = matches!(source, InventorySource::Cached(_));
                let (status, observed_last_terminal_activity_at, launching) =
                    runtime_snapshot(context, &tmux_bin, snapshots, cached, &record);
                let observed_status = status.clone();
                let (record, status) = reconcile_startup_projection(
                    context,
                    record,
                    status,
                    snapshots.map(|snapshots| &snapshots.started_at),
                );
                let last_terminal_activity_at = if status == observed_status {
                    observed_last_terminal_activity_at
                } else {
                    last_terminal_activity_at(&tmux_bin, &record, &status)
                };
                let record = if status == "running" {
                    record
                } else {
                    backfill_provider_resume(context, record)
                };
                let mut view = session_view_from_parts(
                    context,
                    &record,
                    status,
                    last_terminal_activity_at,
                    (&tmux_bin, snapshots),
                    schedule_shadow_sampling,
                    coordination_registry
                        .as_ref()
                        .map(|registry| {
                            coordination::public_summary_from_registry(
                                context, registry, &record.id,
                            )
                        })
                        .unwrap_or_default(),
                    match query.as_mut() {
                        Some(query) => query.projection(context, &record),
                        None => context_usage::projection(context, &record),
                    },
                );
                view.launching = launching;
                visit(Ok(view))?;
            }
        }
    }
    Ok(())
}

/// The status, the last terminal activity and whether the runtime is still
/// being launched, as one inventory shows them.
fn runtime_snapshot(
    context: &CliContext,
    tmux_bin: &Path,
    snapshots: Option<&TmuxSessionSnapshots>,
    cached: bool,
    record: &SessionRecord,
) -> (String, Option<String>, bool) {
    let mut status = if recorded_runtime_is_from_prior_boot(record) {
        "stopped".to_string()
    } else if cached && serve_cache::inventory_cannot_confirm_absence(snapshots, record) {
        "unknown".to_string()
    } else {
        match snapshots {
            Some(snapshots) if snapshots.contains_key(&record.tmux_session) => "running".into(),
            Some(_) => "stopped".into(),
            None => session_status(context, tmux_bin, record),
        }
    };
    if launching::settle(context, record, &mut status) {
        return (status, None, true);
    }
    let activity = match status.as_str() {
        "stopped" => {
            let (status, activity) = lifecycle::stopped_activity_snapshot(context, record);
            return (status, activity, false);
        }
        "running" => snapshots
            .and_then(|snapshots| snapshots.last_activity(&record.tmux_session))
            .map(str::to_owned),
        _ => None,
    };
    (status, activity, false)
}

pub(super) fn run_list(context: &CliContext, args: cli::ListArgs) -> i32 {
    match list_sessions(context, None) {
        Ok(results) => render_list_success(args.format, &results, context),
        Err(err) => render_error(LIST_COMMAND, args.format, err),
    }
}
