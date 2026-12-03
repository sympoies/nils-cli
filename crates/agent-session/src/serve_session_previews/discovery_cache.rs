//! Reuse a complete preview's transcript selection while discovery can still
//! prove the same owner. The normal readers continue to produce the rows.
use super::*;
use crate::provider_prompt::history_root_for_record;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Component;

const CACHE_FILE: &str = "preview-source.json";
const MAX_CACHE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STAMP_ENTRIES: usize = 10_000;

#[derive(Deserialize, Serialize)]
struct Selection {
    layout: [u8; 32],
    history_path: PathBuf,
    prompt_path: PathBuf,
    codex_files: BTreeMap<PathBuf, FileGeneration>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
struct FileGeneration {
    device: u64,
    inode: u64,
    len: u64,
    modified: [i64; 2],
    changed: [i64; 2],
    access: [u32; 3],
}

impl FileGeneration {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
            modified: [metadata.mtime(), metadata.mtime_nsec()],
            changed: [metadata.ctime(), metadata.ctime_nsec()],
            access: [metadata.mode(), metadata.uid(), metadata.gid()],
        }
    }

    fn grew_from(self, previous: Self) -> bool {
        self.device == previous.device
            && self.inode == previous.inode
            && self.access == previous.access
            && self.len > previous.len
    }
}

struct Inputs {
    layout: [u8; 32],
    codex_files: BTreeMap<PathBuf, FileGeneration>,
}

struct Scope {
    key: ProviderPromptDiscoveryKey,
    history_id: String,
    source: HistorySource,
    prompt_root: PathBuf,
    sources: Vec<HistorySource>,
    session_dir: fs::File,
    cache_path: PathBuf,
}

pub(super) fn collect(
    context: &CliContext,
    args: &cli::PreviewsArgs,
    record: &SessionRecord,
    profiles: &AgentLaunchProfiles,
) -> Result<PreviewsResult, CliError> {
    let scope = Scope::new(context, record, profiles);
    let inputs = scope.as_ref().and_then(Scope::inputs);
    let observation = scope.as_ref().zip(inputs.as_ref());
    if let Some((scope, inputs)) = observation
        && let Some(selection) = scope.load()
        && scope.matches(&selection, inputs)
    {
        let catalog = history_catalog(context, profiles);
        if catalog.seed_preview_session(&scope.history_id, &scope.source, &selection.history_path) {
            let registry = scope.registry(&selection);
            let (result, prompt_path) = collect_with(context, args, record, &catalog, &registry)?;
            // Discard the entire preview if ownership became uncertain while
            // the normal readers were using the cached paths.
            if selection_usable(&result)
                && prompt_path.as_ref() == Some(&selection.prompt_path)
                && scope
                    .inputs()
                    .is_some_and(|after| scope.matches(&selection, &after))
            {
                return Ok(result);
            }
        }
    }

    let catalog = history_catalog(context, profiles);
    let registry = ProviderPromptDiscoveryRegistry::default();
    let (result, prompt_path) = collect_with(context, args, record, &catalog, &registry)?;
    if let Some((scope, inputs)) = observation
        && selection_usable(&result)
        && let Some(prompt_path) = prompt_path
        && let Some(history_path) = catalog.preview_path(&scope.history_id)
    {
        let mut selection = Selection {
            layout: inputs.layout,
            history_path,
            prompt_path,
            codex_files: inputs.codex_files.clone(),
        };
        if let Some(after) = scope.inputs()
            && scope.matches(&selection, &after)
        {
            selection.codex_files = after.codex_files;
            scope.save(&selection);
        }
    }
    Ok(result)
}

fn selection_usable(result: &PreviewsResult) -> bool {
    result.previews.last_prompt_state == Some(LastPromptState::Current)
        && result.history_error.is_none()
}

