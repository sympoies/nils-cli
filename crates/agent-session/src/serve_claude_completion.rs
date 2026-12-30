use super::*;

pub(super) async fn activity_refresh_snapshot(
    session_collector: SessionCollector,
    context: CliContext,
    tmux_bin: PathBuf,
) -> Result<Vec<ActivityStreamSession>, String> {
    tokio::task::spawn_blocking(move || {
        collect_activity_stream_sessions(&session_collector, &context, &tmux_bin)
    })
    .await
    .map_err(|_| "serve-task-failed".to_owned())?
    .map_err(|error| {
        let code = error.code();
        if (1..=64).contains(&code.len())
            && code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            code.to_owned()
        } else {
            "activity-snapshot-failed".to_owned()
        }
    })
}
