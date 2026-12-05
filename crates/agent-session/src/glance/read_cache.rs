//! Share bounded daemon inventory and pane captures across readers.
use super::*;
use crate::tmux_inventory::serve::{self, Snapshot, WINDOW};

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

pub(super) mod pane;

struct Flight<T> {
    generation: u64,
    started: Instant,
    result: OnceLock<Option<Arc<T>>>,
}

struct Reads<K, T> {
    entries: Mutex<HashMap<K, Arc<Flight<T>>>>,
}

impl<K, T> Default for Reads<K, T> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }
}

impl<K: Clone + Eq + Hash, T> Reads<K, T> {
    fn get(
        &self,
        key: K,
        generation: u64,
        read: impl FnOnce() -> Option<T>,
        retain_success: bool,
    ) -> Option<Arc<T>> {
        loop {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|_, flight| {
                flight.result.get().is_none()
                    || (flight.generation >= generation && flight.started.elapsed() < WINDOW)
            });
            if let Some(flight) = entries.get(&key).cloned() {
                drop(entries);
                let result = flight.result.wait();
                if flight.generation >= generation {
                    return result.clone();
                }
                continue;
            }
            let flight = Arc::new(Flight {
                generation,
                started: Instant::now(),
                result: OnceLock::new(),
            });
            entries.insert(key.clone(), flight.clone());
            drop(entries);

            let value = read().map(Arc::new);
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if !retain_success || value.is_none() {
                entries.remove(&key);
            }
            // Existing waiters still receive a slow result or a failure. A
            // later request retries a failed flight and never reuses old data.
            let _ = flight.result.set(value.clone());
            return value;
        }
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct GlanceTarget {
    tmux: PathBuf,
    session: String,
    lines: usize,
}

#[derive(Default)]
pub(crate) struct ReadCache {
    generation: AtomicU64,
    inventory: Reads<PathBuf, Snapshot>,
    glances: Reads<GlanceTarget, pane::Observation>,
}

impl ReadCache {
    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn snapshot(&self, tmux: &Path) -> Option<Arc<Snapshot>> {
        self.inventory.get(
            tmux.to_owned(),
            self.generation.load(Ordering::Acquire),
            || serve::refresh(tmux),
            true,
        )
    }

    pub(super) fn glance(
        &self,
        tmux: &Path,
        record: &SessionRecord,
        lines: usize,
    ) -> Result<pane::Observation, CliError> {
        // A pane can be replaced outside serve without advancing the write
        // generation. Share only overlapping reads of the same target.
        let probe = self.glances.get(
            GlanceTarget {
                tmux: tmux.to_owned(),
                session: record.tmux_session.clone(),
                lines,
            },
            self.generation.load(Ordering::Acquire),
            || Some(pane::observe(tmux, &record.tmux_session, lines)),
            false,
        );
        match probe.as_deref() {
            Some(pane::Observation::CaptureFailed) => Err(pane::capture_error(record)),
            Some(observation) => Ok(observation.clone()),
            None => Ok(pane::Observation::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests;
