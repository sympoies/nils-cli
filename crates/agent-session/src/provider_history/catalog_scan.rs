//! Registry-bound transcripts get the first share of the existing scan budget.
use super::*;
use crate::session_config_dir::local_claude;
use std::collections::BTreeSet;

mod catalog_stamp;
pub(super) use catalog_stamp::{IncrementalCatalogStamp, directory_identity};

/// The discovery scan's time budget. The canonical tuning variable lets a
/// throttled or slow host finish discovery; the built-in default is unchanged.
pub(super) fn scan_max_duration() -> Duration {
    Duration::from_millis(crate::env_u64(
        "AGENT_SESSION_HISTORY_CATALOG_SCAN_MAX_DURATION_MS",
        u64::try_from(SCAN_MAX_DURATION.as_millis()).unwrap_or(u64::MAX),
    ))
}

impl HistorySession {
    pub(crate) fn is_local_claude(&self, state: &Path) -> bool {
        self.provider == "claude" && self.transcript_path.starts_with(state.join("local-claude"))
    }
}

impl HistorySource {
    pub(super) fn local_claude(root: PathBuf) -> Self {
        Self {
            provider: "claude".into(),
            agent_profile: None,
            root,
        }
    }
}

pub(super) fn local_sources(state_dir: Option<&Path>) -> impl Iterator<Item = HistorySource> {
    state_dir
        .into_iter()
        .flat_map(local_claude::project_roots)
        .map(HistorySource::local_claude)
}

// Multiple projects in one source can be segments of the same conversation.
// A shared and a private transcript cannot share a selector.
pub(super) fn ambiguous_claude_ids<'a>(
    state: Option<&Path>,
    sessions: impl Iterator<Item = &'a HistorySession>,
) -> HashSet<String> {
    let mut ambiguous = HashSet::new();
    let Some(state) = state else { return ambiguous };
    let mut origins = HashMap::new();
    for session in sessions.filter(|s| s.provider == "claude" && s.agent_profile.is_none()) {
        let private = session.is_local_claude(state);
        if origins
            .insert(&session.id, private)
            .is_some_and(|old| old != private)
        {
            ambiguous.insert(session.id.clone());
        }
    }
    ambiguous
}

