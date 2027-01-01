use std::fs;
use std::path::{Path, PathBuf};

use agent_memory::transcript_import::{
    Harness, ImportOptions, LastTurn, Owner, Owners, Source, import, parse,
};
use agent_memory::{ArchiveConfig, Row};
use pretty_assertions::assert_eq;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

/// The archive directory is a subdirectory of the TempDir: the spool directory
/// is a sibling of the archive directory (`OsString::push` concatenates
/// `.spool` without a separator), so a bare TempDir archive directory would
/// leave `<tempdir>.spool` beside it when the TempDir is dropped.
fn archive_dir(dir: &TempDir) -> PathBuf {
    dir.path().join("archive")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/transcripts")
        .join(name)
}

fn text(name: &str) -> String {
    fs::read_to_string(fixture(name)).unwrap()
}

fn owner() -> Owner {
    Owner {
        role: "builder".into(),
        session_id: "sess-1".into(),
        host: "host-a".into(),
        account: Some("acct-1".into()),
        ..Default::default()
    }
}

fn key(harness: &str, session: &str, msg: &str, cls: &str) -> String {
    let digest = Sha256::digest(format!("{harness}|{session}|{msg}|{cls}"));
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn summary(rows: &[Row]) -> Vec<(String, String)> {
    rows.iter()
        .map(|r| (r.cls.as_str().to_string(), r.text.clone()))
        .collect()
}

/// Spec text key: first 16 hex of sha256 of the trimmed raw text.
fn text_key(text: &str) -> String {
    let digest = Sha256::digest(text.trim().as_bytes());
    digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..16]
        .to_string()
}

fn human_key(harness: &str, session: &str, turn: &str, text: &str) -> String {
    key(
        harness,
        session,
        &format!("{turn}#{}", text_key(text)),
        "human",
    )
}

fn pair(cls: &str, text: &str) -> (String, String) {
    (cls.to_string(), text.to_string())
}

#[test]
fn claude_extracts_human_and_final_only() {
    let rows = parse(Harness::Claude, &[&text("claude-main.jsonl")], &owner());
    assert_eq!(
        summary(&rows),
        vec![
            pair("human", "first question"),
            pair("final", "first answer"),
            pair("human", "second question token=[redacted]"),
            pair("human", "queued follow-up"),
            pair("final", "second final answer"),
        ]
    );
    let all = serde_json::to_string(&rows).unwrap();
    for banned in [
        "THINKING",
        "TOOL-INPUT",
        "TOOL-RESULT",
        "META-ROW",
        "COMPACT-SUMMARY",
        "SIDECHAIN",
        "let me look",
        "second answer part",
    ] {
        assert!(!all.contains(banned), "leaked {banned}");
    }
    let final_row = &rows[4];
    assert_eq!(final_row.harness, "claude");
    assert_eq!(final_row.model.as_deref(), Some("claude-test-1"));
    assert_eq!(final_row.effort.as_deref(), Some("medium"));
    assert_eq!(final_row.account.as_deref(), Some("acct-1"));
    assert_eq!(final_row.turn_id, "p-2");
    assert_eq!(final_row.ts, "2026-12-01T10:02:00.000Z");
    assert_eq!(rows[0].capture, "import");
    assert_eq!(rows[0].role, "builder");
}

#[test]
fn redaction_is_applied_and_counted() {
    let rows = parse(Harness::Claude, &[&text("claude-main.jsonl")], &owner());
    assert_eq!(rows[2].redactions, 1);
    assert_eq!(rows[0].redactions, 0);
    assert!(!serde_json::to_string(&rows).unwrap().contains("sk-fixture"));
}

#[test]
fn rotated_claude_files_yield_no_duplicates() {
    let rows = parse(
        Harness::Claude,
        &[&text("claude-main.jsonl"), &text("claude-rotated.jsonl")],
        &owner(),
    );
    let mut ids: Vec<_> = rows.iter().map(|r| r.id.clone()).collect();
    let total = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), total);
    assert_eq!(total, 7);
}

#[test]
fn codex_keeps_final_answer_with_turn_context() {
    let rows = parse(Harness::Codex, &[&text("codex-rollout.jsonl")], &owner());
    assert_eq!(
        summary(&rows),
        vec![
            pair("human", "codex question"),
            pair("final", "codex final answer"),
            pair("human", "second codex question"),
            pair("human", "added codex message"),
            pair("final", "second codex answer"),
        ]
    );
    assert_eq!(rows[1].model.as_deref(), Some("gpt-test"));
    assert_eq!(rows[1].effort.as_deref(), Some("xhigh"));
    assert_eq!(rows[4].effort.as_deref(), Some("low"));
    assert_eq!(rows[1].turn_id, "turn-1");
    assert_eq!(rows[1].id, key("codex", "prov-codex-1", "turn-1", "final"));
    let all = serde_json::to_string(&rows).unwrap();
    assert!(!all.contains("COMMENTARY") && !all.contains("REASONING"));
}