impl Scope {
    fn new(
        context: &CliContext,
        record: &SessionRecord,
        profiles: &AgentLaunchProfiles,
    ) -> Option<Self> {
        let key = ProviderPromptDiscoveryKey::from_record(record)?;
        if key.provider == "claude" && !key.provider_session_id.is_ascii() {
            return None;
        }
        let profile = crate::session_agent_profile(record);
        let prompt_root = history_root_for_record(record)?;
        let sources = profiles.history_sources();
        let source = sources
            .iter()
            .find(|source| {
                source.provider == key.provider
                    && source.agent_profile.as_deref() == profile
                    && (source.root == prompt_root
                        || (key.provider == "claude" && same_path(&source.root, &prompt_root)))
            })?
            .clone();
        let directory = crate::session_dir(context, &record.id);
        for path in [&context.state_dir, directory.parent()?] {
            if !owned_directory(&fs::symlink_metadata(path).ok()?) {
                return None;
            }
        }
        let session_dir = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&directory)
            .ok()?;
        if !owned_directory(&session_dir.metadata().ok()?) {
            return None;
        }
        Some(Self {
            history_id: provider_history::stable_history_id(
                &key.provider,
                profile,
                &key.provider_session_id,
            ),
            key,
            source,
            prompt_root,
            sources,
            session_dir,
            cache_path: directory.join(CACHE_FILE),
        })
    }

    fn registry(&self, selection: &Selection) -> ProviderPromptDiscoveryRegistry {
        let key = self.key.clone();
        let root = self.prompt_root.clone();
        let path = selection.prompt_path.clone();
        ProviderPromptDiscoveryRegistry {
            resolver: Arc::new(move |record| {
                if ProviderPromptDiscoveryKey::from_record(record).as_ref() == Some(&key)
                    && history_root_for_record(record).as_ref() == Some(&root)
                {
                    return ProviderPromptSource::for_history(
                        &key.provider,
                        &key.provider_session_id,
                        path.clone(),
                    );
                }
                ProviderPromptTail::resolve_source(record)
            }),
            ..ProviderPromptDiscoveryRegistry::default()
        }
    }

    fn path_in_source(&self, path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| extension == "jsonl")
            && path.strip_prefix(&self.source.root).is_ok_and(|relative| {
                relative
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))
            })
            && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
    }

    fn load(&self) -> Option<Selection> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.cache_path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        // SAFETY: geteuid only reads process identity.
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
            || metadata.len() > MAX_CACHE_BYTES
        {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_CACHE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_CACHE_BYTES {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }

    fn save(&self, selection: &Selection) {
        if let Ok(bytes) = serde_json::to_vec(selection)
            && bytes.len() as u64 <= MAX_CACHE_BYTES
        {
            let _ = crate::write_private_file_at(
                &self.session_dir,
                &self.cache_path,
                CACHE_FILE,
                &bytes,
            );
        }
    }

    fn matches(&self, selection: &Selection, inputs: &Inputs) -> bool {
        if selection.layout != inputs.layout
            || !self.path_in_source(&selection.history_path)
            || !same_path(&selection.history_path, &selection.prompt_path)
        {
            return false;
        }
        if self.key.provider == "codex"
            && selection
                .codex_files
                .get(&selection.history_path)
                .is_none_or(|old| inputs.codex_files.get(&selection.history_path) != Some(old))
        {
            return false;
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        inputs.codex_files.iter().all(|(path, current)| {
            let previous = selection.codex_files.get(path);
            if previous == Some(current) {
                return true;
            }
            // Codex discovers IDs from headers even for noncanonical filenames.
            // Inspect only a newly seen or growing file's header. A possible
            // match or an unproven change needs complete discovery.
            Instant::now() < deadline
                && previous.is_none_or(|old| current.grew_from(*old))
                && nils_provider_resume::codex_rollout_excludes_session(
                    path,
                    &self.key.provider_session_id,
                )
        })
    }

    fn inputs(&self) -> Option<Inputs> {
        // A runtime account may use a projects link into the History tree.
        // Recheck both root names so retargeting either one invalidates reuse.
        if !same_path(&self.source.root, &self.prompt_root) {
            return None;
        }
        let mut stamp = Stamp {
            digest: Sha256::new(),
            remaining: MAX_STAMP_ENTRIES,
            deadline: Instant::now() + Duration::from_secs(2),
            codex_files: BTreeMap::new(),
        };
        for value in [
            env!("CARGO_PKG_VERSION"),
            "preview-source-v2",
            &self.key.session_id,
            &self.key.launch_id,
            &self.key.tmux_session,
            &self.history_id,
            &self.key.generation.to_string(),
        ] {
            stamp.add(value.as_bytes());
        }
        stamp.add(self.prompt_root.as_os_str().as_encoded_bytes());
        for env in [
            "AGENT_SESSION_CODEX_RESUME_SCAN_MAX_ENTRIES",
            "AGENT_SESSION_CODEX_CAPTURE_MAX_ENTRIES",
            "AGENT_SESSION_CODEX_SCAN_SLICE_MS",
            "AGENT_SESSION_CLAUDE_RESUME_SCAN_MAX_ENTRIES",
            "AGENT_SESSION_CLAUDE_RESUME_SCAN_SLICE_MS",
        ] {
            let value = std::env::var_os(env);
            stamp.add(value.as_deref().unwrap_or_default().as_encoded_bytes());
        }

        // Another managed session cannot name a different physical transcript
        // for this session's ID. Its registry file is irrelevant to selection.
        let session = self.cache_path.parent()?;
        stamp.session_documents(session)?;
        if self.key.provider == "claude" {
            // Additions and removals affect the managed catalog's entry budget.
            // Updates inside other sessions do not change this directory.
            stamp.metadata(&fs::symlink_metadata(session.parent()?).ok()?);
        }
        let roots = self
            .sources
            .iter()
            .map(|source| canonical_root(&source.root))
            .collect::<Option<Vec<_>>>()?;
        for (source, root) in self.sources.iter().zip(&roots) {
            stamp.add(source.provider.as_bytes());
            stamp.add(
                source
                    .agent_profile
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes(),
            );
            stamp.add(source.root.as_os_str().as_encoded_bytes());
            let Some(root) = root else {
                stamp.add(b"missing");
                continue;
            };
            stamp.add(root.as_os_str().as_encoded_bytes());
            if source.provider != self.key.provider {
                // The full catalog reserves physical paths in scan order,
                // even if an earlier provider cannot parse the file.
                if self.sources.iter().zip(&roots).any(|(candidate, other)| {
                    candidate.provider == self.key.provider
                        && other
                            .as_ref()
                            .is_some_and(|other| root.starts_with(other) || other.starts_with(root))
                }) {
                    return None;
                }
                continue;
            }
            let transcript_id =
                (source.provider == "claude").then_some(self.key.provider_session_id.as_str());
            let depth = if transcript_id.is_some() {
                2
            } else {
                nils_provider_resume::CODEX_RESUME_SCAN_MAX_DEPTH
            };
            let initial_entries = stamp.remaining;
            stamp.provider_dir(&source.root, depth, transcript_id)?;
            if source == &self.source
                && source.provider == "codex"
                && initial_entries - stamp.remaining
                    > nils_provider_resume::CodexResumeScanBudget::from_env().max_entries
            {
                return None;
            }
        }
        (Instant::now() < stamp.deadline).then(|| Inputs {
            layout: stamp.digest.finalize().into(),
            codex_files: stamp.codex_files,
        })
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    fs::canonicalize(left)
        .ok()
        .zip(fs::canonicalize(right).ok())
        .is_some_and(|(left, right)| left == right)
}

fn canonical_root(root: &Path) -> Option<Option<PathBuf>> {
    if !root.is_absolute() {
        return None;
    }
    match fs::canonicalize(root) {
        Ok(physical) if physical.is_dir() => Some(Some(physical)),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(None),
        _ => None,
    }
}

fn owned_directory(metadata: &fs::Metadata) -> bool {
    // SAFETY: geteuid only reads process identity.
    metadata.is_dir()
        && metadata.uid() == unsafe { libc::geteuid() }
        && metadata.mode() & 0o022 == 0
}

struct Stamp {
    digest: Sha256,
    remaining: usize,
    deadline: Instant,
    codex_files: BTreeMap<PathBuf, FileGeneration>,
}

impl Stamp {
    fn add(&mut self, bytes: &[u8]) {
        self.digest.update((bytes.len() as u64).to_le_bytes());
        self.digest.update(bytes);
    }

    fn metadata(&mut self, metadata: &fs::Metadata) {
        self.add(&metadata.dev().to_le_bytes());
        self.add(&metadata.ino().to_le_bytes());
        self.add(&metadata.mode().to_le_bytes());
        self.add(&metadata.uid().to_le_bytes());
        self.add(&metadata.gid().to_le_bytes());
        self.add(&metadata.len().to_le_bytes());
        self.add(&metadata.mtime().to_le_bytes());
        self.add(&metadata.mtime_nsec().to_le_bytes());
        self.add(&metadata.ctime().to_le_bytes());
        self.add(&metadata.ctime_nsec().to_le_bytes());
    }

    fn entries(&mut self, directory: &Path) -> Option<Vec<fs::DirEntry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(directory).ok()? {
            self.remaining = self.remaining.checked_sub(1)?;
            if Instant::now() >= self.deadline {
                return None;
            }
            entries.push(entry.ok()?);
        }
        entries.sort_by_cached_key(fs::DirEntry::file_name);
        Some(entries)
    }

    fn provider_dir(&mut self, dir: &Path, depth: usize, claude_id: Option<&str>) -> Option<()> {
        for entry in self.entries(dir)? {
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            let extension = path.extension().and_then(|ext| ext.to_str());
            let claude_match = claude_id.is_some_and(|id| {
                extension.is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
                    && path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .is_some_and(|stem| stem.eq_ignore_ascii_case(id))
            });
            // The live Claude lookup treats a matching symlink or other
            // non-regular entry as an unresolved candidate.
            if claude_match && !kind.is_file() {
                return None;
            }
            if kind.is_dir() && depth > 0 {
                if !entry.metadata().ok()?.is_dir() {
                    return None;
                }
                self.provider_dir(&path, depth - 1, claude_id)?;
            } else if kind.is_file()
                && (claude_match || (claude_id.is_none() && extension == Some("jsonl")))
            {
                let metadata = entry.metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                if claude_match {
                    self.add(path.as_os_str().as_encoded_bytes());
                    self.metadata(&metadata);
                } else {
                    self.codex_files
                        .insert(path, FileGeneration::from_metadata(&metadata));
                }
            }
        }
        Some(())
    }

    fn session_documents(&mut self, dir: &Path) -> Option<()> {
        for name in ["session.json", crate::SESSION_RESUME_FILE] {
            self.add(name.as_bytes());
            match fs::symlink_metadata(dir.join(name)) {
                Ok(metadata) if metadata.is_file() && metadata.len() <= 1024 * 1024 => {
                    self.metadata(&metadata);
                }
                Err(error) if error.kind() == ErrorKind::NotFound => self.add(b"missing"),
                _ => return None,
            }
        }
        Some(())
    }
}
