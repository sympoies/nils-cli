//! Private storage for history archive records.

use std::fs;
use std::path::Path;

use super::{ArchivedSession, HistoryError, MAX_ARCHIVE_BYTES};

/// The archive response uses ArchivedSession directly. Only its disk copy
/// carries the home, which may belong to an isolated provider account.
pub(super) fn encode(archive: &ArchivedSession) -> Result<Vec<u8>, HistoryError> {
    #[derive(serde::Serialize)]
    struct OnDisk<'a> {
        #[serde(flatten)]
        archive: &'a ArchivedSession,
        #[serde(skip_serializing_if = "Option::is_none")]
        agy_acp_home: Option<&'a Path>,
    }
    serde_json::to_vec_pretty(&OnDisk {
        archive,
        agy_acp_home: archive.agy_acp_home.as_deref(),
    })
    .map_err(|_| HistoryError::Io)
}

/// Preserve the newest verified agy model when a replacement archive is written
/// for the same history id. An older conversation archived last would otherwise
/// replace the choice the conversation most recently ran under.
pub(super) fn retain_newest_model(archive: &ArchivedSession, path: &Path) -> ArchivedSession {
    let previous = read_entry(path).ok();
    let mut merged = archive.clone();
    if let Some(existing) = previous
        .as_ref()
        .and_then(|prev| prev.agy_acp_model.as_ref())
    {
        let newer = merged
            .agy_acp_model
            .as_ref()
            .is_none_or(|current| existing.created_at > current.created_at);
        if newer {
            merged.agy_acp_model = Some(existing.clone());
        }
    }
    merged
}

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
    match read_entry(&path) {
        Ok(archive) if archive.history_id == history_id => Ok(Some(archive)),
        Err(HistoryError::NotFound) => Ok(None),
        _ => Err(HistoryError::Io),
    }
}

pub(super) fn read_entry(path: &Path) -> Result<ArchivedSession, HistoryError> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => HistoryError::NotFound,
            _ => HistoryError::Io,
        })?;
    let meta = file.metadata().map_err(|_| HistoryError::Io)?;
    if !meta.is_file() || meta.len() > MAX_ARCHIVE_BYTES {
        return Err(HistoryError::Io);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_ARCHIVE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| HistoryError::Io)?;
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(HistoryError::Io);
    }
    let archive: ArchivedSession = serde_json::from_slice(&bytes).map_err(|_| HistoryError::Io)?;
    // An agy archive selects a transcript, so require a private, matching record.
    if archive.provider == "agy"
        && (meta.nlink() != 1
            || meta.mode() & 0o077 != 0
            || meta.uid() != unsafe { libc::geteuid() }
            || path.file_stem() != Some(std::ffi::OsStr::new(&archive.history_id)))
    {
        return Err(HistoryError::Io);
    }
    Ok(archive)
}