fn claude_source(files: &[&str], owner: Option<Owner>) -> Source {
    Source {
        harness: Harness::Claude,
        owner,
        conversation: "prov-claude-1".into(),
        files: files.iter().map(|f| fixture(f)).collect(),
    }
}

fn options(dir: &TempDir, dry_run: bool) -> ImportOptions {
    ImportOptions {
        config: ArchiveConfig::resolve(
            &|_| None,
            Some("[archive]\nroles = [\"builder\"]"),
            archive_dir(dir).into(),
        ),
        host: "host-a".into(),
        since: None,
        dry_run,
        notice: |_| None,
        owners: Default::default(),
        capture: "import",
        batch: None,
        session: None,
        unchanged: None,
        repeated_text: false,
        held_texts: None,
    }
}

fn read_ids(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[test]
fn import_routes_rows_by_role_and_utc_month_and_is_idempotent() {
    let dir = TempDir::new().unwrap();
    let sources = [claude_source(
        &["claude-main.jsonl", "claude-rotated.jsonl"],
        Some(owner()),
    )];
    let first = import(&sources, &options(&dir, false)).unwrap();
    assert_eq!(first.total_written(), 7);
    assert_eq!(first.unowned, 0);
    let dec = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
    let jan = archive_dir(&dir).join("builder/2027-01.host-a.jsonl");
    assert_eq!(read_ids(&dec).len(), 5);
    assert_eq!(read_ids(&jan).len(), 2);
    let before = fs::read(&dec).unwrap();

    let second = import(&sources, &options(&dir, false)).unwrap();
    assert_eq!(second.total_written(), 0);
    assert_eq!(second.total_skipped(), 7);
    assert_eq!(fs::read(&dec).unwrap(), before);
}

#[test]
fn import_waits_for_a_month_lock_that_live_capture_holds_briefly() {
    let dir = TempDir::new().unwrap();
    let role = archive_dir(&dir).join("builder");
    fs::create_dir_all(&role).unwrap();
    let lock = fs::File::create(role.join("2026-12.host-a.lock")).unwrap();
    lock.lock().unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(lock);
    });
    let sources = [claude_source(
        &["claude-main.jsonl", "claude-rotated.jsonl"],
        Some(owner()),
    )];
    let report = import(&sources, &options(&dir, false));
    holder.join().unwrap();
    assert_eq!(report.unwrap().total_written(), 7);
}

#[test]
fn import_does_not_append_turns_live_capture_already_wrote() {
    let dir = TempDir::new().unwrap();
    let live = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
    fs::create_dir_all(live.parent().unwrap()).unwrap();
    let live_id = human_key("claude", "prov-claude-1", "p-1", "first question");
    fs::write(
        &live,
        format!("{{\"v\":1,\"id\":\"{live_id}\",\"capture\":\"hook\"}}\n"),
    )
    .unwrap();
    let report = import(
        &[claude_source(&["claude-main.jsonl"], Some(owner()))],
        &options(&dir, false),
    )
    .unwrap();
    assert_eq!(report.total_written(), 4);
    assert_eq!(report.total_skipped(), 1);
    let ids = read_ids(&live);
    assert_eq!(ids.iter().filter(|i| **i == live_id).count(), 1);
}

#[test]
fn unowned_transcripts_are_counted_and_dry_run_writes_nothing() {
    let dir = TempDir::new().unwrap();
    let sources = [
        claude_source(&["claude-main.jsonl"], None),
        claude_source(&["claude-rotated.jsonl"], Some(owner())),
    ];
    let dry = import(&sources, &options(&dir, true)).unwrap();
    assert_eq!(dry.unowned, 1);
    assert!(dry.total_written() > 0, "dry run still reports counts");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    let real = import(&sources, &options(&dir, false)).unwrap();
    assert_eq!(real.unowned, 1);
    assert_eq!(real.total_written(), dry.total_written());
}

#[test]
fn since_filters_older_rows() {
    let dir = TempDir::new().unwrap();
    let mut opts = options(&dir, false);
    opts.since = Some("2027-01-01".into());
    let report = import(
        &[claude_source(
            &["claude-main.jsonl", "claude-rotated.jsonl"],
            Some(owner()),
        )],
        &opts,
    )
    .unwrap();
    assert_eq!(report.total_written(), 2);
}

#[test]
fn archive_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    import(
        &[claude_source(&["claude-main.jsonl"], Some(owner()))],
        &options(&dir, false),
    )
    .unwrap();
    let file = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[test]
fn codex_skips_turns_live_capture_already_wrote() {
    let dir = TempDir::new().unwrap();
    let live = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
    fs::create_dir_all(live.parent().unwrap()).unwrap();
    let live_id = key("codex", "prov-codex-1", "turn-1", "final");
    fs::write(
        &live,
        format!("{{\"id\":\"{live_id}\",\"cls\":\"final\",\"text\":\"codex final answer\"}}\n"),
    )
    .unwrap();
    let source = Source {
        harness: Harness::Codex,
        owner: Some(owner()),
        conversation: "prov-codex-1".into(),
        files: vec![fixture("codex-rollout.jsonl")],
    };
    let report = import(&[source], &options(&dir, false)).unwrap();
    assert_eq!(report.total_written(), 4);
    assert_eq!(report.total_skipped(), 1);
}

