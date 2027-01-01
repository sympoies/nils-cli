use super::*;

#[path = "read_cache.rs"]
mod read_cache;
pub(super) use read_cache::HistoryReadCache;

#[derive(Debug, Default)]
pub(super) struct PromptBindingsCache {
    pub(super) refreshed_at: Option<Instant>,
    pub(super) bindings: HashMap<String, HashMap<String, PromptRequestBinding>>,
}

impl HistoryCatalog {
    /// Cache a path only when the ordinary catalog finished discovery and
    /// selected a real transcript for these preview pages.
    pub(crate) fn preview_path(&self, id: &str) -> Option<PathBuf> {
        let snapshot = self.snapshot();
        if snapshot.truncated {
            return None;
        }
        snapshot
            .sessions
            .iter()
            .find(|session| {
                session.id == id && matches!(session.provider.as_str(), "codex" | "claude")
            })
            .map(|session| session.transcript_path.clone())
    }

    /// Seed a request-local preview catalog after the caller has checked the
    /// discovery inputs. Re-inspect the chosen transcript and read current
    /// saved metadata before the usual page readers use it.
    pub(crate) fn seed_preview_session(
        &self,
        id: &str,
        source: &HistorySource,
        path: &Path,
    ) -> bool {
        let deadline = Instant::now() + SCAN_MAX_DURATION;
        let mut truncated = false;
        let archives = read_archives(&self.archives_root, deadline, &mut truncated);
        let stars = read_stars(&self.stars_root, deadline, &mut truncated);
        let session = inspect_history_file(
            source,
            path,
            deadline,
            &mut IncrementalCatalogStampCache::default(),
            &mut truncated,
            false,
        );
        let Some(mut session) = session.filter(|session| session.id == id && !truncated) else {
            return false;
        };
        catalog_scan::overlay_saved_metadata(&mut session, &archives, &stars);
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.refreshed_at = Some(Instant::now());
        cache.snapshot = Some(Arc::new(CatalogSnapshot {
            sessions: vec![session],
            ..Default::default()
        }));
        true
    }

    pub(super) fn incremental_messages_from_snapshot(
        &self,
        mut snapshot: Arc<CatalogSnapshot>,
        history_id: &str,
        cursor: Option<&IncrementalHistoryCursor>,
        applied_message_ids: &[String],
        max_bytes: usize,
    ) -> Result<IncrementalHistoryPage, HistoryError> {
        if max_bytes == 0 {
            return Err(HistoryError::InvalidCursor);
        }
        if snapshot
            .incremental_segments
            .get(history_id)
            .is_some_and(|segments| incremental_catalog_generation_changed(segments))
        {
            // Creating, removing or renaming a provider segment changes an
            // ancestor directory, while ordinary appends do not. Refresh on
            // that generation change so the general 30-second history-list
            // cache cannot hide a just-created resume/rotation segment.
            self.invalidate();
            snapshot = self.snapshot();
        }
        let segments = snapshot
            .incremental_segments
            .get(history_id)
            .ok_or(HistoryError::NotFound)?;
        self.check_claude_source(&segments[0])?;
        let source_id = incremental_source_id(&segments[0]);
        let resolved = resolve_incremental_segment(segments, cursor, &source_id)?;
        let session = &segments[resolved.index];
        self.local_source(session)?;
        let mut file =
            fs::File::open(&session.transcript_path).map_err(|_| HistoryError::NotFound)?;
        let file_len = file.metadata().map_err(|_| HistoryError::Io)?.len();
        let deadline = Instant::now() + MESSAGE_SCAN_MAX_DURATION;
        let notices = history_images::native_notices::Bindings::load(
            self.session_state_dir.as_deref(),
            session,
            deadline,
            &self.history_reads.live_notices,
        );
        let page = history_images::read_messages_incremental_with_notices(
            session,
            &mut file,
            file_len,
            resolved.offset,
            max_bytes,
            resolved.discarding_oversized_line,
            &notices,
        )?;
        let continuity_hash = incremental_continuity_hash(&mut file, page.next_offset)?;
        let generation = incremental_file_generation(&file, file_len)?;
        let prefix_integrity = extend_or_compute_prefix_integrity(
            &mut file,
            cursor,
            &resolved,
            page.next_offset,
            &generation,
        )?;
        let applied = applied_message_ids
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        let mut emitted = HashSet::new();
        let messages = page
            .messages
            .into_iter()
            .filter(|message| {
                !applied.contains(message.id.as_str()) && emitted.insert(message.id.clone())
            })
            .collect();
        Ok(IncrementalHistoryPage {
            messages,
            cursor: IncrementalHistoryCursor {
                source_id,
                segment_id: resolved.segment_id,
                offset: page.next_offset,
                continuity_hash,
                discarding_oversized_line: page.discarding_oversized_line,
                prefix_integrity: Some(prefix_integrity),
            },
            caught_up: page.next_offset == file_len && resolved.index + 1 == segments.len(),
            discontinuity: resolved.discontinuity,
        })
    }

