//! Share bounded daemon inventory and pane captures across readers.
use super::*;
use crate::tmux_inventory::serve::{self, Snapshot, WINDOW};

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

mod flights;
pub(super) mod pane;

use flights::GlanceFlights;

struct Flight<T> {
    generation: u64,
    started: Instant,
    result: OnceLock<Option<Arc<T>>>,
}

struct Reads<K, T> {
    entries: Mutex<HashMap<K, Arc<Flight<T>>>>,
    window: Duration,
}

impl<K, T> Default for Reads<K, T> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            window: WINDOW,
        }
    }
}

impl<K: Clone + Eq + Hash, T> Reads<K, T> {
    fn get(&self, key: K, generation: u64, read: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
        loop {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|_, flight| {
                flight.result.get().is_none()
                    || (flight.generation >= generation && flight.started.elapsed() < self.window)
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
            if value.is_none() {
                entries.remove(&key);
            }
            // Existing waiters still receive a slow result or a failure. A
            // later request retries a failed flight and never reuses old data.
            let _ = flight.result.set(value.clone());
            return value;
        }
    }
}

#[derive(Default)]
pub(crate) struct ReadCache {
    generation: AtomicU64,
    inventory: Reads<PathBuf, Snapshot>,
    glances: GlanceFlights,
}

impl ReadCache {
    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// A cache whose inventory stays reusable for `window`, so a test can
    /// hold a warm snapshot without depending on the wall clock.
    #[cfg(test)]
    pub(crate) fn with_inventory_window(window: Duration) -> Self {
        Self {
            inventory: Reads {
                window,
                ..Reads::default()
            },
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(crate) fn snapshot(&self, tmux: &Path) -> Option<Arc<Snapshot>> {
        self.inventory.get(
            tmux.to_owned(),
            self.generation.load(Ordering::Acquire),
            || serve::refresh(tmux),
        )
    }

    pub(super) async fn glance(
        &self,
        tmux: &Path,
        record: &SessionRecord,
        lines: usize,
    ) -> Result<pane::Observation, CliError> {
        let observed = self
            .glances
            .observe(tmux, record, lines, self.generation.load(Ordering::Acquire))
            .await;
        match observed {
            pane::Observation::CaptureFailed => Err(pane::capture_error(record)),
            observation => Ok(observation),
        }
    }
}

#[cfg(test)]
mod tests;
