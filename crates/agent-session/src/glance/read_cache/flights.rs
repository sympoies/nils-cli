//! Batch pending captures within a daemon-wide probe limit.
use super::pane::{self, Observation};
use crate::{SessionRecord, TmuxRuntimeIdentity, persisted_tmux_runtime_identity};
use std::collections::{HashMap, hash_map::Entry};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, watch};

// Inventory refreshes have their own single flight. Glance captures can read
// up to 4 MiB and start two pipe readers, so cap their work across all targets.
const MAX_CONCURRENT_GLANCE_PROBES: usize = 4;
const GLANCE_INTAKE_WINDOW: Duration = Duration::from_millis(15);

type Pending = watch::Sender<Option<Arc<Observation>>>;

struct ProbeQueue {
    active: Arc<Semaphore>,
    pending: Mutex<HashMap<Target, Pending>>,
}

pub(super) struct GlanceFlights(Arc<ProbeQueue>);

impl Default for GlanceFlights {
    fn default() -> Self {
        Self(Arc::new(ProbeQueue {
            active: Arc::new(Semaphore::new(MAX_CONCURRENT_GLANCE_PROBES)),
            pending: Mutex::default(),
        }))
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct Target {
    tmux: PathBuf,
    session: String,
    id: String,
    lines: usize,
    write_generation: u64,
    launch: Option<(String, u64)>,
    expected_pane: Option<(String, String, i32)>,
}

impl GlanceFlights {
    pub(super) async fn observe(
        &self,
        tmux: &Path,
        record: &SessionRecord,
        lines: usize,
        generation: u64,
    ) -> Observation {
        let expected = persisted_tmux_runtime_identity(record).ok().flatten();
        let target = Target {
            tmux: tmux.to_path_buf(),
            session: record.tmux_session.clone(),
            id: record.id.clone(),
            lines,
            write_generation: generation,
            launch: record
                .runtime
                .as_ref()
                .map(|runtime| (runtime.launch_id.clone(), runtime.generation)),
            expected_pane: expected
                .as_ref()
                .map(|pane| (pane.session_id.clone(), pane.pane_id.clone(), pane.pane_pid)),
        };
        let (mut pending, joined) = self.join_or_start(target.clone());
        let result = pending
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|value| value.clone());
        let Some(result) = result else {
            return Observation::CaptureFailed;
        };
        // A fresh read can see an out-of-band replacement under the same
        // name. A follower may only reuse a capture matching its known pane.
        if joined && contradicts_record(&result, expected.as_ref()) {
            return self.0.read(target, false).await;
        }
        Arc::unwrap_or_clone(result)
    }

    fn join_or_start(&self, target: Target) -> (watch::Receiver<Option<Arc<Observation>>>, bool) {
        let queue = &self.0;
        let mut pending = queue.pending.lock().unwrap_or_else(|err| err.into_inner());
        match pending.entry(target.clone()) {
            Entry::Occupied(entry) => (entry.get().subscribe(), true),
            Entry::Vacant(entry) => {
                let (tx, rx) = watch::channel(None);
                entry.insert(tx.clone());
                let queue = queue.clone();
                // The task owns the flight even if the first client disconnects.
                tokio::spawn(async move {
                    tokio::time::sleep(GLANCE_INTAKE_WINDOW).await;
                    let result = Arc::new(queue.read(target, true).await);
                    tx.send_replace(Some(result));
                });
                (rx, false)
            }
        }
    }
}

impl ProbeQueue {
    async fn read(&self, target: Target, seal_pending: bool) -> Observation {
        // Queue while async, before occupying a blocking worker or pipe readers.
        let permit = self.active.clone().acquire_owned().await;
        if seal_pending {
            // Admit no new readers after dispatch. tmux can replace the pane
            // independently of the registry and the daemon's write fence.
            self.pending
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&target);
        }
        let Ok(permit) = permit else {
            return Observation::CaptureFailed;
        };
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            pane::observe(&target.tmux, &target.session, target.lines)
        })
        .await
        .unwrap_or(Observation::CaptureFailed)
    }
}

fn contradicts_record(observed: &Observation, expected: Option<&TmuxRuntimeIdentity>) -> bool {
    match (observed, expected) {
        (Observation::Running { identity, .. }, Some(expected)) => {
            !identity.matches_runtime(expected)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
