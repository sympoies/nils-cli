//! Short-lived shared tmux inventory for daemon list reads.
use super::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct InventoryCache {
    snapshot: Mutex<Option<(Instant, PathBuf, TmuxSessionSnapshots)>>,
}

impl InventoryCache {
    pub(super) fn snapshot(&self, tmux: &Path) -> Option<TmuxSessionSnapshots> {
        let mut slot = self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((started, path, snapshot)) = slot.as_ref()
            && path == tmux
            && started.elapsed() < WINDOW
        {
            return Some(snapshot.clone());
        }
        let started = Instant::now();
        let snapshot = tmux_session_snapshots(tmux)?;
        if started.elapsed() >= WINDOW {
            *slot = None;
            return None;
        }
        *slot = Some((started, tmux.to_path_buf(), snapshot.clone()));
        Some(snapshot)
    }
}

pub(crate) fn serve_collector() -> crate::serve::SessionCollector {
    let cache = InventoryCache::default();
    Arc::new(move |context, tmux| list_sessions_for_serve_cached(context, Some(tmux), &cache))
}