pub(super) fn scan_catalog(
    sources: &[HistorySource],
    dsh_sources: &[DshHistorySource],
    archives_root: &Path,
    stars_root: &Path,
    session_state_dir: Option<&Path>,
) -> CatalogSnapshot {
    let deadline = Instant::now() + scan_max_duration();
    let mut truncated = false;
    // Saved metadata keeps its original precedence over transcript work.
    let archives = read_archives(archives_root, deadline, &mut truncated);
    let stars = read_stars(stars_root, deadline, &mut truncated);
    let mut visited = 0usize;
    let preferred = managed_sessions(
        sources,
        session_state_dir,
        &archives,
        deadline,
        &mut visited,
        &mut truncated,
    );
    #[cfg(test)]
    let deadline = tests::after_managed_probes(deadline);
    let mut sessions = Vec::new();
    let mut incremental_segments = BTreeMap::<String, Vec<HistorySession>>::new();
    let mut seen = HashSet::new();
    // Configured roots may overlap through symlinks (for example a Claude
    // account directory whose `projects/` links to the shared tree), so each
    // physical transcript is attributed to the first source that reaches it.
    let mut seen_transcripts = HashSet::new();
    let mut catalog_stamps = IncrementalCatalogStampCache::default();

    // Inspect all registry-bound transcripts before directory-generation stamps
    // or the broad scan can spend the shared deadline on an older source.
    for mut session in preferred {
        if session.agy_session_id.is_some() {
            // A restored agy launch now owns the transcript and shell ledger.
            session.starred_at = stars.get(&session.id).cloned();
            if seen.insert(session.id.clone()) {
                sessions.push(session);
            }
            continue;
        }
        let physical = fs::canonicalize(&session.transcript_path)
            .unwrap_or_else(|_| session.transcript_path.clone());
        if !seen_transcripts.insert(physical) {
            continue;
        }
        session.catalog_stamp.digest = incremental_catalog_stamp(
            session.catalog_stamp.ancestors(&session.transcript_path),
            &mut catalog_stamps,
            deadline,
            &mut truncated,
        );
        overlay_saved_metadata(&mut session, &archives, &stars);
        incremental_segments
            .entry(session.id.clone())
            .or_default()
            .push(session.clone());
        if seen.insert(session.id.clone()) {
            sessions.push(session);
        }
    }

    if session_state_dir.is_some() {
        for archive in archives
            .values()
            .filter(|archive| archive.provider == "agy")
        {
            if !scan_step(&mut visited, deadline, &mut truncated) {
                break;
            }
            if !seen.contains(&archive.history_id)
                && let Some(mut session) = agy::archived_session(archive)
            {
                session.starred_at = stars.get(&session.id).cloned();
                seen.insert(session.id.clone());
                sessions.push(session);
            }
        }
    }

    for source in sources
        .iter()
        .cloned()
        .chain(local_sources(session_state_dir))
    {
        let mut paths = Vec::new();
        collect_jsonl(
            &source.root,
            if source.provider == "codex" { 6 } else { 2 },
            0,
            &mut paths,
            &mut visited,
            deadline,
            &mut truncated,
        );
        paths.sort();
        for path in paths {
            if deadline_expired(deadline) {
                truncated = true;
                break;
            }
            let physical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen_transcripts.insert(physical) {
                continue;
            }
            let Some(mut session) = inspect_history_file(
                &source,
                &path,
                deadline,
                &mut catalog_stamps,
                &mut truncated,
                true,
            ) else {
                continue;
            };
            overlay_saved_metadata(&mut session, &archives, &stars);
            incremental_segments
                .entry(session.id.clone())
                .or_default()
                .push(session.clone());
            if !seen.insert(session.id.clone()) {
                continue;
            }
            sessions.push(session);
            if deadline_expired(deadline) {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
    }

    for source in dsh_sources {
        let remaining = SCAN_MAX_ENTRIES.saturating_sub(visited);
        if remaining == 0 || deadline_expired(deadline) {
            truncated = true;
            break;
        }
        let Ok(mut listed) = list_dsh_sessions(source) else {
            truncated = true;
            continue;
        };
        if listed.len() > remaining {
            listed.truncate(remaining);
            truncated = true;
        }
        visited += listed.len();
        for item in listed {
            if !valid_dsh_catalog_item(&item) {
                truncated = true;
                continue;
            }
            let id = stable_history_id(
                "dsh",
                Some(&source.agent_profile),
                &item.provider_session_id,
            );
            if !seen.insert(id.clone()) {
                continue;
            }
            sessions.push(HistorySession {
                archived_title_mode: Default::default(),
                id: id.clone(),
                provider: "dsh".to_string(),
                provider_version: None,
                provider_session_id: item.provider_session_id,
                agent_profile: Some(source.agent_profile.clone()),
                title: None,
                prompt_preview: None,
                first_user_prompt_preview: None,
                last_user_prompt_preview: None,
                repo_name: repo_name(&item.cwd),
                cwd: item.cwd,
                created_at: item.created_at,
                updated_at: item.updated_at,
                archived_at: archives.get(&id).map(|archive| archive.archived_at.clone()),
                starred_at: stars.get(&id).cloned(),
                resumable: false,
                archived_session_id: None,
                archived_title_state: None,
                transcript_path: source.root.clone(),
                catalog_stamp: Default::default(),
                agy_session_id: None,
            });
        }
    }

    let ambiguous = ambiguous_claude_ids(
        session_state_dir,
        incremental_segments
            .values()
            .filter(|group| group.len() > 1)
            .flatten(),
    );
    if !ambiguous.is_empty() {
        sessions.retain(|session| !ambiguous.contains(&session.id));
        incremental_segments.retain(|id, _| !ambiguous.contains(id));
    }
    for segments in incremental_segments.values_mut() {
        segments.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.transcript_path.cmp(&right.transcript_path))
        });
        segments.dedup_by(|left, right| left.transcript_path == right.transcript_path);
    }

    CatalogSnapshot {
        sessions,
        incremental_segments,
        truncated,
    }
}

pub(super) fn overlay_saved_metadata(
    session: &mut HistorySession,
    archives: &BTreeMap<String, ArchivedSession>,
    stars: &BTreeMap<String, String>,
) {
    let archive = archives.get(&session.id);
    if let Some(archive) = archive {
        session.id = archive.history_id.clone();
        session.agent_profile = archive.agent_profile.clone();
        session.title = archive.title.clone();
        session.archived_session_id = archive.session_id.clone();
        session.archived_title_state = archive.title_state.clone();
        session.archived_title_mode = archive.title_mode;
        session.cwd = archive.cwd.clone();
        session.repo_name = repo_name(&archive.cwd);
        session.archived_at = Some(archive.archived_at.clone());
    }
    session.starred_at = stars.get(&session.id).cloned();
}