#[test]
fn keys_follow_the_spec_turn_component() {
    let rows = parse(Harness::Claude, &[&text("claude-main.jsonl")], &owner());
    // human: <turn id>#<text key>; final: the turn id. Never the message id.
    assert_eq!(
        rows[0].id,
        human_key("claude", "prov-claude-1", "p-1", "first question")
    );
    assert_eq!(rows[1].id, key("claude", "prov-claude-1", "p-1", "final"));
    assert_eq!(rows[4].id, key("claude", "prov-claude-1", "p-2", "final"));
    // The queued prompt is its own human row of the nearest preceding turn.
    assert_eq!(
        rows[3].id,
        human_key("claude", "prov-claude-1", "p-2", "queued follow-up")
    );
    assert_ne!(rows[2].id, rows[3].id);
    assert_eq!(rows[3].turn_id, "p-2");
}

#[test]
fn every_row_carries_harness_and_agent_fields() {
    let rows = parse(Harness::Codex, &[&text("codex-rollout.jsonl")], &owner());
    for row in &rows {
        let value = serde_json::to_value(row).unwrap();
        assert_eq!(value["harness"], "codex");
        assert_eq!(value["v"], 1);
        assert!(value["ts"].as_str().unwrap().ends_with('Z'));
    }
    let human = serde_json::to_value(&rows[0]).unwrap();
    assert_eq!(human["who"], Value::Null);
    assert_eq!(human["source"]["kind"], "terminal");
    let unknown = serde_json::to_value(&rows[1]).unwrap();
    assert_eq!(unknown["model"], "gpt-test");
}