    pub(super) fn enrich_previews(
        &self,
        sessions: &mut Vec<HistorySession>,
        cache: &mut HashMap<PathBuf, LatestPromptCacheEntry>,
    ) {
        let conflicts = self.claude_conflicts(sessions);
        sessions.retain_mut(|session| {
            if conflicts.contains(&session.id) {
                return false;
            }
            match self.local_source(session) {
                Ok(Some(_)) => session.resumable = false,
                Ok(None) => {}
                Err(_) => return false,
            }
            true
        });
        enrich_launch_previews(
            sessions,
            cache,
            self.session_state_dir.as_deref(),
            &self.history_reads,
        );
    }

    fn refresh_pending_agy(&self, id: &str) {
        let Some(state) = &self.session_state_dir else {
            return;
        };
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(owners) = cache.snapshot.as_ref().and_then(|s| s.pending_agy.get(id)) else {
            return;
        };
        // The cached IDs are hints only. Recheck the binding before probing
        // the transcript, then let normal discovery select the writer or
        // archive for both the list and the following messages request.
        for owner in owners {
            let dir = state.join("sessions").join(owner);
            if let Some(record) = catalog_scan::managed_record(&dir, owner)
                && agy::binding(&record).is_some_and(|(current, _)| current == id)
                && agy::catalog_session(&record, Some(&dir)).is_some()
            {
                cache.refreshed_at = None;
                break;
            }
        }
    }

    pub(super) fn exact_session_page(
        &self,
        machine: &str,
        query: Option<&str>,
        provider: Option<&str>,
        cursor: Option<&str>,
        limit: usize,
        titles: &BTreeMap<String, String>,
    ) -> Result<Option<HistoryPage>, HistoryError> {
        let Some(id) = query.map(str::trim) else {
            return Ok(None);
        };
        if !matches!(provider, None | Some("claude" | "codex" | "agy")) || id.len() != 36 {
            return Ok(None);
        }
        let Ok(uuid) = uuid::Uuid::parse_str(id) else {
            return Ok(None);
        };
        let id = uuid.to_string();
        if matches!(provider, None | Some("agy")) {
            self.refresh_pending_agy(&id);
            if provider.is_some() {
                return Ok(None);
            }
        }
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();
        let mut truncated = false;
        let mut stamps = IncrementalCatalogStampCache::default();
        let local = self
            .session_state_dir
            .as_deref()
            .filter(|_| provider != Some("codex"));
        for source in self
            .sources
            .iter()
            .cloned()
            .chain(catalog_scan::local_sources(local))
        {
            if provider.is_some_and(|value| value != source.provider) {
                continue;
            }
            for path in exact_paths(&source, uuid, &id) {
                let physical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if !seen.insert(physical) {
                    continue;
                }
                let deadline = Instant::now() + SCAN_MAX_DURATION;
                let Some(mut session) = inspect_exact_history_file(
                    &source,
                    &path,
                    deadline,
                    &mut stamps,
                    &mut truncated,
                ) else {
                    continue;
                };
                if session.provider_session_id != id {
                    continue;
                }
                self.overlay_archive(&mut session);
                let star_path = self.stars_root.join(format!("{}.json", session.id));
                if fs::metadata(&star_path).is_ok_and(|meta| meta.len() <= MAX_STAR_BYTES)
                    && let Ok(bytes) = fs::read(star_path)
                    && let Ok(star) = serde_json::from_slice::<StarredSession>(&bytes)
                    && star.history_id == session.id
                {
                    session.starred_at = Some(star.starred_at);
                }
                sessions.push(session);
                if source.provider == "codex" {
                    break;
                }
            }
        }
        if sessions.is_empty() && provider != Some("claude") && !truncated {
            return Ok(None);
        }
        // Keep rejected IDs in the exclusion set so a cached list cannot
        // reintroduce them when we merge metadata search results below.
        let exact_ids: HashSet<_> = sessions.iter().map(|session| session.id.clone()).collect();
        let ambiguous = catalog_scan::ambiguous_claude_ids(local, sessions.iter());
        sessions.retain(|session| !ambiguous.contains(&session.id));
        {
            let mut cache = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !ambiguous.is_empty() {
                cache.refreshed_at = None;
                cache
                    .direct_sessions
                    .retain(|id, _| !ambiguous.contains(id));
            }
            if cache.direct_sessions.len() > 1024 {
                cache.direct_sessions.clear();
            }
            for session in &sessions {
                cache
                    .direct_sessions
                    .insert(session.id.clone(), session.clone());
            }
        }
        let snapshot = self.snapshot();
        sessions.extend(
            snapshot
                .sessions
                .iter()
                .filter(|session| !exact_ids.contains(&session.id))
                .cloned(),
        );
        apply_title_overrides(&mut sessions, titles);
        sessions.retain(|session| {
            provider.is_none_or(|value| value == session.provider)
                && matches_metadata(session, machine, query)
        });
        sessions.sort_by(|left, right| {
            exact_ids
                .contains(&right.id)
                .cmp(&exact_ids.contains(&left.id))
                .then_with(|| compare_list_keys(&list_key(left), &list_key(right)))
        });
        if let Some(cursor) = cursor.map(parse_list_cursor).transpose()? {
            let cursor_is_exact = exact_ids.contains(&cursor.id);
            sessions.retain(|session| {
                let is_exact = exact_ids.contains(&session.id);
                (cursor_is_exact && !is_exact)
                    || (cursor_is_exact == is_exact && session_is_after_cursor(session, &cursor))
            });
        }
        let limit = limit.clamp(1, 100);
        let has_more = sessions.len() > limit;
        sessions.truncate(limit);
        let next_cursor = has_more
            .then(|| sessions.last().map(encode_list_cursor))
            .flatten();
        let mut page = HistoryPage {
            sessions,
            next_cursor,
            truncated: snapshot.truncated,
        };
        self.enrich_previews(&mut page.sessions, &mut HashMap::new());
        Ok(Some(page))
    }

