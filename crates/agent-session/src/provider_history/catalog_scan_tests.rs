use super::*;
use pretty_assertions::{assert_eq, assert_ne};

const PROVIDER_ID: &str = "12345678-1234-1234-1234-123456789abc";

fn registry_record(state: &Path) -> PathBuf {
    register_claude(state, "managed-fixture", PROVIDER_ID)
}

fn register_claude(state: &Path, name: &str, id: &str) -> PathBuf {
    let dir = state.join("sessions").join(name);
    fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": name, "agent": "claude", "mode": "interactive",
        "title": null, "cwd": "/work/repo", "tmux_session": "fixture",
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        "provider_resume": {
            "provider": "claude", "session_id": id,
            "captured_at": "2026-01-01T00:00:00Z", "capture_method": "fixture", "resume_args": []
        }
    });
    let path = dir.join("session.json");
    fs::write(&path, record.to_string()).unwrap();
    path
}

fn source(root: PathBuf, profile: Option<&str>) -> HistorySource {
    fs::create_dir_all(root.join("repo")).unwrap();
    fs::write(
        root.join("repo").join(format!("{PROVIDER_ID}.jsonl")),
        format!("{{\"sessionId\":\"{PROVIDER_ID}\",\"cwd\":\"/work/repo\"}}\n"),
    )
    .unwrap();
    HistorySource {
        provider: "claude".into(),
        agent_profile: profile.map(str::to_string),
        root,
    }
}

fn saved_overlays(root: &Path) -> String {
    let archives = root.join("archives");
    let stars = root.join("stars");
    let id = stable_history_id("claude", Some("profile-a"), PROVIDER_ID);
    write_archive(
        &archives,
        &ArchivedSession {
            account: Default::default(),
            title_mode: Default::default(),
            schema_version: "agent-session.history-archive.v1".into(),
            agy_acp_home: None,
            history_id: id.clone(),
            provider: "claude".into(),
            provider_session_id: PROVIDER_ID.into(),
            agent_profile: Some("profile-a".into()),
            session_id: Some("managed-fixture".into()),
            title: Some("Saved title".into()),
            agy_acp_model: None,
            title_state: None,
            cwd: "/work/repo".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            archived_at: "2026-01-02T00:00:00Z".into(),
            hierarchy: Default::default(),
        },
    )
    .unwrap()
    .commit();
    write_star(&stars, &id, "2026-01-03T00:00:00Z").unwrap();
    id
}

#[test]
fn seeded_sessions_keep_source_identity_overlays_and_do_not_duplicate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("fixture");
    registry_record(&root);
    let sources = vec![
        source(root.join("first"), Some("profile-a")),
        source(root.join("second"), Some("profile-b")),
    ];
    let archives = root.join("archives");
    let stars = root.join("stars");
    let id = saved_overlays(&root);
    let catalog = HistoryCatalog::new(sources, archives, stars).with_session_state_dir(root);
    let _clock = FrozenScanClock::new();
    assert!(!deadline_expired(Instant::now() - Duration::from_secs(1)));
    let page = catalog.list("test", None, None, None, 50).unwrap();
    assert!(!page.truncated);
    assert_eq!(page.sessions.len(), 2);
    assert_eq!(page.sessions[0].id, id);
    assert_eq!(page.sessions[0].title.as_deref(), Some("Saved title"));
    assert_eq!(
        page.sessions[0].archived_session_id.as_deref(),
        Some("managed-fixture")
    );
    assert!(page.sessions[0].starred_at.is_some());
    assert_eq!(page.sessions[1].agent_profile.as_deref(), Some("profile-b"));
    assert!(page.sessions[1].title.is_none());
    assert!(page.sessions[1].archived_at.is_none());
    assert_eq!(catalog.snapshot().incremental_segments[&id].len(), 1);
}