// This pass shares SCAN_MAX_ENTRIES and the catalog deadline with discovery.
// It reads only bounded registry documents and named transcripts; it never
// enumerates the old transcript filenames in each project.
fn managed_sessions(
    sources: &[HistorySource],
    state_dir: Option<&Path>,
    archives: &BTreeMap<String, ArchivedSession>,
    deadline: Instant,
    visited: &mut usize,
    truncated: &mut bool,
) -> Vec<HistorySession> {
    let mut sessions = Vec::new();
    let Some(state_dir) = state_dir else {
        return sessions;
    };
    let Ok(entries) = fs::read_dir(state_dir.join("sessions")) else {
        return sessions;
    };
    let mut agy_rows = Vec::new();
    let mut identities = BTreeSet::new();
    let mut pinned = Vec::new();
    for entry in entries.flatten() {
        if !scan_step(visited, deadline, truncated) {
            break;
        }
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        let Some(record) = managed_record(&entry.path(), id) else {
            continue;
        };
        if let Some(session) = agy::catalog_session(&record, Some(&entry.path())) {
            // A fresh load leaves its stopped source in the registry. Prefer
            // a writer over uncertain evidence, and either over a stopped row.
            let stopped = crate::agy::verify_stopped(&record);
            if stopped.is_ok()
                && archives
                    .get(&session.id)
                    .and_then(agy::archived_home)
                    .is_some()
            {
                continue;
            }
            let live = matches!(
                stopped,
                Err(crate::SessionTerminationFailure::ProcessStillRunning)
            );
            agy_rows.push(((live, stopped.is_err()), session));
            continue;
        }
        let Some(resume) = record.provider_resume.as_ref() else {
            continue;
        };
        if resume.provider != "claude" {
            continue;
        }
        let Ok(id) = uuid::Uuid::parse_str(&resume.session_id) else {
            continue;
        };
        let id = id.hyphenated().to_string();
        if let Some(dir) = local_claude::directory(&record) {
            if let Some(root) = local_claude::project_root(state_dir, &dir) {
                pinned.push((HistorySource::local_claude(root), id));
            }
        } else {
            identities.insert(id);
        }
    }
    // The catalog keeps the first binding per History ID. Break ties by
    // launch time and managed ID even if only retained sources remain.
    agy_rows.sort_unstable_by(|(a, left), (b, right)| {
        b.cmp(a)
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| right.agy_session_id.cmp(&left.agy_session_id))
    });
    sessions.extend(agy_rows.into_iter().map(|(_, session)| session));
    // A private session has exactly one root. Never probe every retained
    // directory for every managed id.
    let identities: Vec<_> = identities.into_iter().collect();
    let shared = sources
        .iter()
        .filter(|source| !identities.is_empty() && source.provider == "claude")
        .map(|source| (source, identities.as_slice()));
    let mut seen = HashSet::new();
    for (source, ids) in pinned
        .iter()
        .map(|(source, id)| (source, std::slice::from_ref(id)))
        .chain(shared)
    {
        let Ok(projects) = fs::read_dir(&source.root) else {
            continue;
        };
        for project in projects.flatten() {
            if !scan_step(visited, deadline, truncated) {
                return sessions;
            }
            if !project.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            for id in ids {
                if !scan_step(visited, deadline, truncated) {
                    return sessions;
                }
                let path = project.path().join(format!("{id}.jsonl"));
                if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_file()) {
                    continue;
                }
                let physical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if !seen.insert(physical) {
                    continue;
                }
                if let Some(session) = inspect_history_file(
                    source,
                    &path,
                    deadline,
                    &mut IncrementalCatalogStampCache::default(),
                    truncated,
                    false,
                ) {
                    sessions.push(session);
                }
            }
        }
    }
    sessions
}

// Use the registry reader and its identity-bound resume sidecars. Skip links
// and oversized registry documents before deserialization.
pub(super) fn managed_record(directory: &Path, id: &str) -> Option<crate::SessionRecord> {
    let path = directory.join("session.json");
    if !fs::symlink_metadata(directory).is_ok_and(|meta| meta.is_dir())
        || !bounded_registry_document(&path, false)
        || !bounded_registry_document(&directory.join(crate::SESSION_RESUME_FILE), true)
    {
        return None;
    }
    let record = crate::read_session_record(&path).ok()?;
    (record.id == id).then_some(record)
}

fn bounded_registry_document(path: &Path, optional: bool) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => metadata.file_type().is_file() && metadata.len() <= 1024 * 1024,
        Err(error) => optional && error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn scan_step(visited: &mut usize, deadline: Instant, truncated: &mut bool) -> bool {
    if *visited >= SCAN_MAX_ENTRIES || deadline_expired(deadline) {
        *truncated = true;
        return false;
    }
    *visited += 1;
    true
}

#[cfg(test)]
#[path = "catalog_scan_tests.rs"]
pub(super) mod tests;

// Tests can freeze the scan clock for assertions unrelated to time limits.
pub(super) fn deadline_expired(deadline: Instant) -> bool {
    #[cfg(test)]
    if tests::scan_clock_frozen() {
        return false;
    }
    Instant::now() >= deadline
}
