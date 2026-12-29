//! What a removal selects and in which order it works, on synthetic rows.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use agent_memory::key::{dedup_id, human_component};
use agent_memory::removed::{Conversation, Removed, Selection, Session, remove};
use agent_memory::row::validate;
use agent_memory::{Archive, ArchiveConfig, Cls, Outcome};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const HOST: &str = "host";

/// A row of the conversation `p`. Its text is its name in the assertions.
fn row(cls: Cls, turn: &str, who: Option<&str>, text: &str) -> Value {
    let component = match cls {
        Cls::Human => human_component(turn, text),
        Cls::Final => turn.to_owned(),
        _ => text.to_owned(),
    };
    let speaker = if cls == Cls::Final { "agent" } else { "user" };
    let row = json!({"v": 1, "id": dedup_id("claude", "p", &component, cls),
        "ts": "2026-12-05T00:00:00.000Z", "turn_id": turn, "role": "r", "session_id": "s",
        "provider_session_id": "p", "provider_msg_id": null, "host": HOST, "harness": "claude",
        "speaker": speaker, "who": who, "cls": cls.as_str(),
        "source": {"kind": "terminal", "msg_id": text}, "text": text, "capture": "hook",
        "redactions": 0, "model": null, "effort": null, "account": null, "stop_reason": null});
    assert_eq!(validate(&row), Ok(()));
    row
}

fn ran(conversation: &str, text: &str) -> Value {
    let mut row = row(Cls::Human, text, None, text);
    row["provider_session_id"] = conversation.into();
    row
}

fn file(archive: &Path, role: &str, month: &str) -> PathBuf {
    archive.join(role).join(format!("{month}.{HOST}.jsonl"))
}

fn write(archive: &Path, role: &str, month: &str, rows: &[Value]) {
    let file = file(archive, role, month);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
    fs::write(file, lines).unwrap();
}

fn spool(archive: &Path, row: &Value) -> PathBuf {
    let dir = archive.with_extension("spool");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{}.json", row["id"].as_str().unwrap()));
    fs::write(&file, row.to_string()).unwrap();
    file
}

fn texts(archive: &Path, month: &str) -> Vec<String> {
    let rows = fs::read_to_string(file(archive, "r", month)).unwrap();
    rows.lines()
        .map(|row| serde_json::from_str::<Value>(row).unwrap()["text"].clone())
        .map(|text| text.as_str().unwrap().to_owned())
        .collect()
}

fn try_speaker(archive: &Path, speaker: &str) -> std::io::Result<Removed> {
    let config = ArchiveConfig::with_dir(archive);
    let speaker = Selection::Speaker(speaker.into());
    remove(&config, HOST, "r", &speaker, true)
}

fn remove_speaker(archive: &Path, speaker: &str) -> Removed {
    try_speaker(archive, speaker).unwrap()
}

/// Remove the session `s`, whose records name `conversations`.
fn remove_session(archive: &Path, conversations: &[&str]) -> std::io::Result<Removed> {
    let conversations = conversations.iter();
    let session = Session {
        id: "s".into(),
        conversations: conversations
            .map(|id| -> Conversation { ("claude".into(), (*id).into()) })
            .collect(),
    };
    let config = ArchiveConfig::with_dir(archive);
    remove(
        &config,
        HOST,
        "r",
        &Selection::Sessions(vec![session]),
        true,
    )
}

#[test]
fn a_speaker_selects_messages_and_the_answers_of_these_turns_only() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    let november = [
        row(Cls::Human, "1", Some("a"), "from a"),
        // Someone else added this to the same turn.
        row(Cls::Human, "1", Some("b"), "from b"),
        row(Cls::Peer, "2", Some("a"), "mail from a"),
        row(Cls::Final, "2", None, "answer 2"),
        row(Cls::Human, "3", None, "typed"),
        row(Cls::Human, "text:0", Some("a"), "no turn id"),
    ];
    write(&archive, "r", "2026-11", &november);
    let december = [
        row(Cls::Final, "1", None, "answer 1"),
        row(Cls::Final, "3", None, "answer 3"),
    ];
    write(&archive, "r", "2026-12", &december);
    write(&archive, "other", "2026-11", &november);
    write(&archive, "other", "2026-12", &december);
    // The answers of a role count only with a prompt in that role.
    write(&archive, "third", "2026-12", &december);

    let removed = remove_speaker(&archive, "a");
    assert_eq!(removed.removal.failures, Vec::<String>::new());
    let months = removed.removal.months.iter();
    let months: Vec<_> = months.map(|month| (&month.month[..], month.rows)).collect();
    assert_eq!(months, [("2026-11", 3), ("2026-12", 1)]);
    assert_eq!(texts(&archive, "2026-11"), ["from b", "answer 2", "typed"]);
    assert_eq!(texts(&archive, "2026-12"), ["answer 3"]);
    assert_eq!((removed.no_speaker, removed.no_turn_id), (1, 1));
    // Three messages and the answer of the first one.
    assert_eq!(removed.other_roles, 4);
}