#[test]
fn an_unsafe_role_never_names_a_directory() {
    let dir = TempDir::new().unwrap();
    let mut o = owner();
    o.role = "../escape".into();
    let mut options = options(&dir, false);
    let file = "[archive]\nroles = [\"../escape\", \"_unassigned\"]";
    options.config = ArchiveConfig::resolve(&|_| None, Some(file), archive_dir(&dir).into());
    import(&[claude_source(&["claude-main.jsonl"], Some(o))], &options).unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn copied_rows_keep_their_origin_session_and_unattributed_rows_are_counted() {
    let parsed = agent_memory::transcript_import::parse_counted(
        Harness::Claude,
        &[&text("claude-forked.jsonl")],
        &owner(),
    );
    assert_eq!(parsed.unattributed, 1);
    assert_eq!(
        summary(&parsed.rows),
        vec![
            pair("human", "copied question"),
            pair("final", "copied answer"),
            pair("human", "question after resume"),
            pair("final", "answer after resume"),
        ]
    );
    assert_eq!(
        parsed.rows[0].id,
        human_key("claude", "prov-claude-0", "p-0", "copied question")
    );
    assert_eq!(
        parsed.rows[1].id,
        key("claude", "prov-claude-0", "p-0", "final")
    );
    assert_eq!(
        parsed.rows[3].id,
        key("claude", "prov-claude-1", "p-6", "final")
    );
    let all = serde_json::to_string(&parsed.rows).unwrap();
    assert!(!all.contains("ORPHAN") && !all.contains("/clear"));
}

#[test]
fn a_final_with_new_text_supersedes_an_empty_interrupt_row() {
    let dir = TempDir::new().unwrap();
    let live = archive_dir(&dir).join("builder/2026-12.host-a.jsonl");
    fs::create_dir_all(live.parent().unwrap()).unwrap();
    let id = key("claude", "prov-claude-1", "p-1", "final");
    fs::write(
        &live,
        format!("{{\"id\":\"{id}\",\"cls\":\"final\",\"text\":\"\"}}\n"),
    )
    .unwrap();
    let sources = [claude_source(&["claude-main.jsonl"], Some(owner()))];
    let first = import(&sources, &options(&dir, false)).unwrap();
    assert_eq!(
        first.total_written(),
        5,
        "final appended beside the empty one"
    );
    let second = import(&sources, &options(&dir, false)).unwrap();
    assert_eq!(second.total_written(), 0);
}

/// Ids published in the spec's `expected-keys.json`, derived from the spec's
/// own (synthetic) transcripts.
#[test]
fn ids_match_the_spec_expected_keys() {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/specs/fixtures/conversation-archive-v1");
    let spec = |name: &str| {
        let path = if name.ends_with(".json") {
            root.join(name)
        } else {
            root.join("transcripts").join(name)
        };
        fs::read_to_string(path).unwrap()
    };
    let expected: Value = serde_json::from_str(&spec("expected-keys.json")).unwrap();
    let id_of = |name: &str| {
        expected["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let claude = parse(
        Harness::Claude,
        &[&spec("claude-transcript.jsonl")],
        &owner(),
    );
    let codex = parse(Harness::Codex, &[&spec("codex-rollout.jsonl")], &owner());
    let ids = |rows: &[Row]| rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        ids(&claude),
        vec![
            id_of("claude-human"),
            id_of("claude-human-queued"),
            id_of("claude-final")
        ]
    );
    assert_eq!(
        ids(&codex),
        vec![
            id_of("codex-human"),
            id_of("codex-human-added"),
            id_of("codex-final")
        ]
    );
}

fn user_row(session: &str, prompt: &str, text: &str) -> String {
    serde_json::json!({"type":"user","uuid":format!("u-{session}-{prompt}"),"sessionId":session,
        "promptId":prompt,"turnPromptId":prompt,"timestamp":"2026-12-05T10:00:00.000Z",
        "message":{"role":"user","content":text}})
    .to_string()
}

fn assistant_row(session: Option<&str>, uuid: Option<&str>, text: &str) -> String {
    let mut row = serde_json::json!({"type":"assistant","timestamp":"2026-12-05T10:00:05.000Z",
        "message":{"model":"claude-test-1","stop_reason":"end_turn","content":[{"type":"text","text":text}]}});
    if let Some(session) = session {
        row["sessionId"] = session.into();
    }
    if let Some(uuid) = uuid {
        row["uuid"] = uuid.into();
    }
    row.to_string()
}

fn parse_claude(lines: &[String]) -> agent_memory::transcript_import::Parsed {
    let text = lines.join("\n");
    agent_memory::transcript_import::parse_counted(Harness::Claude, &[&text], &owner())
}

#[test]
fn imported_text_masks_provider_history_credentials_and_counts_only_new_masks() {
    let input = "https://example:fixture-one@example.invalid/path?signature=fixture-two --password fixture-three token=[redacted]";
    let parsed = parse_claude(&[user_row("s1", "p1", input)]);
    let row = &parsed.rows[0];
    assert_eq!(row.redactions, 3);
    assert_eq!(
        row.text,
        "https://example:[redacted]@example.invalid/path?signature=[redacted] --password [redacted] token=[redacted]"
    );
}

#[test]
fn a_secret_across_the_cap_is_redacted_before_truncation() {
    let marker = "token=sk-fixture-secret-0123456789";
    let text = format!("{} {marker}", "a".repeat((1 << 20) - 3));
    let parsed = parse_claude(&[user_row("s1", "p1", &text)]);
    let row = &parsed.rows[0];
    assert_eq!(row.redactions, 1);
    assert!(!row.text.contains("token=sk-"));
    assert!(row.text.len() <= 1 << 20);
    assert_eq!(row.truncated, Some(true));
}

#[test]
fn ids_with_a_separator_are_rejected_not_collided() {
    let parsed = parse_claude(&[
        user_row("a|b", "c", "same text"),
        user_row("a", "b|c", "same text"),
    ]);
    assert!(parsed.rows.is_empty());
}

#[test]
fn queued_and_assistant_rows_state_their_own_session() {
    let queued =
        serde_json::json!({"type":"attachment","uuid":"q1","timestamp":"2026-12-05T10:00:01.000Z",
        "attachment":{"type":"queued_command","prompt":"queued no session"}})
        .to_string();
    let parsed = parse_claude(&[
        user_row("s1", "p1", "question"),
        queued,
        assistant_row(None, Some("a1"), "answer without session"),
    ]);
    assert_eq!(summary(&parsed.rows), vec![pair("human", "question")]);
    assert_eq!(parsed.unattributed, 2);

    // The answer must prove itself when the preceding row is from another session.
    let mut answer: serde_json::Value =
        serde_json::from_str(&assistant_row(Some("s2"), Some("a1"), "answer")).unwrap();
    answer["session_id"] = "s2".into();
    let other = parse_claude(&[user_row("s1", "p1", "question"), answer.to_string()]);
    assert_eq!(other.rows[1].id, key("claude", "s2", "p1", "final"));
}

#[test]
fn codex_turn_after_bad_session_meta_is_not_assigned_to_a_prior_thread() {
    let second = [
        r#"{"type":"session_meta","payload":{"id":null}}"#,
        r#"{"timestamp":"2026-12-06T08:00:00.000Z","type":"event_msg","payload":{"type":"task_started","turn_id":"turn-9"}}"#,
        r#"{"timestamp":"2026-12-06T08:00:01.000Z","type":"event_msg","payload":{"type":"user_message","message":"orphan"}}"#,
    ]
    .join("\n");
    let first = text("codex-rollout.jsonl");
    let parsed = agent_memory::transcript_import::parse_counted(
        Harness::Codex,
        &[&first, &second],
        &owner(),
    );
    assert!(parsed.rows.iter().all(|r| r.turn_id != "turn-9"));
    assert_eq!(parsed.unattributed, 1);
}

#[test]
fn meta_attachments_are_not_human_and_a_queued_prompt_drops_the_earlier_answer() {
    let meta = serde_json::json!({"type":"attachment","uuid":"q1","sessionId":"s1","isMeta":true,
        "timestamp":"2026-12-05T10:00:01.000Z","attachment":{"type":"queued_command","prompt":"meta queued"}})
    .to_string();
    let queued = serde_json::json!({"type":"attachment","uuid":"q2","sessionId":"s1",
        "timestamp":"2026-12-05T10:00:02.000Z","attachment":{"type":"queued_command","prompt":"real queued"}})
    .to_string();
    let parsed = parse_claude(&[
        user_row("s1", "p1", "question"),
        assistant_row(Some("s1"), Some("a1"), "answer before the queued prompt"),
        meta,
        queued,
    ]);
    assert_eq!(
        summary(&parsed.rows),
        vec![pair("human", "question"), pair("human", "real queued")]
    );
}

#[test]
fn a_replayed_pair_parses_to_one_human_and_one_final() {
    let mut human: serde_json::Value =
        serde_json::from_str(&user_row("s1", "p1", "question")).unwrap();
    human.as_object_mut().unwrap().remove("uuid");
    let pair_rows = [human.to_string(), assistant_row(Some("s1"), None, "answer")];
    let mut lines = pair_rows.to_vec();
    lines.extend(pair_rows);
    let parsed = parse_claude(&lines);
    assert_eq!(parsed.rows.len(), 2);
}

#[test]
fn stop_reason_is_null_unless_stated() {
    let rows = parse(Harness::Codex, &[&text("codex-rollout.jsonl")], &owner());
    assert_eq!(rows[1].stop_reason, None);
    assert_eq!(rows[4].stop_reason, None);
    let stated = [
        r#"{"type":"session_meta","payload":{"id":"t1"}}"#,
        r#"{"timestamp":"2026-12-06T08:00:00.000Z","type":"event_msg","payload":{"type":"task_started","turn_id":"turn-1"}}"#,
        r#"{"timestamp":"2026-12-06T08:00:01.000Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"turn-1","last_agent_message":"cut","stop_reason":"max_tokens"}}"#,
    ]
    .join("\n");
    let rows = parse(Harness::Codex, &[&stated], &owner());
    assert_eq!(rows[0].stop_reason.as_deref(), Some("max_tokens"));
}

#[test]
fn an_unattributed_later_answer_discards_the_earlier_candidate() {
    let parsed = parse_claude(&[
        user_row("s1", "p1", "question"),
        assistant_row(Some("s1"), Some("a1"), "tool preamble"),
        assistant_row(None, Some("a2"), "later answer with no session"),
    ]);
    assert_eq!(summary(&parsed.rows), vec![pair("human", "question")]);
    assert_eq!(parsed.unattributed, 1);
}

#[test]
fn import_appends_a_late_frame_and_replays_the_closed_month_once() {
    let dir = TempDir::new().unwrap();
    let role = archive_dir(&dir).join("builder");
    fs::create_dir_all(&role).unwrap();
    let closed = role.join("2026-12.host-a.jsonl.zst");
    let source = claude_source(&["claude-main.jsonl"], Some(owner()));
    let empty = std::process::Command::new("zstd")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .args(["-q", "-c"])
        .output()
        .unwrap();
    assert!(empty.status.success());
    fs::write(&closed, empty.stdout).unwrap();
    let sources = [source];
    let result = import(&sources, &options(&dir, false)).unwrap();
    assert_eq!(result.total_written(), 5);
    assert!(
        !role.join("2026-12.host-a.jsonl").exists(),
        "late rows must stay in the closed month"
    );
    let decoded = std::process::Command::new("zstd")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .args(["-dcq"])
        .arg(closed)
        .output()
        .unwrap();
    assert!(decoded.status.success());
    assert_eq!(
        String::from_utf8(decoded.stdout).unwrap().lines().count(),
        5
    );
    for dry_run in [true, false] {
        assert_eq!(
            import(&sources, &options(&dir, dry_run))
                .unwrap()
                .total_skipped(),
            5
        );
    }
}

#[test]
fn image_uri_examples_retain_prose_and_mask_only_inline_content() {
    let prose = "Check that src starts with data:image/ before decoding.";
    let image = "left data:image/png;base64,QUJDRA== right";
    let parsed = parse_claude(&[user_row("s1", "p1", prose), user_row("s1", "p2", image)]);
    assert_eq!(parsed.rows.len(), 2);
    assert_eq!(parsed.rows[0].text, prose);
    assert_eq!(parsed.rows[1].text, "left [redacted] right");
    assert_eq!(parsed.rows[1].redactions, 1);
}

#[test]
fn archive_keeps_ordinary_urls_and_masks_all_history_credentials() {
    let ordinary = "Follow https://example.invalid/index?lang=en#top for notes.";
    let input = "DB_PASSWORD=fixture1 AWS_SECRET_ACCESS_KEY=fixture2 client_secret=fixture3 https://user:fixture4@example.invalid/path?signature=fixture5 --password fixture6";
    let parsed = parse_claude(&[user_row("s1", "p1", ordinary), user_row("s1", "p2", input)]);
    assert_eq!(parsed.rows[0].text, ordinary);
    assert_eq!(parsed.rows[0].redactions, 0);
    assert_eq!(parsed.rows[1].redactions, 6);
    assert!(!parsed.rows[1].text.contains("fixture"));
}

/// Machine input shares the shapes of a prompt, and a transcript can end
/// while the turn still runs.
#[test]
fn injected_input_and_a_running_turn_yield_no_human_or_final_row() {
    let rows = parse(Harness::Claude, &[&text("claude-injected.jsonl")], &owner());
    let without_the_notice: Vec<_> = summary(&rows)
        .into_iter()
        .filter(|(_, text)| !text.contains("agent-notice"))
        .collect();
    assert_eq!(
        without_the_notice,
        vec![
            pair("human", "typed question"),
            pair("final", "typed answer"),
            pair("final", "answer to the notice"),
            pair("human", "question still running"),
        ]
    );
}

#[test]
fn a_copied_turn_without_a_known_origin_is_counted_and_not_stored() {
    let dir = TempDir::new().unwrap();
    let mut options = options(&dir, false);
    let mut owners = Owners::default();
    owners.claim(Harness::Claude, "prov-claude-1", &owner());
    options.owners = owners;
    let sources = [claude_source(&["claude-forked.jsonl"], Some(owner()))];
    let report = import(&sources, &options).unwrap();
    let stored =
        fs::read_to_string(archive_dir(&dir).join("builder/2026-12.host-a.jsonl")).unwrap();
    let texts: Vec<String> = stored
        .lines()
        .map(|line| serde_json::from_str::<Row>(line).unwrap().text)
        .collect();
    assert_eq!(texts, ["question after resume", "answer after resume"]);
    // The copied question and answer, and the prompt that states no session.
    assert_eq!(report.unattributed, 3);
}

#[test]
fn a_transcript_that_starts_with_a_command_keeps_its_answer() {
    let parsed = parse_claude(&[
        user_row("s1", "p1", "<command-name>/review</command-name>"),
        assistant_row(Some("s1"), Some("a1"), "answer to the command"),
        user_row("s1", "p2", "typed question"),
        assistant_row(Some("s1"), Some("a2"), "typed answer"),
    ]);
    assert_eq!(
        summary(&parsed.rows),
        vec![
            pair("final", "answer to the command"),
            pair("human", "typed question"),
            pair("final", "typed answer"),
        ]
    );
    assert_eq!(parsed.rows[0].id, key("claude", "s1", "p1", "final"));
}

/// A Codex fork that holds a copy of its parent: its own header, the copied
/// history with the parent's header, the marker of the fork, and then its new
/// turn. Codex gives the copied lines the time of the fork.
fn codex_fork(with_marker: bool) -> Vec<Value> {
    let event = |payload: Value| serde_json::json!({"timestamp":"2026-12-06T08:00:00.000Z","type":"event_msg","payload":payload});
    let header = |id: &str| serde_json::json!({"timestamp":"2026-12-06T08:00:00.000Z","type":"session_meta","payload":{"id":id}});
    let settings = |id: &str| {
        event(
            serde_json::json!({"type":"thread_settings_applied","thread_id":id,"thread_settings":{}}),
        )
    };
    let turn = |id: &str| {
        [
            event(serde_json::json!({"type":"task_started","turn_id":id})),
            serde_json::json!({"type":"turn_context","payload":{"turn_id":id,"model":"gpt-test"}}),
            event(serde_json::json!({"type":"user_message","message":format!("{id} question")})),
            event(
                serde_json::json!({"type":"task_complete","turn_id":id,"last_agent_message":format!("{id} answer")}),
            ),
        ]
    };
    let mut lines = vec![
        header("prov-fork"),
        header("prov-parent"),
        settings("prov-parent"),
    ];
    lines.extend(turn("copied"));
    if with_marker {
        lines.push(settings("prov-fork"));
    }
    lines.extend(turn("own"));
    lines
}

/// `codex migrate-rollouts` drops the header of the parent.
fn migrated_codex_fork() -> Vec<Value> {
    let mut lines = codex_fork(true);
    lines[0]["payload"]["forked_from_id"] = "prov-parent".into();
    lines.remove(1);
    lines
}

fn json_lines(lines: &[Value]) -> String {
    let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
    lines.join("\n")
}

/// The stored `(session_id, provider_session_id, text)` of a fork, and the
/// number of turns that were counted instead.
fn import_codex_fork(lines: &[Value], parent: Option<&str>) -> (Vec<[String; 3]>, usize) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("rollout-fork.jsonl");
    fs::write(&file, json_lines(lines)).unwrap();
    let archive = TempDir::new().unwrap();
    let mut options = options(&archive, false);
    let mut owners = Owners::default();
    owners.claim(Harness::Codex, "prov-fork", &owner());
    if let Some(session_id) = parent {
        let mut parent = owner();
        parent.session_id = session_id.into();
        owners.claim(Harness::Codex, "prov-parent", &parent);
    }
    options.owners = owners;
    let source = Source {
        harness: Harness::Codex,
        owner: Some(owner()),
        conversation: "prov-fork".into(),
        files: vec![file],
    };
    let report = import(&[source], &options).unwrap();
    let stored = fs::read_to_string(archive_dir(&archive).join("builder/2026-12.host-a.jsonl"));
    let rows = stored
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let row: Row = serde_json::from_str(line).unwrap();
            [row.session_id, row.provider_session_id.unwrap(), row.text]
        })
        .collect();
    (rows, report.unattributed)
}

