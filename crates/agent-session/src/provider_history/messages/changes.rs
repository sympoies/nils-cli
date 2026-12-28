//! A bounded probe of the same selected transcript as the history messages GET.
use super::*;
use std::io;
use std::os::unix::fs::FileExt;

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;

const SAMPLE_BYTES: u64 = 64 * 1024;
const ANCHOR_BYTES: u64 = 256;
const RETRY_INTERVAL: Duration = Duration::from_secs(1);
const MAX_REBIND_ATTEMPTS: u8 = 2;

pub(crate) enum WatchError {
    History(HistoryError),
    Unsupported,
}

impl HistoryCatalog {
    pub(crate) fn watch_changes(&self, id: &str) -> Result<ChangeWatch, WatchError> {
        if !is_stable_history_id(id) {
            return Err(WatchError::History(HistoryError::NotFound));
        }
        let started = Instant::now();
        let mut session = self.change_session(id, None)?;
        let changed = !session.catalog_stamp.digest.is_empty()
            && incremental_catalog_generation_changed(std::slice::from_ref(&session));
        if changed {
            // A rotation while the client was disconnected can predate this
            // watch but still be newer than the catalog used by messages GET.
            session = self.change_session(id, Some(started))?;
        }
        ChangeWatch::open(self, &session, changed)
    }

    fn change_session(
        &self,
        id: &str,
        refresh_after: Option<Instant>,
    ) -> Result<HistorySession, WatchError> {
        if let Some(session) = self.direct_session(id) {
            return Ok(session);
        }
        let snapshot = match refresh_after {
            Some(observed) => self.change_snapshot_after(observed),
            None => self.snapshot(),
        };
        snapshot
            .sessions
            .iter()
            .find(|session| session.id == id)
            .cloned()
            .ok_or(WatchError::History(HistoryError::NotFound))
    }

    fn change_snapshot_after(&self, observed: Instant) -> Arc<CatalogSnapshot> {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.refreshed_at.is_some_and(|at| at >= observed)
            && let Some(snapshot) = &cache.snapshot
        {
            return Arc::clone(snapshot);
        }
        // Streams broken by the same rotation share the first fresh snapshot.
        // Publish it atomically for the subsequent ordinary messages GET.
        let snapshot = Arc::new(scan_catalog(
            &self.sources,
            &self.dsh_sources,
            &self.archives_root,
            &self.stars_root,
            self.session_state_dir.as_deref(),
        ));
        cache.snapshot = Some(Arc::clone(&snapshot));
        cache.refreshed_at = Some(Instant::now());
        snapshot
    }
}

pub(crate) struct ChangeWatch {
    path: PathBuf,
    root: PathBuf,
    configured_root: PathBuf,
    claude: Option<HistorySession>,
    directories: Vec<FileStamp>,
    probe: FileProbe,
    last_probe: Instant,
    retry_after: Option<Instant>,
    rebind_attempts: u8,
}

impl ChangeWatch {
    fn open(
        catalog: &HistoryCatalog,
        session: &HistorySession,
        verify_identity: bool,
    ) -> Result<Self, WatchError> {
        let last_probe = Instant::now();
        if !matches!(session.provider.as_str(), "claude" | "codex") {
            return Err(WatchError::Unsupported);
        }
        catalog
            .check_claude_source(session)
            .map_err(WatchError::History)?;
        let local = catalog.local_source(session).map_err(WatchError::History)?;
        let source = local
            .as_ref()
            .or_else(|| {
                catalog.sources.iter().find(|source| {
                    source.provider == session.provider
                        && source.agent_profile == session.agent_profile
                        && session.transcript_path.starts_with(&source.root)
                })
            })
            .ok_or(WatchError::History(HistoryError::NotFound))?;
        let relative = session
            .transcript_path
            .strip_prefix(&source.root)
            .expect("matched source root");
        let root = fs::canonicalize(&source.root).map_err(read_failed)?;
        let path = root.join(relative);
        let directories = directory_stamps(&path, &root, &source.root).map_err(read_failed)?;
        let (mut file, stamp) = open_transcript(&path).map_err(read_failed)?;
        if verify_identity && !matches_session(&path, &mut file, session) {
            return Err(WatchError::History(HistoryError::NotFound));
        }
        let probe = FileProbe::from_open(&file, stamp).map_err(read_failed)?;
        Ok(Self {
            path,
            root,
            configured_root: source.root.clone(),
            claude: (session.provider == "claude" && session.agent_profile.is_none())
                .then(|| session.clone()),
            directories,
            probe,
            last_probe,
            retry_after: None,
            rebind_attempts: 0,
        })
    }

