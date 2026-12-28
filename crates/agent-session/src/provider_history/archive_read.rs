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

/// The archive record of `history_id` under `root`, when it is readable,
/// bounded, and names that history.
pub(crate) fn read_archive(root: &Path, history_id: &str) -> Option<ArchivedSession> {
    let path = root.join(format!("{history_id}.json"));
    read_entry(&path).filter(|archive| archive.history_id == history_id)
}

pub(super) fn read_entry(path: &Path) -> Option<ArchivedSession> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_ARCHIVE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_ARCHIVE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return None;
    }
    let archive: ArchivedSession = serde_json::from_slice(&bytes).ok()?;
    // An agy archive selects a transcript, so require a private, matching record.
    if archive.provider == "agy"
        && (meta.nlink() != 1
            || meta.mode() & 0o077 != 0
            || meta.uid() != unsafe { libc::geteuid() }
            || path.file_stem()?.to_str()? != archive.history_id)
    {
        return None;
    }
    Some(archive)
}