#[test]
fn a_codex_fork_with_an_unknown_parent_keeps_only_its_own_turns() {
    let own = |text: &str| ["sess-1".into(), "prov-fork".into(), text.into()];
    assert_eq!(
        import_codex_fork(&codex_fork(true), None),
        (vec![own("own question"), own("own answer")], 1)
    );
}

#[test]
fn a_codex_fork_with_a_known_parent_keeps_only_its_own_turns() {
    let own = |text: &str| ["sess-1".into(), "prov-fork".into(), text.into()];
    assert_eq!(
        import_codex_fork(&codex_fork(true), Some("sess-parent")),
        (vec![own("own question"), own("own answer")], 1)
    );
}

#[test]
fn a_codex_fork_that_does_not_mark_its_own_turns_stores_none() {
    for parent in [None, Some("sess-parent")] {
        let stored = import_codex_fork(&codex_fork(false), parent);
        assert_eq!(stored, (vec![], 2), "{parent:?}");
    }
}

/// A Claude fork gives the copied rows its own `sessionId` and marks them with
/// `forkedFrom`.
#[test]
fn a_claude_fork_keeps_only_its_own_turns() {
    let copied = |row: String| {
        let mut row: Value = serde_json::from_str(&row).unwrap();
        row["forkedFrom"] = serde_json::json!({"sessionId":"origin","messageUuid":"m-1"});
        row.to_string()
    };
    let parsed = parse_claude(&[
        copied(user_row("fork", "p1", "copied question")),
        copied(assistant_row(Some("fork"), Some("a1"), "copied answer")),
        user_row("fork", "p2", "own question"),
        assistant_row(Some("fork"), Some("a2"), "own answer"),
    ]);
    assert_eq!(
        summary(&parsed.rows),
        vec![pair("human", "own question"), pair("final", "own answer")]
    );
    assert_eq!(parsed.rows[1].id, key("claude", "fork", "p2", "final"));
    assert_eq!(parsed.unattributed, 1);
}

