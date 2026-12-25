//! Bridge-side capture of the agy `usage_update` session update (#4928).
//!
//! A fresh agy conversation has no provider transcript until its first turn,
//! so the `usage_update` frames the ACP provider pushes around `session/new`
//! are the only context facts a live bridge can observe. The latest bounded
//! observation is persisted as a private per-session snapshot; the context
//! usage projection re-binds it to the record's provider-resume conversation
//! and reports it with source `agy-usage-update`. Without a snapshot the
//! fields stay the explicit unknown, never sentinel values.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CliContext, session_dir};

/// The private snapshot file inside the session directory.
const SNAPSHOT_FILE: &str = "agy-usage.json";

/// Largest context fact a JSON consumer represents exactly.
const SAFE_INTEGER_LIMIT: u64 = 9_007_199_254_740_991;

/// The provider-native `used`/`size` facts of one captured `usage_update`,
/// bound to the conversation that produced them and stamped at bridge
/// receipt time: the frames carry no provider timestamp of their own.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub(crate) conversation: String,
    pub(crate) used: u64,
    pub(crate) size: u64,
    pub(crate) observed_at: String,
}

impl Snapshot {
    /// Only bounded facts are retained or projected: a positive window and
    /// values inside the consumer safe-integer range.
    fn bounded(&self) -> bool {
        self.size >= 1 && self.size <= SAFE_INTEGER_LIMIT && self.used <= SAFE_INTEGER_LIMIT
    }
}

/// Threaded through the ACP protocol handlers: once armed with the session's
/// conversation, a matching `usage_update` notification is persisted
/// best-effort. Capture never fails the bridge and retains nothing beyond
/// the bounded facts.
pub(crate) struct Capture {
    context: CliContext,
    id: String,
    conversation: Mutex<Option<String>>,
}

impl Capture {
    pub(crate) fn new(context: &CliContext, id: &str) -> Self {
        Self {
            context: context.clone(),
            id: id.into(),
            conversation: Mutex::new(None),
        }
    }

    /// Bind capture to the conversation whose frames it accepts. The launch
    /// binding is the validated `session/new` response for a fresh session or
    /// the recorded conversation on resume; an in-place clear re-arms capture
    /// with the fresh conversation and the latest binding wins (#4934).
    pub(crate) fn arm(&self, conversation: &str) {
        *self.locked() = Some(conversation.into());
    }

    /// Observe one provider message. Only a bounded `usage_update` for the
    /// armed conversation is written; every other frame, and any write
    /// failure, is ignored without affecting the session.
    pub(crate) fn observe(&self, message: &Value) {
        let Some(conversation) = self.locked().clone() else {
            return;
        };
        let params = &message["params"];
        if message["method"] != "session/update"
            || params["update"]["sessionUpdate"] != "usage_update"
            || params["sessionId"].as_str() != Some(conversation.as_str())
        {
            return;
        }
        let (Some(used), Some(size)) = (
            params["update"]["used"].as_u64(),
            params["update"]["size"].as_u64(),
        ) else {
            return;
        };
        let snapshot = Snapshot {
            conversation: conversation.clone(),
            used,
            size,
            observed_at: jiff::Timestamp::now().to_string(),
        };
        if !snapshot.bounded() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&snapshot) else {
            return;
        };
        let _ = crate::write_private_file(&snapshot_path(&self.context, &self.id), &bytes);
    }

    /// The binding cell, recovering from a panicked writer: capture is
    /// best-effort display data and must never take the bridge down.
    fn locked(&self) -> MutexGuard<'_, Option<String>> {
        self.conversation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The session's persisted snapshot when it holds bounded facts. A missing,
/// corrupt or unbounded snapshot is the explicit unknown.
pub(crate) fn read_snapshot(context: &CliContext, id: &str) -> Option<Snapshot> {
    let bytes = std::fs::read(snapshot_path(context, id)).ok()?;
    let snapshot: Snapshot = serde_json::from_slice(&bytes).ok()?;
    snapshot.bounded().then_some(snapshot)
}

fn snapshot_path(context: &CliContext, id: &str) -> PathBuf {
    session_dir(context, id).join(SNAPSHOT_FILE)
}
