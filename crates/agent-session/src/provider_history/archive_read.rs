//! Reading one history archive record.

use std::fs;
use std::path::Path;

use super::{ArchivedSession, HistoryError, MAX_ARCHIVE_BYTES};

/// The archive record of `history_id` under `root`, when it is readable,
/// bounded, and names that history.
pub(crate) fn read_archive(root: &Path, history_id: &str) -> Option<ArchivedSession> {
    read_archive_for_resume(root, history_id).ok().flatten()
}

/// A failed metadata read cannot authorize a launch on the default account.
pub(crate) fn read_archive_for_resume(
    root: &Path,
    history_id: &str,
) -> Result<Option<ArchivedSession>, HistoryError> {
    let path = root.join(format!("{history_id}.json"));
    match fs::metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(metadata) if metadata.len() <= MAX_ARCHIVE_BYTES => {}
        _ => return Err(HistoryError::Io),
    }
    let bytes = fs::read(path).map_err(|_| HistoryError::Io)?;
    let archive: ArchivedSession = serde_json::from_slice(&bytes).map_err(|_| HistoryError::Io)?;
    if archive.history_id != history_id {
        return Err(HistoryError::Io);
    }
    Ok(Some(archive))
}
