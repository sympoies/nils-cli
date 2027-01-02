//! Cross-check the live writer against the frozen fixtures independently of the importer.
use agent_memory::{
    Archive, ArchiveConfig, Outcome, SessionContext, capture,
    close::close_months,
    read::{read_file, select_records},
    row::validate,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

/// The defaults, with the role that these tests use on the list.
fn config(dir: impl Into<PathBuf>) -> ArchiveConfig {
    let file = "[archive]\nroles = [\"role-a\"]";
    ArchiveConfig::resolve(&|_| None, Some(file), dir.into())
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/specs/fixtures/conversation-archive-v1")
}

#[test]
fn each_hook_and_notify_uses_exactly_the_published_keys() {
    let expected: Value =
        serde_json::from_slice(&fs::read(fixtures().join("expected-keys.json")).unwrap()).unwrap();
    for entry in fs::read_dir(fixtures().join("payloads")).unwrap() {
        let file = entry.unwrap().path();
        let source = format!("payloads/{}", file.file_name().unwrap().to_str().unwrap());
        let payload: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let ctx = SessionContext::default();
        let rows = match payload["hook_event_name"].as_str() {
            Some(event) if source.contains("claude") => {
                capture::claude_hook(&ctx, event, &payload, 0)
            }
            Some(event) => capture::codex_hook(&ctx, event, &payload, 0),
            None => capture::codex_notify(&ctx, &payload, 0),
        };
        let mut ids = rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
        let mut keys = expected["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["sources"].as_array().unwrap().contains(&json!(source)))
            .map(|case| case["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        ids.sort();
        keys.sort();
        assert_eq!(ids, keys, "{source}");
    }
}

#[test]
fn fixture_schema_and_cross_file_winners() {
    let read = |name: &str| read_file(&fixtures().join(name)).unwrap().rows;
    for row in read("rows-valid.jsonl") {
        assert_eq!(validate(&row), Ok(()));
    }
    for file in fs::read_dir(fixtures().join("invalid")).unwrap() {
        let path = file.unwrap().path();
        let row: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(validate(&row).is_err(), "{}", path.display());
    }
    let mut all = read("dedup-collision.jsonl");
    let first = all[0].clone();
    let finals = read("final-supersede.jsonl");
    let latest = finals.last().unwrap().clone();
    all.extend(finals);
    assert_eq!(select_records(all), vec![first, latest]);
    let truncated = read_file(&fixtures().join("truncated-last-line.jsonl")).unwrap();
    assert_eq!(truncated.corrupt, 0);
    assert_eq!(
        truncated.rows.len(),
        fs::read_to_string(fixtures().join("truncated-last-line.jsonl"))
            .unwrap()
            .lines()
            .count()
            - 1
    );
}

fn instant(ts: &str) -> jiff::Timestamp {
    ts.parse().unwrap()
}

#[test]
fn close_observes_utc_grace_verifies_and_keeps_late_frames_searchable() {
    let tmp = tempfile::tempdir().unwrap();
    let archive = Archive::new(config(tmp.path().join("archive")));
    let ctx = SessionContext {
        host: "example".into(),
        session_id: "session".into(),
        role: Some("role-a".into()),
        ..Default::default()
    };
    let append = |turn: &str, ts: &str| {
        let payload = json!({"prompt_id":turn,"prompt":"needle"});
        let row = capture::claude_hook(
            &ctx,
            "UserPromptSubmit",
            &payload,
            instant(ts).as_millisecond(),
        )
        .pop()
        .unwrap();
        archive.append(row)
    };
    let last = "2026-12-31T23:59:59.999Z";
    assert_eq!(append("old", last), Outcome::Written);
    assert_eq!(append("new", "2027-01-01T00:00:00.000Z"), Outcome::Written);
    let role = archive.config.dir.join("role-a");
    let plain = role.join("2026-12.example.jsonl");
    let original = fs::read(&plain).unwrap();
    let close = |ts: &str| {
        close_months(&archive.config, "example", instant(ts).as_second())
            .unwrap()
            .closed
    };
    assert!(close("2027-01-07T23:59:59Z").is_empty());
    let closed = role.join("2026-12.example.jsonl.zst");
    assert_eq!(close("2027-01-08T00:00:00Z"), vec![closed.clone()]);
    assert!(!plain.exists());
    assert!(role.join("2027-01.example.jsonl").exists());
    assert_eq!(
        fs::metadata(&closed).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        Command::new("zstd")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .arg("-qdc")
            .arg(&closed)
            .output()
            .unwrap()
            .stdout,
        original
    );
    let frame = fs::read(&closed).unwrap();
    assert_eq!(append("late", last), Outcome::Written);
    assert_eq!(append("late", last), Outcome::Duplicate);
    assert!(fs::read(&closed).unwrap().starts_with(&frame));
    assert_eq!(read_file(&closed).unwrap().rows.len(), 2);
    let matches = Command::new("rg")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .args(["-z", "-c", "needle"])
        .arg(&closed)
        .output()
        .unwrap();
    assert_eq!(matches.stdout, b"2\n");
}

#[test]
fn switches_gate_each_source_before_spooling() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("blocked");
    fs::write(&root, []).unwrap();
    let ctx = SessionContext {
        host: "example".into(),
        session_id: "session".into(),
        role: Some("role-a".into()),
        ..Default::default()
    };
    let payload = json!({"prompt_id":"turn","prompt":"prompt","last_assistant_message":"answer"});
    let hook = |event| {
        capture::claude_hook(&ctx, event, &payload, 0)
            .pop()
            .unwrap()
    };
    let mut notice = hook("UserPromptSubmit");
    capture::notice(&mut notice, Some("note"), "notice");
    let rows = [
        hook("UserPromptSubmit"),
        hook("Stop"),
        capture::mail(&ctx, "claude", None, None, "in", Some("sender"), "mail"),
        capture::mail(&ctx, "claude", None, None, "out", None, "mail"),
        notice,
    ];
    let defaults = config(&root);
    assert_eq!(
        rows.each_ref().map(|r| defaults.enabled(r)),
        [true, true, false, false, false]
    );
    for (disabled, key) in ["USER", "FINAL", "MAIL_IN", "MAIL_OUT", "NOTICE"]
        .iter()
        .enumerate()
    {
        let config = ArchiveConfig::resolve(
            &|name| (name == format!("AGENT_SESSION_ARCHIVE_{key}")).then(|| "false".into()),
            Some("[archive]\nroles=[\"role-a\"]\nmail_in=true\nmail_out=true\nnotice=true"),
            root.clone(),
        );
        let archive = Archive::new(config);
        for (i, row) in rows.iter().enumerate() {
            let file = tmp
                .path()
                .join("blocked.spool")
                .join(format!("{}.json", row.id));
            let result = archive.append(row.clone());
            if i == disabled {
                assert_eq!(result, Outcome::Disabled);
                assert!(!file.exists());
            } else {
                assert_eq!(result, Outcome::Spooled);
                fs::remove_file(file).unwrap();
            }
        }
    }
}

#[test]
fn nonregular_month_lock_spools_without_waiting_for_a_pipe_reader() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("archive");
    let role = root.join("role-a");
    fs::create_dir_all(&role).unwrap();
    let path = role.join("1970-01.example.lock");
    let fifo = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: the NUL-terminated path belongs to this private test directory.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let ctx = SessionContext {
        host: "example".into(),
        session_id: "session".into(),
        role: Some("role-a".into()),
        ..Default::default()
    };
    let row = capture::claude_hook(&ctx, "UserPromptSubmit", &json!({"prompt":"fixture"}), 0)
        .pop()
        .unwrap();
    let expected = tmp
        .path()
        .join("archive.spool")
        .join(format!("{}.json", row.id));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(Archive::new(config(root)).append(row));
    });
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(2)),
        Ok(Outcome::Spooled)
    );
    assert!(expected.is_file());
}