#[test]
fn a_migrated_codex_fork_keeps_only_its_own_turns() {
    let own = |text: &str| ["sess-1".into(), "prov-fork".into(), text.into()];
    for parent in [None, Some("sess-parent")] {
        assert_eq!(
            import_codex_fork(&migrated_codex_fork(), parent),
            (vec![own("own question"), own("own answer")], 1),
            "{parent:?}"
        );
    }
}

/// A paginated rollout, the default since Codex 0.177, has completed items
/// instead of `user_message` and `agent_message`.
#[test]
fn a_paginated_codex_rollout_keeps_its_prompts_and_answers() {
    let event = |payload: Value| serde_json::json!({"timestamp":"2026-12-06T08:00:00.000Z","type":"event_msg","payload":payload});
    let item = |item: Value| {
        event(
            serde_json::json!({"type":"item_completed","thread_id":"t1","turn_id":"turn-1","item":item}),
        )
    };
    let lines = [
        serde_json::json!({"type":"session_meta","payload":{"id":"t1","history_mode":"paginated"}}),
        event(serde_json::json!({"type":"task_started","turn_id":"turn-1"})),
        item(
            serde_json::json!({"type":"UserMessage","id":"i1","content":[
            {"type":"text","text":"first part, "},
            {"type":"local_image","path":"/fixture.png"},
            {"type":"text","text":"second part"}]}),
        ),
        item(
            serde_json::json!({"type":"AgentMessage","id":"i2","phase":"commentary",
            "content":[{"type":"Text","text":"COMMENTARY"}]}),
        ),
        item(serde_json::json!({"type":"Plan","id":"i3","text":"PLAN"})),
        item(
            serde_json::json!({"type":"AgentMessage","id":"i4","phase":"final_answer",
            "content":[{"type":"Text","text":"the answer"}]}),
        ),
    ];
    let rows = parse(Harness::Codex, &[&json_lines(&lines)], &owner());
    // The live hook joins the text parts of a prompt in the same way.
    let prompt = "first part, second part";
    assert_eq!(
        summary(&rows),
        vec![pair("human", prompt), pair("final", "the answer")]
    );
    assert_eq!(rows[0].id, human_key("codex", "t1", "turn-1", prompt));
    assert_eq!(rows[1].id, key("codex", "t1", "turn-1", "final"));
}