#[test]
fn preview_path_ignores_busy_ancestors_outside_provider_root() {
    let tmp = tempfile::tempdir().unwrap();
    let busy = tmp.path().join("busy");
    let src = source(busy.join("projects"), None);
    let transcript = src.root.join("repo").join(format!("{PROVIDER_ID}.jsonl"));
    let state = tmp.path().join("state");
    registry_record(&state);
    for index in 0..=SCAN_MAX_ENTRIES {
        fs::File::create(busy.join(format!("unrelated-{index}"))).unwrap();
    }

    let id = stable_history_id("claude", None, PROVIDER_ID);
    let _clock = FrozenScanClock::new();
    for managed in [false, true] {
        let mut catalog =
            HistoryCatalog::new(vec![src.clone()], archive_root(&state), star_root(&state));
        if managed {
            catalog = catalog.with_session_state_dir(state.clone());
        }
        assert_eq!(
            catalog.preview_path(&id),
            Some(transcript.clone()),
            "managed={managed}"
        );
    }
}

#[test]
fn managed_probes_share_entry_and_deadline_limits() {
    let tmp = tempfile::tempdir().unwrap();
    registry_record(tmp.path());
    let sources = [source(tmp.path().join("projects"), None)];
    for (mut visited, deadline) in [
        (SCAN_MAX_ENTRIES, Instant::now() + SCAN_MAX_DURATION),
        (0, Instant::now() - Duration::from_secs(1)),
    ] {
        let mut truncated = false;
        let managed = managed_sessions(
            &sources,
            Some(tmp.path()),
            &BTreeMap::new(),
            deadline,
            &mut visited,
            &mut truncated,
        );
        assert!(managed.sessions.is_empty());
        assert!(truncated);
        assert!(visited <= SCAN_MAX_ENTRIES);
    }
}

#[test]
fn managed_priority_rejects_linked_or_unbounded_registry_inputs_and_transcripts() {
    for invalid in [
        "record-link",
        "record-size",
        "sidecar-link",
        "project-link",
        "transcript-link",
        "identity",
        "invalid-id",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let record_path = registry_record(tmp.path());
        let src = source(tmp.path().join("projects"), None);
        let transcript = src.root.join("repo").join(format!("{PROVIDER_ID}.jsonl"));
        match invalid {
            "record-link" | "sidecar-link" | "project-link" | "transcript-link" => {
                let path = match invalid {
                    "record-link" => record_path.clone(),
                    "sidecar-link" => record_path.with_file_name(crate::SESSION_RESUME_FILE),
                    "project-link" => src.root.join("repo"),
                    _ => transcript,
                };
                let target = tmp.path().join("linked-target");
                if path.exists() {
                    fs::rename(&path, &target).unwrap();
                } else {
                    fs::write(&target, "{}").unwrap();
                }
                std::os::unix::fs::symlink(target, path).unwrap();
            }
            "record-size" => fs::File::create(&record_path)
                .unwrap()
                .set_len(1024 * 1024 + 1)
                .unwrap(),
            "identity" | "invalid-id" => {
                let mut record: Value =
                    serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
                if invalid == "identity" {
                    record["id"] = "different-record".into();
                } else {
                    record["provider_resume"]["session_id"] = "../../outside".into();
                }
                fs::write(record_path, record.to_string()).unwrap();
            }
            _ => unreachable!(),
        }
        let mut truncated = false;
        let managed = managed_sessions(
            &[src],
            Some(tmp.path()),
            &BTreeMap::new(),
            Instant::now() + SCAN_MAX_DURATION,
            &mut 0,
            &mut truncated,
        );
        assert!(managed.sessions.is_empty(), "accepted {invalid}");
    }
}

