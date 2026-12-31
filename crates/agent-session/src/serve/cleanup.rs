//! Local retention runs on every serve role, independently of relay/board use.
use super::*;

mod archive_reconcile;

const TMP_SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

pub(super) async fn bind_listener_and_start_delete_tombstone_cleanup(
    context: &CliContext,
    bind: SocketAddr,
    tmux_bin: &Path,
    cache: Arc<crate::glance::ReadCache>,
) -> io::Result<tokio::net::TcpListener> {
    let listener = tokio::net::TcpListener::bind(bind).await?;
    start_boot_recovery(context.clone(), tmux_bin.to_path_buf(), cache).await;
    // No daemon owns a prompt wait that survived a restart; nothing was pasted.
    // The walk runs in the background; only markers of another boot qualify.
    let recovery_context = context.clone();
    tokio::task::spawn_blocking(move || {
        super::prompt_receipts::waiting::abandon_unfinished(&recovery_context)
    });
    let cleanup_context = context.clone();
    std::thread::spawn(move || {
        let _ = cleanup_session_delete_tombstones(
            &cleanup_context,
            SESSION_DELETE_TOMBSTONE_CLEANUP_LIMIT,
        );
    });
    tokio::spawn(tmp_maintenance(context.clone(), tmux_bin.to_path_buf()));
    archive_reconcile::start(context, tmux_bin);
    Ok(listener)
}

async fn start_boot_recovery(
    context: CliContext,
    tmux: PathBuf,
    cache: Arc<crate::glance::ReadCache>,
) {
    let run = move |context: CliContext, tmux: PathBuf, ids: Option<Vec<String>>| {
        // Recovery resumes sessions, so a read after it must see the new panes.
        let mutation = super::tmux_cache::Mutation(cache.clone());
        async move {
            tokio::task::spawn_blocking(move || {
                let _mutation = mutation;
                crate::runtime_environment::boot_recovery::recover(&context, &tmux, ids)
            })
            .await
        }
    };
    let mut pending = match run(context.clone(), tmux.clone(), None).await {
        Ok(Ok(pending)) => pending,
        Ok(Err(error)) => {
            eprintln!("warning: boot recovery failed: {}", error.code());
            return;
        }
        Err(_) => {
            eprintln!("warning: boot recovery worker failed");
            return;
        }
    };
    if pending.is_empty() {
        return;
    }
    eprintln!("warning: boot recovery incomplete; retrying locked sessions");
    tokio::spawn(async move {
        let mut delay = 5;
        loop {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            pending = match run(context.clone(), tmux.clone(), Some(pending)).await {
                Ok(Ok(pending)) => pending,
                Ok(Err(error)) => {
                    eprintln!("warning: boot recovery failed: {}", error.code());
                    break;
                }
                Err(_) => {
                    eprintln!("warning: boot recovery worker failed");
                    break;
                }
            };
            if pending.is_empty() {
                break;
            }
            delay = (delay * 2).min(60);
        }
    });
}

async fn tmp_maintenance(context: CliContext, tmux_bin: PathBuf) {
    let mut receipts = crate::start_resume::deleted_codex::storage::Sweep::default();
    let mut interval = tokio::time::interval(TMP_SWEEP_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        // The first tick is immediate; subsequent passes require no launches.
        interval.tick().await;
        let context = context.clone();
        let tmux_bin = tmux_bin.clone();
        let result = tokio::task::spawn_blocking(move || {
            use crate::runtime_environment::session_tmp as tmp;
            receipts.cleanup(&context, crate::coordination::now_epoch());
            (
                receipts,
                tmp::sweep(&context, &tmux_bin, tmp::grace_from_env(), None),
            )
        })
        .await;
        let Ok((cursor, result)) = result else {
            receipts = Default::default();
            eprintln!("warning: session-tmp-sweep-failed");
            continue;
        };
        receipts = cursor;
        match result {
            Ok(report) => eprintln!(
                "session-tmp-sweep: removed={} retained={}",
                report.removed,
                report.retained.values().sum::<usize>()
            ),
            _ => eprintln!("warning: session-tmp-sweep-failed"),
        }
    }
}

#[cfg(test)]
mod tests;
