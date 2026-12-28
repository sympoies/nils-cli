//! What a speaker selects, on synthetic rows.

use std::fs;
use std::path::Path;

use agent_memory::key::{dedup_id, human_component};
use agent_memory::removed::{Removed, Selection, remove};
use agent_memory::{ArchiveConfig, Cls};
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
    json!({"id": dedup_id("claude", "p", &component, cls), "turn_id": turn, "role": "r",
        "session_id": "s", "provider_session_id": "p", "harness": "claude",
        "speaker": speaker, "who": who, "cls": cls.as_str(), "text": text})
}

fn write(archive: &Path, role: &str, month: &str, rows: &[Value]) {
    let file = archive.join(role).join(format!("{month}.{HOST}.jsonl"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
    fs::write(file, lines).unwrap();
}

fn texts(archive: &Path, month: &str) -> Vec<String> {
    let file = archive.join("r").join(format!("{month}.{HOST}.jsonl"));
    let rows = fs::read_to_string(file).unwrap();
    rows.lines()
        .map(|row| serde_json::from_str::<Value>(row).unwrap()["text"].clone())
        .map(|text| text.as_str().unwrap().to_owned())
        .collect()
}

fn try_speaker(archive: &Path, speaker: &str) -> std::io::Result<Removed> {
    let config = ArchiveConfig::with_dir(archive);
    remove(
        &config,
        HOST,
        "r",
        &Selection::Speaker(speaker.into()),
        true,
    )
}

fn remove_speaker(archive: &Path, speaker: &str) -> Removed {
    try_speaker(archive, speaker).unwrap()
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
    write(&archive, "other", "2026-12", &november);

    let removed = remove_speaker(&archive, "a");
    assert_eq!(removed.removal.failures, Vec::<String>::new());
    assert_eq!(texts(&archive, "2026-11"), ["from b", "answer 2", "typed"]);
    assert_eq!(texts(&archive, "2026-12"), ["answer 3"]);
    assert_eq!((removed.no_speaker, removed.no_turn_id), (1, 1));
    assert_eq!(removed.other_roles, 3);
}

/// The answer of a prompt in a month that cannot be read would stay unknown.
#[test]
fn a_month_that_cannot_be_read_stops_the_removal_before_any_change() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    let prompt = row(Cls::Human, "1", Some("a"), "from a");
    write(&archive, "r", "2026-11", &[prompt]);
    // Not a regular file.
    fs::create_dir(archive.join(format!("r/2026-12.{HOST}.jsonl"))).unwrap();
    assert!(try_speaker(&archive, "a").is_err());
    assert_eq!(texts(&archive, "2026-11"), ["from a"]);
    assert!(!dir.path().join("archive.removed").exists());
}

#[test]
fn a_repeat_removes_the_answer_when_its_prompt_is_already_gone() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive");
    let prompt = row(Cls::Human, "1", Some("a"), "from a");
    write(&archive, "r", "2026-11", &[prompt]);
    remove_speaker(&archive, "a");
    // As after a run that stopped between the two months.
    let answer = row(Cls::Final, "1", None, "answer");
    write(&archive, "r", "2026-12", &[answer]);
    assert_eq!(remove_speaker(&archive, "a").removal.months.len(), 1);
    assert_eq!(texts(&archive, "2026-12"), Vec::<String>::new());
}
