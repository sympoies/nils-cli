//! Reading one history archive record.

use std::fs;
use std::path::Path;

use super::{ArchivedSession, MAX_ARCHIVE_BYTES};

/// The archive record of `history_id` under `root`, when it is readable,
/// bounded, and names that history.
pub(crate) fn read_archive(root: &Path, history_id: &str) -> Option<ArchivedSession> {
    let path = root.join(format!("{history_id}.json"));
    if fs::metadata(&path).ok()?.len() > MAX_ARCHIVE_BYTES {
        return None;
    }
    serde_json::from_slice::<ArchivedSession>(&fs::read(path).ok()?)
        .ok()
        .filter(|archive| archive.history_id == history_id)
}