// Advance only this test thread's scan deadline at the managed-probe boundary.
// No wall-clock sleeps or large/slow fixtures are needed to exercise cutoff.
thread_local! {
    pub(super) static NAMED_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static PROJECT_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPIRE_IN_SECOND_PROJECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static EXPIRE_AFTER_MANAGED_PROBES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn after_managed_probes(deadline: Instant) -> Instant {
    EXPIRE_AFTER_MANAGED_PROBES.with(|expire| {
        if expire.replace(false) {
            Instant::now() - Duration::from_secs(1)
        } else {
            deadline
        }
    })
}

#[test]
fn managed_probe_deadline_preserves_saved_overlays() {
    let tmp = tempfile::tempdir().unwrap();
    registry_record(tmp.path());
    let sources = vec![source(tmp.path().join("projects"), Some("profile-a"))];
    let id = saved_overlays(tmp.path());
    let catalog = HistoryCatalog::new(
        sources,
        tmp.path().join("archives"),
        tmp.path().join("stars"),
    )
    .with_session_state_dir(tmp.path().into());
    EXPIRE_AFTER_MANAGED_PROBES.with(|expire| expire.set(true));
    let page = catalog.list("test", None, None, None, 50).unwrap();
    assert!(page.truncated);
    assert_eq!(page.sessions.len(), 1);
    let session = &page.sessions[0];
    assert_eq!(session.id, id);
    assert_eq!(session.title.as_deref(), Some("Saved title"));
    assert_eq!(
        session.archived_session_id.as_deref(),
        Some("managed-fixture")
    );
    assert_eq!(session.archived_at.as_deref(), Some("2026-01-02T00:00:00Z"));
    assert_eq!(session.starred_at.as_deref(), Some("2026-01-03T00:00:00Z"));
}

// Pin every stamped ancestor directory of `transcript` under `root` to one
// mtime so a digest comparison cannot observe wall-clock drift between trees.
fn pin_ancestor_mtimes(root: &Path, transcript: &Path, modified: SystemTime) {
    let scope = IncrementalCatalogStamp::for_root(root.to_path_buf());
    for ancestor in scope.ancestors(transcript) {
        fs::File::open(ancestor)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
    }
}

#[test]
fn catalog_stamp_changes_when_provider_root_is_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("projects");
    let transcript = root.join("repo").join(format!("{PROVIDER_ID}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "rollout\n").unwrap();
    let pinned = SystemTime::UNIX_EPOCH + Duration::from_secs(86_400);
    pin_ancestor_mtimes(&root, &transcript, pinned);

    let _clock = FrozenScanClock::new();
    let scope = IncrementalCatalogStamp::for_root(root.clone());
    let mut truncated = false;
    let mut cache = IncrementalCatalogStampCache::default();
    let before = incremental_catalog_stamp(
        scope.ancestors(&transcript),
        &mut cache,
        Instant::now() + SCAN_MAX_DURATION,
        &mut truncated,
    );
    assert!(!truncated);

    // Replace the root with a different directory at the same path. Keeping
    // the original tree alive at a sibling path guarantees the replacement
    // gets fresh inodes, and the pinned mtimes leave the directory identity
    // (dev/ino) as the only observable difference between the two trees.
    fs::rename(&root, tmp.path().join("replaced-root")).unwrap();
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "rollout\n").unwrap();
    pin_ancestor_mtimes(&root, &transcript, pinned);

    let mut truncated = false;
    let mut cache = IncrementalCatalogStampCache::default();
    let after = incremental_catalog_stamp(
        scope.ancestors(&transcript),
        &mut cache,
        Instant::now() + SCAN_MAX_DURATION,
        &mut truncated,
    );
    assert!(!truncated);
    assert_ne!(before, after);
}

// Unit-level pin for the ancestor bound: the walk stops at the provider root
// (the end-to-end preview_path_ignores_busy_ancestors_outside_provider_root
// only covers it indirectly), and churn outside the root cannot move the
// stamp digest.
#[test]
fn catalog_stamp_ancestors_stop_at_provider_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("busy").join("projects");
    let transcript = root.join("repo").join(format!("{PROVIDER_ID}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(&transcript, "").unwrap();
    let _clock = FrozenScanClock::new();
    let scope = IncrementalCatalogStamp::for_root(root.clone());
    let ancestors: Vec<PathBuf> = scope
        .ancestors(&transcript)
        .map(Path::to_path_buf)
        .collect();
    assert_eq!(ancestors, vec![root.join("repo"), root.clone()]);
    let digest = || {
        let mut truncated = false;
        let stamp = incremental_catalog_stamp(
            scope.ancestors(&transcript),
            &mut IncrementalCatalogStampCache::default(),
            Instant::now() + SCAN_MAX_DURATION,
            &mut truncated,
        );
        assert!(!truncated);
        stamp
    };
    let before = digest();
    fs::write(tmp.path().join("busy").join("unrelated"), "").unwrap(); // churn outside root
    assert_eq!(digest(), before);
}

thread_local! {
    static FROZEN_SCAN_CLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn scan_clock_frozen() -> bool {
    FROZEN_SCAN_CLOCK.with(std::cell::Cell::get)
}

pub(in crate::provider_history) struct FrozenScanClock;

impl FrozenScanClock {
    pub(in crate::provider_history) fn new() -> Self {
        FROZEN_SCAN_CLOCK.with(|frozen| assert!(!frozen.replace(true)));
        Self
    }
}

impl Drop for FrozenScanClock {
    fn drop(&mut self) {
        FROZEN_SCAN_CLOCK.with(|frozen| frozen.set(false));
    }
}

#[test]
fn local_claude_history_skips_untrusted_roots() {
    use std::os::unix::fs::{DirBuilderExt, symlink};
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let parent = state.join("local-claude");
    let private = |dir: &Path| fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
    private(&parent);
    let next = || parent.join(uuid::Uuid::new_v4().to_string());
    let other = parent.join("not-a-session");
    private(&other);
    source(other.join("projects"), None);
    symlink(&other, next()).unwrap();
    let linked = next();
    private(&linked);
    symlink(other.join("projects"), linked.join("projects")).unwrap();
    let public = next();
    private(&public);
    fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
    source(public.join("projects"), None);
    let catalog = HistoryCatalog::new(vec![], archive_root(state), star_root(state))
        .with_session_state_dir(state.to_owned());
    let empty = || {
        catalog.invalidate();
        for query in [None, Some(PROVIDER_ID)] {
            assert!(
                catalog
                    .list("fixture", query, None, None, 10)
                    .unwrap()
                    .sessions
                    .is_empty()
            );
        }
    };
    empty();

    let valid = next();
    private(&valid);
    source(valid.join("projects"), None);
    catalog.invalidate();
    let page = catalog.list("fixture", None, None, None, 10).unwrap();
    assert_eq!(page.sessions.len(), 1);
    let outside = state.join("outside");
    fs::rename(&parent, &outside).unwrap();
    symlink(&outside, &parent).unwrap();
    // A cached row must not authorize a read through the replacement link.
    assert!(matches!(
        catalog.messages(
            &page.sessions[0].id,
            None,
            10,
            HistoryMessageDirection::Forward
        ),
        Err(HistoryError::NotFound)
    ));
    empty();
}

#[test]
fn local_claude_history_pinned_transcript_gets_the_managed_scan_budget() {
    use std::os::unix::fs::DirBuilderExt;
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let dir = state
        .join("local-claude")
        .join(uuid::Uuid::new_v4().to_string());
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    let record = registry_record(state);
    let mut value: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    value["runtime"] = serde_json::json!({
        "kind":"tmux", "tmux_session":"fixture","generation":1,
        "started_at":"2026-01-01T00:00:00Z","launch_id":"fixture","local_claude_config_dir":dir
    });
    fs::write(record, value.to_string()).unwrap();
    let local = source(dir.join("projects"), None);
    let catalog = HistoryCatalog::new(vec![], archive_root(state), star_root(state))
        .with_session_state_dir(state.to_owned());
    EXPIRE_AFTER_MANAGED_PROBES.with(|expire| expire.set(true));
    let page = catalog.list("fixture", None, None, None, 10).unwrap();
    assert!(page.truncated);
    assert_eq!(page.sessions.len(), 1);
    assert!(page.sessions[0].transcript_path.starts_with(local.root));
}

fn set_modified(path: &Path, seconds: u64) {
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    fs::File::open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(time))
        .unwrap();
}

#[test]
fn recent_projects_survive_a_crowded_earlier_root() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let codex = state.join("sessions");
    let old = codex.join("2025/12/31");
    fs::create_dir_all(&old).unwrap();
    for i in 0..=SCAN_MAX_ENTRIES {
        fs::File::create(old.join(i.to_string())).unwrap();
    }
    let projects = state.join("projects");
    let id = claude_project(&projects, 1);
    set_modified(&projects.join("project-1"), 200);
    let sources = vec![
        HistorySource {
            provider: "codex".into(),
            agent_profile: None,
            root: codex,
        },
        HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: projects,
        },
    ];
    let _clock = FrozenScanClock::new();
    let catalog = HistoryCatalog::new(sources, archive_root(state), star_root(state));
    let page = catalog.list("fixture", None, None, None, 10).unwrap();
    assert!(page.truncated);
    assert!(
        page.sessions
            .iter()
            .any(|session| session.provider_session_id == id)
    );
}