    /// The history id a star targets: a session found by exact id (possibly
    /// beyond the catalog scan limit) or one in the catalog snapshot. An id
    /// that names neither is not found, so no orphan record is written.
    pub(super) fn star_target(&self, history_id: &str) -> Result<String, HistoryError> {
        if let Some(session) = self.direct_session(history_id) {
            return Ok(session.id);
        }
        self.snapshot()
            .sessions
            .iter()
            .find(|session| session.id == history_id)
            .map(|session| session.id.clone())
            .ok_or(HistoryError::NotFound)
    }

    /// Re-inspect a session found by exact id from its transcript, under the
    /// same ownership and file-type guards as `direct_session`, so resume does
    /// not launch from stale cached metadata.
    pub(super) fn fresh_direct_session(&self, id: &str) -> Option<HistorySession> {
        let cached = self.direct_session(id)?;
        let source = self.direct_source(&cached)?;
        let session = inspect_history_file(
            &source,
            &cached.transcript_path,
            Instant::now() + SCAN_MAX_DURATION,
            &mut IncrementalCatalogStampCache::default(),
            &mut false,
            false,
        )?;
        let mut session = (session.id == id).then_some(session)?;
        self.overlay_archive(&mut session);
        Some(session)
    }

    /// Apply the saved archive record, so a session found by exact id keeps the
    /// managed id and title state that a catalog scan would restore.
    fn overlay_archive(&self, session: &mut HistorySession) {
        if let Some(archive) = read_archive(&self.archives_root, &session.id) {
            session.agent_profile = archive.agent_profile;
            session.title = archive.title;
            session.archived_session_id = archive.session_id;
            session.archived_title_state = archive.title_state;
            session.archived_title_mode = archive.title_mode;
            session.cwd = archive.cwd;
            session.repo_name = repo_name(&session.cwd);
            session.archived_at = Some(archive.archived_at);
        }
    }

    pub(super) fn direct_session(&self, id: &str) -> Option<HistorySession> {
        let session = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .direct_sessions
            .get(id)
            .cloned()?;
        self.direct_source(&session)?;
        let path = &session.transcript_path;
        if !fs::symlink_metadata(path).ok()?.file_type().is_file() {
            return None;
        }
        let id = &session.provider_session_id;
        let valid = match session.provider.as_str() {
            "claude" => nils_provider_resume::read_claude_session_cwd(path, id).is_some(),
            "codex" => nils_provider_resume::read_codex_resumable_session_meta(path)
                .is_some_and(|meta| meta.session_id == *id),
            _ => false,
        };
        valid.then_some(session)
    }

