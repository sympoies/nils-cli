use super::*;
use pretty_assertions::{assert_eq, assert_ne};

const PROVIDER_ID: &str = "12345678-1234-1234-1234-123456789abc";

fn registry_record(state: &Path) -> PathBuf {
    let dir = state.join("sessions/managed-fixture");
    fs::create_dir_all(&dir).unwrap();
    let record = serde_json::json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION,
        "id": "managed-fixture", "agent": "claude", "mode": "interactive",
        "title": null, "cwd": "/work/repo", "tmux_session": "fixture",
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        "provider_resume": {
            "provider": "claude", "session_id": PROVIDER_ID,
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
        let sessions = managed_sessions(
            &sources,
            Some(tmp.path()),
            &BTreeMap::new(),
            deadline,
            &mut visited,
            &mut truncated,
        );
        assert!(sessions.is_empty());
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
        let sessions = managed_sessions(
            &[src],
            Some(tmp.path()),
            &BTreeMap::new(),
            Instant::now() + SCAN_MAX_DURATION,
            &mut 0,
            &mut truncated,
        );
        assert!(sessions.is_empty(), "accepted {invalid}");
    }
}

// Advance only this test thread's scan deadline at the managed-probe boundary.
// No wall-clock sleeps or large/slow fixtures are needed to exercise cutoff.
thread_local! {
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