fn claude_project(root: &Path, index: u128) -> String {
    let project = root.join(format!("project-{index}"));
    fs::create_dir_all(&project).unwrap();
    let id = uuid::Uuid::from_u128(index).to_string();
    fs::write(
        project.join(format!("{id}.jsonl")),
        serde_json::json!({"sessionId": id, "cwd": "/work"}).to_string(),
    )
    .unwrap();
    id
}

#[test]
fn managed_claude_catalog_lists_every_transcript_across_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let projects = state.join("projects");
    let codex = state.join("codex");
    let mut expected = BTreeSet::new();
    for i in 0..600 {
        let id = claude_project(&projects, i);
        if i < 16 {
            register_claude(state, &format!("managed-{i}"), &id);
        }
        expected.insert(stable_history_id("claude", None, &id));
    }
    fs::create_dir_all(&codex).unwrap();
    for i in 600..604 {
        let id = uuid::Uuid::from_u128(i).to_string();
        let at = "2026-01-01T00:00:00Z";
        fs::write(
            codex.join(format!("rollout-2026-01-01T00-00-00-{id}.jsonl")),
            serde_json::json!({"timestamp": at, "type": "session_meta",
                "payload": {"id": id, "cwd": "/work", "source": "cli", "timestamp": at}})
            .to_string(),
        )
        .unwrap();
        expected.insert(stable_history_id("codex", None, &id));
    }
    let sources = vec![
        HistorySource {
            provider: "codex".into(),
            agent_profile: None,
            root: codex,
        },
        HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: projects,
        },
    ];
    let _clock = FrozenScanClock::new();
    let catalog = HistoryCatalog::new(sources, archive_root(state), star_root(state))
        .with_session_state_dir(state.into());
    let mut cursor = None;
    let mut listed = BTreeSet::new();
    loop {
        let page = catalog
            .list("fixture", None, None, cursor.as_deref(), 50)
            .unwrap();
        assert!(!page.truncated);
        for session in page.sessions {
            assert!(listed.insert(session.id));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(listed, expected);
}

#[test]
fn managed_claude_work_grows_only_with_added_registry_records() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let root = state.join("projects");
    for i in 0..24 {
        claude_project(&root, i);
    }
    let sources = [HistorySource {
        provider: "claude".into(),
        agent_profile: None,
        root,
    }];
    let _clock = FrozenScanClock::new();
    for i in 0..8 {
        register_claude(
            state,
            &format!("managed-{i}"),
            &uuid::Uuid::from_u128(i).to_string(),
        );
        if i == 1 || i == 7 {
            NAMED_PROBES.with(|count| count.set(0));
            PROJECT_READS.with(|count| count.set(0));
            let mut visited = 0;
            let mut truncated = false;
            let managed = managed_sessions(
                &sources,
                Some(state),
                &BTreeMap::new(),
                Instant::now() + SCAN_MAX_DURATION,
                &mut visited,
                &mut truncated,
            );
            assert!(!truncated);
            assert_eq!(managed.sessions.len(), i as usize + 1);
            assert_eq!(visited, 48 + i as usize + 1);
            assert_eq!(NAMED_PROBES.with(std::cell::Cell::get), 0);
            assert_eq!(PROJECT_READS.with(std::cell::Cell::get), 24);
        }
    }
}