    pub(super) fn check_claude_source(&self, session: &HistorySession) -> Result<(), HistoryError> {
        if self
            .claude_conflicts(std::slice::from_ref(session))
            .is_empty()
        {
            Ok(())
        } else {
            Err(HistoryError::NotFound)
        }
    }

    // A cached page or CLI selection can predate a duplicate. Check only
    // the opposite source, visiting each project once for the whole page.
    fn claude_conflicts(&self, sessions: &[HistorySession]) -> HashSet<String> {
        let mut conflicts = HashSet::new();
        let Some(state) = self.session_state_dir.as_deref() else {
            return conflicts;
        };
        let mut private = HashMap::new();
        let mut shared = HashMap::new();
        for session in sessions
            .iter()
            .filter(|s| s.provider == "claude" && s.agent_profile.is_none())
        {
            let ids = if session.is_local_claude(state) {
                &mut private
            } else {
                &mut shared
            };
            ids.insert(session.provider_session_id.as_str(), session.id.as_str());
        }
        if !private.is_empty() {
            for source in self
                .sources
                .iter()
                .filter(|s| s.provider == "claude" && s.agent_profile.is_none())
            {
                collect_claude_conflicts(source, &private, &mut conflicts);
            }
        }
        if !shared.is_empty() {
            for source in catalog_scan::local_sources(Some(state)) {
                collect_claude_conflicts(&source, &shared, &mut conflicts);
            }
        }
        conflicts
    }

