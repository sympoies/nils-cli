use super::*;
use std::sync::Arc;

use tokio::task::{JoinError, spawn_blocking};

pub(crate) async fn cached(
    context: CliContext,
    args: cli::GlanceArgs,
    cache: Arc<ReadCache>,
) -> Result<Result<GlanceResult, CliError>, JoinError> {
    let record_context = context.clone();
    let tmux_bin = resolve_tmux_bin(args.tmux_bin.as_deref());
    let (record, prior_boot) = match spawn_blocking(move || {
        let record = load_session_record(&record_context, &args.id)?;
        let prior_boot = recorded_runtime_is_from_prior_boot(&record);
        Ok((record, prior_boot))
    })
    .await?
    {
        Ok(record) => record,
        Err(error) => return Ok(Err(error)),
    };
    let observed = if prior_boot {
        None
    } else {
        let observed_at = jiff::Timestamp::now();
        match cache.glance(&tmux_bin, &record, args.tail).await {
            Ok(observation) => Some((observed_at, observation)),
            Err(error) => return Ok(Err(error)),
        }
    };
    spawn_blocking(move || collect(&context, record, &tmux_bin, args.tail, prior_boot, observed))
        .await
}