/// The answer of a prompt in a month that cannot be read would stay unknown.
#[test]
fn a_month_that_cannot_be_read_stops_the_removal_before_any_change() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    let prompt = row(Cls::Human, "1", Some("a"), "from a");
    write(&archive, "r", "2026-11", &[prompt]);
    // Not a regular file.
    fs::create_dir(file(&archive, "r", "2026-12")).unwrap();
    assert!(try_speaker(&archive, "a").is_err());
    assert_eq!(texts(&archive, "2026-11"), ["from a"]);
    assert!(!dir.path().join("archive.removed").exists());
}

/// The prompt goes last, because only it shows whose answer is left.
#[test]
fn a_stopped_removal_is_finished_for_its_own_speaker_only() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    let prompt = row(Cls::Human, "1", Some("a"), "from a");
    write(&archive, "r", "2026-11", &[prompt]);
    let answer = row(Cls::Final, "1", None, "answer");
    write(&archive, "r", "2026-12", &[answer]);
    // The answer can be read but not removed.
    let lock = archive.join(format!("r/2026-12.{HOST}.lock"));
    fs::create_dir(&lock).unwrap();
    let removed = remove_speaker(&archive, "a");
    assert_eq!(removed.removal.failures.len(), 1);
    assert_eq!(removed.removal.months, []);
    fs::remove_dir(&lock).unwrap();
    assert_eq!(texts(&archive, "2026-11"), ["from a"]);

    let other = remove_speaker(&archive, "b");
    assert_eq!(other.removal.months, []);
    assert_eq!(texts(&archive, "2026-12"), ["answer"]);

    assert_eq!(remove_speaker(&archive, "a").removal.months.len(), 2);
    assert_eq!(texts(&archive, "2026-11"), Vec::<String>::new());
    assert_eq!(texts(&archive, "2026-12"), Vec::<String>::new());
}

#[test]
fn json_that_is_not_a_row_keeps_its_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    let prompt = row(Cls::Human, "1", Some("a"), "from a");
    let mut other = prompt.clone();
    other.as_object_mut().unwrap().remove("text");
    let others = [json!({"session_id": "s"}), other];
    write(&archive, "r", "2026-12", &[&[prompt][..], &others].concat());
    let receipt = spool(&archive, &others[1]);
    let removed = remove_session(&archive, &[]).unwrap();
    assert_eq!(removed.removal.months[0].rows, 1);
    assert_eq!(removed.spooled.unwrap(), 0);
    let kept = fs::read_to_string(file(&archive, "r", "2026-12")).unwrap();
    assert_eq!(kept, format!("{}\n{}\n", others[0], others[1]));
    assert!(receipt.exists());
}

/// The writer has seen no mark and has its lock, but not yet its file.
#[test]
fn a_removal_waits_for_the_first_row_of_a_new_month() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    fs::create_dir_all(archive.join("r")).unwrap();
    let writer = File::create(archive.join(format!("r/2026-12.{HOST}.lock"))).unwrap();
    writer.lock().unwrap();
    let removal = thread::spawn({
        let archive = archive.clone();
        move || remove_session(&archive, &[]).unwrap()
    });
    wait_for(dir.path().join("archive.removed/s.json"));
    // Enough for a removal that does not wait.
    thread::sleep(Duration::from_millis(100));
    write(&archive, "r", "2026-12", &[ran("p", "first")]);
    drop(writer);
    assert_eq!(removal.join().unwrap().removal.months.len(), 1);
    assert_eq!(texts(&archive, "2026-12"), Vec::<String>::new());
}