    // The catalog can outlive the directory it scanned. Recheck cached
    // private paths before opening a transcript, including after exact lookup.
    pub(super) fn local_source(
        &self,
        session: &HistorySession,
    ) -> Result<Option<HistorySource>, HistoryError> {
        let Some(state) = self
            .session_state_dir
            .as_deref()
            .filter(|state| session.is_local_claude(state))
        else {
            return Ok(None);
        };
        let path = &session.transcript_path;
        let project = path.parent().ok_or(HistoryError::NotFound)?;
        let root = project.parent().ok_or(HistoryError::NotFound)?;
        let dir = root.parent().ok_or(HistoryError::NotFound)?;
        let projects = crate::session_config_dir::local_claude::project_root(state, dir)
            .filter(|projects| projects == root)
            .filter(|_| real_subdirectory(root, project))
            .filter(|_| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
            .ok_or(HistoryError::NotFound)?;
        Ok(Some(HistorySource::local_claude(projects)))
    }

    fn direct_source(&self, session: &HistorySession) -> Option<HistorySource> {
        if let Some(source) = self.local_source(session).ok()? {
            return Some(source);
        }
        let directory = session.transcript_path.parent()?;
        let depth = match session.provider.as_str() {
            "claude" => 1,
            "codex" => 3,
            _ => return None,
        };
        let root = directory.ancestors().nth(depth)?;
        self.sources
            .iter()
            .find(|source| {
                source.provider == session.provider
                    && source.agent_profile == session.agent_profile
                    && source.root == root
                    && real_subdirectory(root, directory)
            })
            .cloned()
    }
}

fn real_subdirectory(root: &Path, directory: &Path) -> bool {
    let Ok(relative) = directory.strip_prefix(root) else {
        return false;
    };
    let mut path = root.to_path_buf();
    relative.iter().all(|part| {
        path.push(part);
        fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
    })
}

fn claude_projects(source: &HistorySource) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(&source.root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
}

fn collect_claude_conflicts(
    source: &HistorySource,
    ids: &HashMap<&str, &str>,
    conflicts: &mut HashSet<String>,
) {
    let mut check = |path: &Path| {
        if path.extension().is_some_and(|ext| ext == "jsonl")
            && let Some(id) = path.file_stem().and_then(|s| s.to_str())
            && let Some(history_id) = ids.get(id)
            && fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
            && nils_provider_resume::read_claude_session_cwd(path, id).is_some()
        {
            conflicts.insert((*history_id).to_owned());
        }
    };
    // Point reads need only a filename probe. Pages must not multiply
    // the number of directory scans by the number of visible rows.
    if ids.len() == 1 {
        let file = format!("{}.jsonl", ids.keys().next().expect("one candidate"));
        for project in claude_projects(source) {
            check(&project.path().join(&file));
        }
    } else {
        for project in claude_projects(source) {
            if let Ok(files) = fs::read_dir(project.path()) {
                for file in files.flatten() {
                    check(&file.path());
                }
            }
        }
    }
}

fn exact_paths(source: &HistorySource, uuid: uuid::Uuid, id: &str) -> Vec<PathBuf> {
    if source.provider == "claude" {
        return claude_projects(source)
            .map(|entry| entry.path().join(format!("{id}.jsonl")))
            .filter(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
            .collect();
    }
    if source.provider != "codex" {
        return Vec::new();
    }

    // Probe today's live rollouts and the UUIDv7 creation day. The writer's
    // local calendar date can differ from the UTC date around midnight.
    let mut days = vec![jiff::ZonedDateTime::now().date()];
    if uuid.get_version() == Some(uuid::Version::SortRand)
        && let Some(timestamp) = uuid.get_timestamp()
        && let Ok(at) = jiff::Timestamp::from_second(timestamp.to_unix().0 as i64)
    {
        days.push(at.to_zoned_datetime(jiff::tz::TimeZone::system()).date());
        days.push(at.to_zoned_datetime(jiff::tz::TimeZone::UTC).date());
    }
    days.sort_unstable();
    days.dedup();
    let suffix = format!("-{id}.jsonl");
    let mut paths = Vec::new();
    for day in days {
        let directory = source.root.join(day.strftime("%Y/%m/%d").to_string());
        if !real_subdirectory(&source.root, &directory) {
            continue;
        }
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(&suffix))
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    paths
}

pub(super) fn inspect_history_file(
    source: &HistorySource,
    path: &Path,
    deadline: Instant,
    catalog_stamps: &mut IncrementalCatalogStampCache,
    truncated: &mut bool,
    include_stamp: bool,
) -> Option<HistorySession> {
    if catalog_scan::deadline_expired(deadline) {
        return None;
    }
    let metadata = fs::metadata(path).ok()?;
    let updated_at = format_system_time(metadata.modified().ok()?);
    let (provider_session_id, cwd, created_at, provider_version) = match source.provider.as_str() {
        "codex" => {
            let meta = nils_provider_resume::read_codex_resumable_session_meta(path)?;
            (
                meta.session_id,
                meta.cwd,
                format_system_time(meta.created_at),
                history_images::provider_version(path, "codex"),
            )
        }
        "claude" => {
            let id = path.file_stem()?.to_str()?.to_string();
            let cwd = nils_provider_resume::read_claude_session_cwd(path, &id)?;
            (id, cwd, updated_at.clone(), None)
        }
        _ => return None,
    };
    let id = stable_history_id(
        &source.provider,
        source.agent_profile.as_deref(),
        &provider_session_id,
    );
    let first_user_prompt_preview =
        first_prompt(path, &source.provider, &provider_session_id, deadline);
    let mut stamp = catalog_scan::IncrementalCatalogStamp::for_root(source.root.clone());
    if include_stamp {
        stamp.digest =
            incremental_catalog_stamp(stamp.ancestors(path), catalog_stamps, deadline, truncated);
    }
    Some(HistorySession {
        archived_title_mode: Default::default(),
        id,
        provider: source.provider.clone(),
        provider_version,
        provider_session_id,
        agent_profile: source.agent_profile.clone(),
        title: None,
        prompt_preview: first_user_prompt_preview.clone(),
        first_user_prompt_preview,
        last_user_prompt_preview: None,
        repo_name: repo_name(&cwd),
        cwd,
        created_at,
        updated_at,
        archived_at: None,
        starred_at: None,
        resumable: true,
        archived_session_id: None,
        archived_title_state: None,
        transcript_path: path.to_path_buf(),
        catalog_stamp: stamp,
        agy_session_id: None,
    })
}

fn inspect_exact_history_file(
    source: &HistorySource,
    path: &Path,
    deadline: Instant,
    stamps: &mut IncrementalCatalogStampCache,
    truncated: &mut bool,
) -> Option<HistorySession> {
    let session = inspect_history_file(source, path, deadline, stamps, truncated, false);
    if session.is_none() && Instant::now() >= deadline {
        *truncated = true;
    }
    session
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn expired_inspection_reports_truncation() {
        let tmp = tempfile::tempdir().unwrap();
        let source = HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: tmp.path().to_path_buf(),
        };
        let mut truncated = false;
        let result = inspect_exact_history_file(
            &source,
            &tmp.path().join("missing.jsonl"),
            Instant::now() - Duration::from_secs(1),
            &mut IncrementalCatalogStampCache::default(),
            &mut truncated,
        );
        assert!(result.is_none());
        assert!(truncated);
    }
}

#[path = "launch_previews.rs"]
mod launch_previews;
use launch_previews::enrich_launch_previews;
#[cfg(test)]
pub(super) use launch_previews::{
    enrich_latest_prompt_previews, enrich_latest_prompt_previews_with,
};