fn held(path: &std::path::Path) -> fs::File {
    let lock = fs::File::open(path).unwrap();
    lock.lock().unwrap();
    lock
}

fn codex_inputs(count: usize) -> Vec<agent_memory::Row> {
    let ctx = SessionContext {
        host: "example".into(),
        session_id: "session".into(),
        role: Some("role-a".into()),
        ..Default::default()
    };
    let inputs: Vec<String> = (0..count).map(|i| format!("input {i}")).collect();
    let payload = json!({"type":"agent-turn-complete","thread-id":"thread","turn-id":"turn",
        "input-messages":inputs});
    capture::codex_notify(&ctx, &payload, 0)
}

/// A hook can stop during the month scan, so its rows must be safe by then.
#[test]
fn rows_are_in_the_spool_before_the_month_is_touched() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("archive");
    let rows = codex_inputs(2);
    let receipts: Vec<_> = rows
        .iter()
        .map(|row| tmp.path().join(format!("archive.spool/{}.json", row.id)))
        .collect();
    let outcomes = Archive::new(config(&root)).append_turn(rows, || {
        assert!(receipts.iter().all(|receipt| receipt.is_file()));
        // Taking the lock of the month creates its directory.
        assert!(!root.join("role-a").exists());
    });
    assert_eq!(outcomes, vec![Outcome::Written; 2]);
}

#[test]
fn a_new_row_is_spooled_while_other_writers_hold_both_locks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("archive");
    let archive = Archive::new(config(&root));
    let spool = tmp.path().join("archive.spool");
    let month = root.join("role-a/1970-01.example.lock");
    fs::create_dir_all(&spool).unwrap();
    fs::create_dir_all(month.parent().unwrap()).unwrap();
    fs::write(&month, "").unwrap();
    let locks = (held(&spool), held(&month));
    assert_eq!(
        archive.append_turn(codex_inputs(2), || {}),
        vec![Outcome::Spooled; 2]
    );
    drop(locks);
    // One call can leave a row, because it has a budget of 50 ms.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut drained = 0;
    while drained < 2 && std::time::Instant::now() < deadline {
        drained += archive.drain_spool();
    }
    assert_eq!(drained, 2);
    assert_eq!(fs::read_dir(spool).unwrap().count(), 0);
}

#[test]
fn a_delivered_prompt_wins_over_an_earlier_transcript_in_either_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("archive");
    let archive = Archive::new(config(&root));
    let ctx = SessionContext {
        host: "example".into(),
        session_id: "session".into(),
        role: Some("role-a".into()),
        ..Default::default()
    };
    let mut live = capture::claude_hook(
        &ctx,
        "UserPromptSubmit",
        &json!({"prompt_id":"one","prompt":"sample"}),
        1000,
    )
    .pop()
    .unwrap();
    let mut imported = live.clone();
    imported.ts = "1970-01-01T00:00:00.000Z".into();
    imported.capture = "import".into();
    live.source.kind = "send".into();
    live.who = Some("helper".into());
    let rows = || {
        read_file(&root.join("role-a/1970-01.example.jsonl"))
            .unwrap()
            .rows
    };

    assert_eq!(archive.append(imported.clone()), Outcome::Written);
    assert_eq!(archive.append(live.clone()), Outcome::Written);
    assert_eq!(archive.append(live.clone()), Outcome::Duplicate);
    assert_eq!(archive.append(imported.clone()), Outcome::Duplicate);
    assert_eq!(select_records(rows()), vec![json!(live)]);
    assert_eq!(
        select_records(vec![json!(live), json!(imported)]),
        vec![json!(live)]
    );
}