#[test]
fn managed_batch_reaches_later_projects_before_a_crowded_project_exhausts_the_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    registry_record(state);
    register_claude(state, "second", &uuid::Uuid::from_u128(2).to_string());
    let crowded = state.join("crowded");
    let project = crowded.join("project");
    fs::create_dir_all(&project).unwrap();
    for i in 0..128 {
        fs::File::create(project.join(format!("{i}.jsonl"))).unwrap();
    }
    let sources = [
        HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: crowded,
        },
        source(state.join("later"), None),
    ];
    let _clock = FrozenScanClock::new();
    let mut visited = SCAN_MAX_ENTRIES - 100;
    let mut truncated = false;
    let managed = managed_sessions(
        &sources,
        Some(state),
        &BTreeMap::new(),
        Instant::now() + SCAN_MAX_DURATION,
        &mut visited,
        &mut truncated,
    );
    assert!(truncated);
    assert_eq!(visited, SCAN_MAX_ENTRIES);
    assert_eq!(managed.sessions.len(), 1);
    assert_eq!(managed.sessions[0].provider_session_id, PROVIDER_ID);
}

#[test]
fn managed_projects_precede_nested_entries_at_the_scan_limit() {
    check_nested_cutoff(false);
}

#[test]
fn managed_projects_in_another_root_precede_nested_entries_at_the_scan_limit() {
    check_nested_cutoff(true);
}