/// Codex reverts a thread into a new rollout that refers to the old one. The
/// new rollout of a reverted fork holds no copy, and it can lack the marker.
#[test]
fn a_reverted_codex_fork_keeps_its_new_turns() {
    let mut lines = codex_fork(true);
    lines[0]["payload"]["forked_from_id"] = "prov-parent".into();
    lines[0]["payload"]["history_base"] =
        serde_json::json!({"thread_id":"prov-fork","end_ordinal_exclusive":9});
    lines.drain(1..lines.len() - 4);
    let own = |text: &str| ["sess-1".into(), "prov-fork".into(), text.into()];
    assert_eq!(
        import_codex_fork(&lines, Some("sess-parent")),
        (vec![own("own question"), own("own answer")], 0)
    );
}

/// Every other persisted record of Codex 0.177.3 that carries text, in both
/// history modes. None of them is a prompt or a final answer.
#[test]
fn other_codex_records_with_text_are_ignored() {
    let line = |kind: &str, payload: Value| serde_json::json!({"timestamp":"2026-12-06T08:00:00.000Z","type":kind,"payload":payload});
    let event = |payload: Value| line("event_msg", payload);
    let item = |item: Value| {
        event(
            serde_json::json!({"type":"item_completed","thread_id":"t1","turn_id":"turn-1","item":item}),
        )
    };
    let review = serde_json::json!({"findings":[],"overall_correctness":"IGNORED",
        "overall_explanation":"IGNORED","overall_confidence_score":1.0});
    let lines = [
        line("session_meta", serde_json::json!({"id":"t1"})),
        event(serde_json::json!({"type":"task_started","turn_id":"turn-1"})),
        event(serde_json::json!({"type":"user_message","message":"question"})),
        line(
            "response_item",
            serde_json::json!({"type":"message","role":"user",
            "content":[{"type":"input_text","text":"IGNORED"}]}),
        ),
        line(
            "response_item",
            serde_json::json!({"type":"message","role":"assistant",
            "phase":"final_answer","content":[{"type":"output_text","text":"IGNORED"}]}),
        ),
        line(
            "inter_agent_communication",
            serde_json::json!({"content":"IGNORED"}),
        ),
        line("compacted", serde_json::json!({"message":"IGNORED"})),
        line(
            "realtime_item",
            serde_json::json!({"type":"transcript_segment","role":"user",
            "text":"IGNORED"}),
        ),
        event(serde_json::json!({"type":"agent_message","message":"IGNORED"})),
        event(
            serde_json::json!({"type":"agent_message","phase":"partial_answer","message":"IGNORED"}),
        ),
        event(serde_json::json!({"type":"agent_reasoning","text":"IGNORED"})),
        event(serde_json::json!({"type":"exited_review_mode","review_output":review.clone()})),
        item(serde_json::json!({"type":"AgentMessage","id":"1",
            "content":[{"type":"Text","text":"IGNORED"}]})),
        item(serde_json::json!({"type":"HookPrompt","id":"2",
            "fragments":[{"text":"IGNORED","hookRunId":"h"}]})),
        item(serde_json::json!({"type":"Plan","id":"3","text":"IGNORED"})),
        item(serde_json::json!({"type":"Reasoning","id":"4","summary_text":["IGNORED"]})),
        item(
            serde_json::json!({"type":"FunctionCallOutput","id":"5","name":"ask","output":"IGNORED"}),
        ),
        item(serde_json::json!({"type":"ExitedReviewMode","id":"6","review_output":review})),
        event(
            serde_json::json!({"type":"task_complete","turn_id":"turn-1",
            "last_agent_message":"answer"}),
        ),
    ];
    let rows = parse(Harness::Codex, &[&json_lines(&lines)], &owner());
    assert_eq!(
        summary(&rows),
        vec![pair("human", "question"), pair("final", "answer")]
    );
}

#[test]
fn a_paginated_codex_turn_that_never_ended_keeps_its_last_text() {
    let event = |payload: Value| serde_json::json!({"timestamp":"2026-12-06T08:00:00.000Z","type":"event_msg","payload":payload});
    let lines = [
        serde_json::json!({"type":"session_meta","payload":{"id":"t1","history_mode":"paginated"}}),
        event(serde_json::json!({"type":"task_started","turn_id":"turn-1"})),
        event(
            serde_json::json!({"type":"item_completed","item":{"type":"UserMessage",
            "content":[{"type":"text","text":"question"}]}}),
        ),
        event(
            serde_json::json!({"type":"item_completed","item":{"type":"AgentMessage",
            "phase":"commentary","content":[{"type":"Text","text":"last words"}]}}),
        ),
    ];
    let mut stopped = owner();
    stopped.last_turn = LastTurn::Store;
    let rows = parse(Harness::Codex, &[&json_lines(&lines)], &stopped);
    assert_eq!(
        summary(&rows),
        vec![pair("human", "question"), pair("final", "last words")]
    );
    assert_eq!(rows[1].incomplete, Some(true));
}
