//! Coalesce daemon glance probes without caching the rest of the projection.
use super::*;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(250);
const LIMIT: usize = 256;
const MAX_TAIL_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct ReadCache {
    entries: Mutex<HashMap<String, (Instant, Value)>>,
}

impl ReadCache {
    fn get<T: Clone>(
        &self,
        key: String,
        read: impl FnOnce() -> T,
        encode: impl Fn(&T) -> Value,
        decode: impl Fn(&Value) -> Option<T>,
    ) -> T {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (at, _)| at.elapsed() < WINDOW);
        if let Some(value) = entries.get(&key).and_then(|(_, value)| decode(value)) {
            return value;
        }
        let at = Instant::now();
        let value = read();
        if at.elapsed() < WINDOW {
            if entries.len() >= LIMIT {
                entries.clear();
            }
            entries.insert(key, (at, encode(&value)));
        }
        value
    }

    pub(super) fn status(&self, tmux: &Path, record: &SessionRecord) -> String {
        self.get(
            format!("status:{}", identity(record)),
            || live_status(tmux, &record.tmux_session),
            |v| json!(v),
            |v| v.as_str().map(str::to_owned),
        )
    }
    pub(super) fn tail(
        &self,
        tmux: &Path,
        record: &SessionRecord,
        lines: usize,
    ) -> Result<String, CliError> {
        // Failures are not cached, so the next request retries the live probe.
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (at, _)| at.elapsed() < WINDOW);
        let key = format!("tail:{}:{lines}", identity(record));
        if let Some(value) = entries.get(&key).and_then(|(_, value)| value.as_str()) {
            return Ok(value.to_owned());
        }
        let at = Instant::now();
        let value = capture_pane_tail(record, lines, tmux)?;
        if at.elapsed() < WINDOW && value.len() <= MAX_TAIL_BYTES {
            if entries.len() >= LIMIT {
                entries.clear();
            }
            entries.insert(key, (at, json!(value)));
        }
        Ok(value)
    }
    pub(super) fn activity(&self, tmux: &Path, record: &SessionRecord) -> Option<String> {
        self.get(
            format!("activity:{}", identity(record)),
            || tmux_window_activity_at(tmux, &record.tmux_session),
            |v| json!(v),
            |v| serde_json::from_value(v.clone()).ok(),
        )
    }
}

fn identity(record: &SessionRecord) -> String {
    json!([
        record.id,
        record.tmux_session,
        record.created_at,
        record
            .runtime
            .as_ref()
            .map(|runtime| (&runtime.launch_id, runtime.generation)),
    ])
    .to_string()
}