fn check_nested_cutoff(separate_roots: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    let root = state.join("projects");
    let mut sources = vec![HistorySource {
        provider: "claude".into(),
        agent_profile: None,
        root: root.clone(),
    }];
    if separate_roots {
        let later = state.join("later");
        // Keep the second root busy for one turn. A nested batch from the
        // first root would now exhaust the budget before project-2 runs.
        let busy = later.join("busy");
        fs::create_dir_all(&busy).unwrap();
        for i in 0..40 {
            fs::File::create(busy.join(i.to_string())).unwrap();
        }
        set_modified(&busy, 200);
        sources.push(HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: later,
        });
    }
    let last_root = &sources.last().unwrap().root;
    let newer = claude_project(&root, 1);
    let older = claude_project(last_root, 2);
    register_claude(state, "newer", &newer);
    register_claude(state, "older", &older);
    let nested = root.join("project-1/nested");
    fs::create_dir(&nested).unwrap();
    for i in 0..128 {
        fs::File::create(nested.join(i.to_string())).unwrap();
    }
    set_modified(&root.join("project-1"), 200);
    set_modified(&last_root.join("project-2"), 100);
    let _clock = FrozenScanClock::new();
    let mut visited = SCAN_MAX_ENTRIES - 100;
    let mut truncated = false;
    let managed = managed_sessions(
        &sources,
        Some(state),
        &BTreeMap::new(),
        Instant::now() + SCAN_MAX_DURATION,
        &mut visited,
        &mut truncated,
    );
    assert!(truncated);
    assert_eq!(visited, SCAN_MAX_ENTRIES);
    let ids: Vec<_> = managed
        .sessions
        .into_iter()
        .map(|row| row.provider_session_id)
        .collect();
    assert_eq!(ids, [newer, older]);
}

pub(super) fn project_deadline_reached() -> bool {
    EXPIRE_IN_SECOND_PROJECT.with(std::cell::Cell::get)
        && PROJECT_READS.with(std::cell::Cell::get) >= 2
}

#[test]
fn deadline_during_managed_discovery_keeps_completed_overlays() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    registry_record(state);
    register_claude(state, "second", &uuid::Uuid::from_u128(2).to_string());
    let sources = vec![
        source(state.join("first"), Some("profile-a")),
        source(state.join("second"), Some("profile-b")),
        source(state.join("third"), None),
    ];
    let id = saved_overlays(state);
    PROJECT_READS.with(|count| count.set(0));
    EXPIRE_IN_SECOND_PROJECT.with(|expire| expire.set(true));
    let snapshot = scan_catalog(
        &sources,
        &[],
        &state.join("archives"),
        &state.join("stars"),
        Some(state),
    );
    EXPIRE_IN_SECOND_PROJECT.with(|expire| expire.set(false));
    assert!(snapshot.truncated);
    assert_eq!(PROJECT_READS.with(std::cell::Cell::get), 2);
    assert_eq!(snapshot.sessions.len(), 1);
    assert_eq!(snapshot.sessions[0].id, id);
    assert_eq!(snapshot.sessions[0].title.as_deref(), Some("Saved title"));
    assert_eq!(
        snapshot.sessions[0].starred_at.as_deref(),
        Some("2026-01-03T00:00:00Z")
    );
}