/// Each month and the spool name another conversation.
#[test]
fn every_conversation_is_marked_before_a_row_is_removed() {
    // SAFETY: geteuid has no preconditions. Root can write to every directory.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    remove_session(&archive, &["p-1"]).unwrap();
    write(&archive, "r", "2026-11", &[ran("p-1", "one")]);
    write(&archive, "r", "2026-12", &[ran("p-2", "two")]);
    let receipt = spool(&archive, &ran("p-3", "three"));

    // The mark has `p-1` and cannot get the others.
    let marks = dir.path().join("archive.removed");
    fs::set_permissions(&marks, fs::Permissions::from_mode(0o500)).unwrap();
    let stopped = remove_session(&archive, &["p-1"]);
    fs::set_permissions(&marks, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(stopped.is_err());
    assert_eq!(texts(&archive, "2026-11"), ["one"]);
    assert_eq!(texts(&archive, "2026-12"), ["two"]);
    assert!(receipt.exists());

    let removed = remove_session(&archive, &[]).unwrap();
    assert_eq!(removed.removal.months.len(), 2);
    assert_eq!(removed.spooled.unwrap(), 1);
    let mark = fs::read_to_string(marks.join("s.json")).unwrap();
    for conversation in ["p-1", "p-2", "p-3"] {
        assert!(mark.contains(conversation), "{mark}");
    }
}

/// The hook saw no mark. It ends directly after it has saved the row.
#[test]
fn a_removal_finds_the_receipt_of_a_writer_that_checked_before() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    fs::create_dir_all(&archive).unwrap();
    let writer = File::open(&archive).unwrap();
    writer.lock_shared().unwrap();
    let removal = thread::spawn({
        let archive = archive.clone();
        move || remove_session(&archive, &[]).unwrap()
    });
    wait_for(dir.path().join("archive.removed/s.json"));
    thread::sleep(Duration::from_millis(100));
    let receipt = spool(&archive, &ran("p", "late"));
    drop(writer);
    assert_eq!(removal.join().unwrap().spooled.unwrap(), 1);
    assert!(!receipt.exists());
}

#[test]
fn a_writer_saves_no_receipt_while_a_removal_excludes_it() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    fs::create_dir_all(&archive).unwrap();
    let mut config = ArchiveConfig::with_dir(&archive);
    config.roles.push("r".into());
    let row = serde_json::from_value(ran("p", "live")).unwrap();
    let removal = File::open(&archive).unwrap();
    removal.lock().unwrap();
    let spool = dir.path().join("archive.spool");
    let outcomes = Archive::new(config.clone()).append_turn(vec![row], || {
        let receipts = fs::read_dir(&spool).into_iter().flatten().count();
        assert_eq!(receipts, 0);
        drop(removal);
        remove_session(&archive, &[]).unwrap();
    });
    assert_eq!(outcomes, [Outcome::Disabled]);
    assert!(!file(&archive, "r", "2026-12").exists());
}

fn drain(archive: &Path) -> usize {
    let mut config = ArchiveConfig::with_dir(archive);
    config.roles.push("r".into());
    let mut failures = Vec::new();
    let drained = Archive::new(config).drain_whole_spool(&mut failures);
    assert_eq!(failures, Vec::<String>::new());
    drained.kept
}

fn wait_for(mark: PathBuf) {
    while !mark.exists() {
        thread::sleep(Duration::from_millis(1));
    }
}

/// Another process drains the spool after the first mark. Then the removal fails.
#[test]
fn a_repeat_finds_a_conversation_that_only_the_spool_names() {
    // SAFETY: geteuid has no preconditions. Root can write to every directory.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    write(&archive, "r", "2026-11", &[]);
    let lock = File::create(archive.join(format!("r/2026-11.{HOST}.lock"))).unwrap();
    lock.lock().unwrap();
    spool(&archive, &ran("p", "waits"));
    let removal = thread::spawn({
        let archive = archive.clone();
        move || remove_session(&archive, &[])
    });
    let marks = dir.path().join("archive.removed");
    wait_for(marks.join("s.json"));
    fs::set_permissions(&marks, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(drain(&archive), 1);
    drop(lock);
    let stopped = removal.join().unwrap();
    fs::set_permissions(&marks, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(stopped.is_err());

    assert_eq!(remove_session(&archive, &[]).unwrap().spooled.unwrap(), 1);
    let mark = fs::read_to_string(marks.join("s.json")).unwrap();
    assert!(mark.contains(r#"["claude","p"]"#), "{mark}");
}

#[test]
fn a_repeat_finds_the_answer_to_a_prompt_that_only_the_spool_has() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    let prompt = row(Cls::Human, "1", Some("a"), "from a");
    let answer = row(Cls::Final, "1", None, "answer");
    let ids = [&prompt, &answer].map(|row| row["id"].as_str().unwrap().to_owned());
    spool(&archive, &prompt);
    write(&archive, "r", "2027-01", &[answer]);
    let writer = File::open(&archive).unwrap();
    writer.lock_shared().unwrap();
    let removal = thread::spawn({
        let archive = archive.clone();
        move || remove_speaker(&archive, "a")
    });
    for id in ids {
        wait_for(dir.path().join("archive.removed/rows").join(id));
    }
    assert_eq!(drain(&archive), 1);
    let lock = archive.join(format!("r/2027-01.{HOST}.lock"));
    fs::create_dir(&lock).unwrap();
    drop(writer);
    assert_eq!(removal.join().unwrap().removal.failures.len(), 1);
    fs::remove_dir(&lock).unwrap();

    let removed = remove_speaker(&archive, "a");
    assert_eq!(removed.removal.months.len(), 1);
    assert_eq!(removed.spooled.unwrap(), 1);
    assert_eq!(texts(&archive, "2027-01"), Vec::<String>::new());
}
