use super::*;
use nils_test_support::tempdir::ScopedTempDir;

struct Fixture {
    _temp: ScopedTempDir,
    catalog: HistoryCatalog,
    history: String,
    path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = ScopedTempDir::new();
        let root = temp.path().join("history");
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        let path = project.join("rollout.jsonl");
        fs::write(
            &path,
            concat!(
                r#"{"type":"session_meta","payload":{"id":"fixture-session","cwd":"/fixture","source":"cli","timestamp":"2026-01-02T03:04:05Z"}}"#,
                "\n"
            ),
        )
        .unwrap();
        let catalog = HistoryCatalog::new(
            vec![HistorySource {
                provider: "codex".into(),
                agent_profile: None,
                root,
            }],
            archive_root(temp.path()),
            star_root(temp.path()),
        );
        Self {
            _temp: temp,
            catalog,
            history: stable_history_id("codex", None, "fixture-session"),
            path,
        }
    }

    fn watch(&self) -> ChangeWatch {
        self.catalog.watch_changes(&self.history).ok().unwrap()
    }
}

#[test]
fn unrelated_sibling_file_keeps_catalog_generation_for_eight_streams() {
    let fixture = Fixture::new();
    let mut watches: Vec<_> = (0..8).map(|_| fixture.watch()).collect();
    let before = fixture.catalog.snapshot();
    fs::write(fixture.path.with_file_name("unrelated.jsonl"), "").unwrap();
    for watch in &mut watches {
        let _ = watch.sample(&fixture.catalog, &fixture.history);
    }
    assert!(
        Arc::ptr_eq(&before, &fixture.catalog.snapshot()),
        "unchanged transcript must cause zero catalog rescans"
    );
}

#[test]
fn replacement_uses_one_catalog_refresh_for_eight_streams() {
    let fixture = Fixture::new();
    let mut watches: Vec<_> = (0..8).map(|_| fixture.watch()).collect();
    let before = fixture.catalog.snapshot();
    let path = fixture.path.with_file_name("rotated.jsonl");
    fs::rename(&fixture.path, path).unwrap();
    let _ = watches[0].sample(&fixture.catalog, &fixture.history);
    let after_first = fixture.catalog.snapshot();
    assert!(
        !Arc::ptr_eq(&before, &after_first),
        "moving the selected transcript must refresh discovery"
    );
    for watch in &mut watches[1..] {
        let _ = watch.sample(&fixture.catalog, &fixture.history);
    }
    assert!(
        Arc::ptr_eq(&after_first, &fixture.catalog.snapshot()),
        "the other streams must reuse the first catalog scan"
    );
}

#[test]
fn vanished_transcript_stops_catalog_refreshes_after_bounded_retries() {
    let fixture = Fixture::new();
    let mut watch = fixture.watch();
    fs::remove_file(&fixture.path).unwrap();
    assert!(watch.sample(&fixture.catalog, &fixture.history).is_some());
    watch.retry_after = None;
    assert!(
        watch.sample(&fixture.catalog, &fixture.history).is_none(),
        "the stream must end after the delayed rebind fails"
    );
    let after_retries = fixture.catalog.snapshot();
    for _ in 0..3 {
        watch.retry_after = None;
        let _ = watch.sample(&fixture.catalog, &fixture.history);
    }
    assert!(
        Arc::ptr_eq(&after_retries, &fixture.catalog.snapshot()),
        "a vanished transcript must stop causing catalog rescans"
    );
}