#[test]
fn managed_match_survives_exhaustion_while_enumerating_later_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    registry_record(state);
    register_claude(state, "second", &uuid::Uuid::from_u128(2).to_string());
    let later = state.join("later");
    for i in 0..98 {
        fs::create_dir_all(later.join(i.to_string())).unwrap();
    }
    let sources = [
        source(state.join("first"), None),
        HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: later,
        },
    ];
    let _clock = FrozenScanClock::new();
    let mut visited = SCAN_MAX_ENTRIES - 100;
    let mut truncated = false;
    let managed = managed_sessions(
        &sources,
        Some(state),
        &BTreeMap::new(),
        Instant::now() + SCAN_MAX_DURATION,
        &mut visited,
        &mut truncated,
    );
    assert!(truncated);
    assert_eq!(visited, SCAN_MAX_ENTRIES);
    assert!(
        managed
            .sessions
            .iter()
            .any(|row| row.provider_session_id == PROVIDER_ID)
    );
}

thread_local! {
    static INSPECTIONS_LEFT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

pub(super) fn inspection_deadline_reached() -> bool {
    INSPECTIONS_LEFT.with(|left| match left.get() {
        None => false,
        Some(0) => true,
        Some(n) => {
            left.set(Some(n - 1));
            false
        }
    })
}

#[test]
fn inspection_cutoff_keeps_managed_and_newest_files_with_stable_ties() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path();
    registry_record(state);
    let first = source(state.join("first"), None);
    set_modified(
        &first.root.join("repo").join(format!("{PROVIDER_ID}.jsonl")),
        1,
    );
    let second = HistorySource {
        provider: "claude".into(),
        agent_profile: None,
        root: state.join("second"),
    };
    let write = |source: &HistorySource, index, time| {
        let id = claude_project(&source.root, index);
        set_modified(
            &source.root.join(format!("project-{index}/{id}.jsonl")),
            time,
        );
        id
    };
    let oldest = write(&first, 1, 100);
    let tie = write(&first, 2, 200);
    let other_tie = write(&second, 3, 200);
    let newest = write(&second, 4, 300);
    let sources = [first, second];
    for _ in 0..2 {
        INSPECTIONS_LEFT.with(|left| left.set(Some(2)));
        let snapshot = scan_catalog(
            &sources,
            &[],
            &archive_root(state),
            &star_root(state),
            Some(state),
        );
        INSPECTIONS_LEFT.with(|left| left.set(None));
        assert!(snapshot.truncated);
        let ids: Vec<_> = snapshot
            .sessions
            .iter()
            .map(|row| row.provider_session_id.as_str())
            .collect();
        assert_eq!(ids[0], PROVIDER_ID);
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&newest.as_str()));
        assert!(ids.contains(&tie.as_str()));
        assert!(!ids.contains(&oldest.as_str()));
        assert!(!ids.contains(&other_tie.as_str()));
    }
}

#[test]
fn last_discovery_step_prefers_newest_codex_date_or_claude_project() {
    let tmp = tempfile::tempdir().unwrap();
    let _clock = FrozenScanClock::new();
    for (provider, recent, old) in [("codex", "31", "01"), ("claude", "a", "z")] {
        let root = tmp.path().join(provider);
        for name in [old, recent] {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::File::create(dir.join("row.jsonl")).unwrap();
            // Date order wins even when the older day has the newer mtime.
            set_modified(
                &dir,
                if (name == recent) == (provider == "claude") {
                    200
                } else {
                    100
                },
            );
        }
        let sources = [HistorySource {
            provider: provider.into(),
            agent_profile: None,
            root: root.clone(),
        }];
        let mut visited = SCAN_MAX_ENTRIES - 3;
        let mut truncated = false;
        let result = managed_sessions(
            &sources,
            None,
            &BTreeMap::new(),
            Instant::now() + SCAN_MAX_DURATION,
            &mut visited,
            &mut truncated,
        );
        assert!(truncated);
        assert_eq!(visited, SCAN_MAX_ENTRIES);
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, root.join(recent).join("row.jsonl"));
    }
}