    pub(crate) fn sample(&mut self, catalog: &HistoryCatalog, id: &str) -> Option<bool> {
        if self.rebind_attempts >= MAX_REBIND_ATTEMPTS {
            return None;
        }
        if let Some(state) = catalog.session_state_dir.as_deref()
            && self.configured_root.starts_with(state.join("local-claude"))
        {
            let dir = self.configured_root.parent()?;
            crate::session_config_dir::local_claude::project_root(state, dir)?;
        }
        let started = Instant::now();
        if let Ok(directories) = directory_stamps(&self.path, &self.root, &self.configured_root)
            && self.same_configured_root(&directories)
            && let Ok((file, stamp)) = open_transcript(&self.path)
            && self.probe.stamp.same_file(&stamp)
        {
            // Sibling writes can change directory stamps while the watched
            // inode stays live. Keep following it without catalog discovery.
            self.directories = directories;
            self.last_probe = started;
            self.retry_after = None;
            self.rebind_attempts = 0;
            // Probe offsets commit only after a successful sample.
            let changed = self.probe.sample(&file, stamp).unwrap_or(false);
            if changed && let Some(session) = &self.claude {
                catalog.check_claude_source(session).ok()?;
            }
            return Some(changed);
        }
        if self.retry_after.is_some_and(|at| started < at) {
            return Some(false);
        }
        if let Ok(replacement) = catalog
            .change_session(id, Some(self.last_probe))
            .and_then(|session| Self::open(catalog, &session, true))
        {
            *self = replacement;
            return Some(true);
        }
        // Give a rotation gap one delayed retry. A stream that loses its
        // source then ends, so it cannot keep rebuilding an empty catalog.
        self.rebind_attempts += 1;
        self.last_probe = Instant::now();
        self.retry_after = Some(self.last_probe + RETRY_INTERVAL);
        (self.rebind_attempts < MAX_REBIND_ATTEMPTS).then_some(false)
    }

    fn same_configured_root(&self, directories: &[FileStamp]) -> bool {
        self.configured_root == self.root
            || self
                .directories
                .last()
                .zip(directories.last())
                .is_some_and(|(previous, latest)| previous.same_file(latest))
    }
}

fn matches_session(path: &Path, file: &mut fs::File, session: &HistorySession) -> bool {
    if session.provider == "codex" {
        nils_provider_resume::read_codex_resumable_session_meta_from_file(file)
            .is_some_and(|metadata| metadata.session_id == session.provider_session_id)
    } else {
        nils_provider_resume::read_claude_session_cwd(path, &session.provider_session_id).is_some()
    }
}

fn read_failed(_: io::Error) -> WatchError {
    WatchError::History(HistoryError::Io)
}

fn directory_stamps(
    path: &Path,
    root: &Path,
    configured_root: &Path,
) -> io::Result<Vec<FileStamp>> {
    let mut stamps = Vec::new();
    for directory in path
        .ancestors()
        .skip(1)
        .take_while(|directory| directory.starts_with(root))
    {
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        stamps.push(FileStamp::of(&metadata));
    }
    if configured_root != root {
        stamps.push(FileStamp::of(&fs::metadata(configured_root)?));
    }
    Ok(stamps)
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    fn same_file(&self, other: &Self) -> bool {
        self.device == other.device && self.inode == other.inode
    }
}

struct FileProbe {
    stamp: FileStamp,
    scanned: u64,
    anchor: [u8; 32],
}

impl FileProbe {
    fn from_open(file: &fs::File, stamp: FileStamp) -> io::Result<Self> {
        let scanned = stamp.len;
        let anchor = read_anchor(file, scanned)?;
        Ok(Self {
            stamp,
            scanned,
            anchor,
        })
    }

    fn sample(&mut self, file: &fs::File, stamp: FileStamp) -> io::Result<bool> {
        if stamp == self.stamp && self.scanned == stamp.len {
            return Ok(false);
        }
        let rewritten = stamp.len < self.stamp.len
            || (stamp.len == self.stamp.len && stamp != self.stamp)
            || read_anchor(file, self.scanned)? != self.anchor;
        let (scanned, changed) = if rewritten {
            (stamp.len, true)
        } else {
            scan_append(file, self.scanned, stamp.len)?
        };
        let anchor = read_anchor(file, scanned)?;
        *self = Self {
            stamp,
            scanned,
            anchor,
        };
        Ok(changed)
    }
}

fn open_transcript(path: &Path) -> io::Result<(fs::File, FileStamp)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, FileStamp::of(&metadata)))
}

fn read_anchor(file: &fs::File, offset: u64) -> io::Result<[u8; 32]> {
    let start = offset.saturating_sub(ANCHOR_BYTES);
    let mut bytes = [0; ANCHOR_BYTES as usize];
    let anchor = &mut bytes[..(offset - start) as usize];
    file.read_exact_at(anchor, start)?;
    Ok(Sha256::digest(anchor).into())
}

fn scan_append(file: &fs::File, start: u64, end: u64) -> io::Result<(u64, bool)> {
    let mut bytes = vec![0; (end - start).min(SAMPLE_BYTES) as usize];
    if end - start > SAMPLE_BYTES {
        // A burst of complete rows can coalesce immediately. If its tail is
        // partial, advance the forward scan so earlier complete rows still
        // get a signal without a transcript-sized read.
        file.read_exact_at(&mut bytes, end - SAMPLE_BYTES)?;
        if bytes.contains(&b'\n') {
            return Ok((end, true));
        }
    }
    file.read_exact_at(&mut bytes, start)?;
    Ok((start + bytes.len() as u64, bytes.contains(&b'\n')))
}
