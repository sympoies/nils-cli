//! Reuse a complete preview's transcript selection while its discovery inputs
//! are unchanged. Prompt and message rows still come from the normal readers.
use super::*;
use crate::provider_prompt::history_root_for_record;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Component;

const CACHE_FILE: &str = "preview-source.json";
const MAX_CACHE_BYTES: u64 = 16 * 1024;
const MAX_STAMP_ENTRIES: usize = 10_000;

#[derive(Deserialize, Serialize)]
struct Selection {
    stamp: [u8; 32],
    path: PathBuf,
}

struct Scope {
    key: ProviderPromptDiscoveryKey,
    history_id: String,
    source: HistorySource,
    sources: Vec<HistorySource>,
    sessions: PathBuf,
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
    let stamp = scope.as_ref().and_then(Scope::stamp);
    let cache = scope.as_ref().zip(stamp.as_ref());
    if let Some((scope, stamp)) = cache
        && let Some(path) = scope.load(stamp)
    {
        let catalog = history_catalog(context, profiles);
        if catalog.seed_preview_session(&scope.history_id, &scope.source, &path) {
            let key = scope.key.clone();
            let root = scope.source.root.clone();
            let resolver_path = path.clone();
            let registry = ProviderPromptDiscoveryRegistry {
                resolver: Arc::new(move |record| {
                    if ProviderPromptDiscoveryKey::from_record(record).as_ref() == Some(&key)
                        && history_root_for_record(record).as_ref() == Some(&root)
                    {
                        return ProviderPromptSource::for_history(
                            &key.provider,
                            &key.provider_session_id,
                            resolver_path.clone(),
                        );
                    }
                    ProviderPromptTail::resolve_source(record)
                }),
                ..ProviderPromptDiscoveryRegistry::default()
            };
            let (result, prompt_path) = collect_with(context, args, record, &catalog, &registry)?;
            // Discard the entire preview if discovery inputs changed while
            // the normal readers were using the cached path.
            if selection_usable(&result)
                && prompt_path.as_ref() == Some(&path)
                && scope.stamp().as_ref() == Some(stamp)
            {
                return Ok(result);
            }
        }
    }

    let catalog = history_catalog(context, profiles);
    let registry = ProviderPromptDiscoveryRegistry::default();
    let (result, prompt_path) = collect_with(context, args, record, &catalog, &registry)?;
    if let Some((scope, stamp)) = cache
        && selection_usable(&result)
        && let Some(path) = prompt_path
        && scope.path_in_source(&path)
        && catalog.preview_path(&scope.history_id).as_ref() == Some(&path)
        && scope.stamp().as_ref() == Some(stamp)
    {
        scope.save(*stamp, path);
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
        let profile = crate::session_agent_profile(record);
        let root = history_root_for_record(record)?;
        let sources = profiles.history_sources();
        let source = sources
            .iter()
            .find(|source| {
                source.provider == key.provider
                    && source.agent_profile.as_deref() == profile
                    && source.root == root
            })?
            .clone();
        let directory = crate::session_dir(context, &record.id);
        let sessions = directory.parent()?.to_path_buf();
        for path in [&context.state_dir, &sessions] {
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
            sources,
            sessions,
            session_dir,
            cache_path: directory.join(CACHE_FILE),
        })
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

    fn load(&self, stamp: &[u8; 32]) -> Option<PathBuf> {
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
        let selection = serde_json::from_slice::<Selection>(&bytes).ok()?;
        (bytes.len() as u64 <= MAX_CACHE_BYTES
            && &selection.stamp == stamp
            && self.path_in_source(&selection.path))
        .then_some(selection.path)
    }

    fn save(&self, stamp: [u8; 32], path: PathBuf) {
        if let Ok(bytes) = serde_json::to_vec(&Selection { stamp, path })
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

    fn stamp(&self) -> Option<[u8; 32]> {
        let mut stamp = Stamp {
            digest: Sha256::new(),
            remaining: MAX_STAMP_ENTRIES,
            deadline: Instant::now() + Duration::from_secs(2),
        };
        for value in [
            env!("CARGO_PKG_VERSION"),
            "preview-source-v1",
            &self.key.session_id,
            &self.key.launch_id,
            &self.key.tmux_session,
            &self.history_id,
            &self.key.generation.to_string(),
        ] {
            stamp.add(value.as_bytes());
        }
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
        for source in &self.sources {
            stamp.add(source.provider.as_bytes());
            stamp.add(
                source
                    .agent_profile
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes(),
            );
            let depth = if source.provider == "codex" {
                nils_provider_resume::CODEX_RESUME_SCAN_MAX_DEPTH
            } else {
                2
            };
            stamp.provider_root(&source.root, depth)?;
        }
        if self
            .sources
            .iter()
            .any(|source| source.provider == "claude")
        {
            stamp.managed_claude_inputs(&self.sessions)?;
        } else {
            stamp.session_documents(self.cache_path.parent()?)?;
        }
        (Instant::now() < stamp.deadline).then(|| stamp.digest.finalize().into())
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
        entries.sort_unstable_by_key(fs::DirEntry::file_name);
        Some(entries)
    }

    fn provider_root(&mut self, root: &Path, depth: usize) -> Option<()> {
        if !root.is_absolute() {
            return None;
        }
        self.add(root.as_os_str().as_encoded_bytes());
        match fs::metadata(root) {
            Ok(metadata) if metadata.is_dir() => self.provider_dir(root, &metadata, depth),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                self.add(b"missing");
                Some(())
            }
            _ => None,
        }
    }

    fn provider_dir(&mut self, dir: &Path, metadata: &fs::Metadata, depth: usize) -> Option<()> {
        self.metadata(metadata);
        for entry in self.entries(dir)? {
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            if kind.is_dir() && depth > 0 {
                let metadata = entry.metadata().ok()?;
                if !metadata.is_dir() {
                    return None;
                }
                self.add(path.as_os_str().as_encoded_bytes());
                self.provider_dir(&path, &metadata, depth - 1)?;
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                let metadata = entry.metadata().ok()?;
                if !metadata.is_file() {
                    return None;
                }
                self.add(path.as_os_str().as_encoded_bytes());
                self.metadata(&metadata);
            }
        }
        Some(())
    }

    fn managed_claude_inputs(&mut self, sessions: &Path) -> Option<()> {
        self.metadata(&fs::metadata(sessions).ok()?);
        for entry in self.entries(sessions)? {
            if !entry.file_type().ok()?.is_dir() {
                continue;
            }
            let dir = entry.path();
            self.add(dir.as_os_str().as_encoded_bytes());
            self.session_documents(&dir)?;
        }
        Some(())
    }

    fn session_documents(&mut self, dir: &Path) -> Option<()> {
        for name in ["session.json", crate::SESSION_RESUME_FILE] {
            self.add(name.as_bytes());
            match fs::symlink_metadata(dir.join(name)) {
                Ok(metadata) if metadata.is_file() => self.metadata(&metadata),
                Err(error) if error.kind() == ErrorKind::NotFound => self.add(b"missing"),
                _ => return None,
            }
        }
        Some(())
    }
}
