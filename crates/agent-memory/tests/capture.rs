//! Hook and notify capture through the writer (acceptance 2 to 6).

mod common;

use std::fs;
use std::path::Path;

use agent_memory::capture::{claude_hook, codex_hook, codex_notify};
use agent_memory::{Archive, Outcome};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use common::{config, ctx, payload, rows_in, ts_ms};

const T0: &str = "2026-12-14T03:04:05.678Z";
const T1: &str = "2026-12-14T03:04:09.012Z";

fn expected_id(name: &str) -> String {
    let expected: Value = serde_json::from_str(
        &fs::read_to_string(common::fixtures().join("expected-keys.json")).unwrap(),
    )
    .unwrap();
    expected["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == name)
        .unwrap_or_else(|| panic!("case {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn run_claude(archive: &Archive, event: &str, name: &str, at: &str) -> Vec<Outcome> {
    claude_hook(&ctx(), event, &payload(name), ts_ms(at))
        .into_iter()
        .map(|row| archive.append(row))
        .collect()
}

#[test]
fn claude_prompt_then_stop_writes_one_human_and_one_final_and_replay_adds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let archive = Archive::new(config(&dir.path().join("archive")));
    run_claude(
        &archive,
        "UserPromptSubmit",
        "claude-user-prompt-submit",
        T0,
    );
    run_claude(&archive, "Stop", "claude-stop", T1);
    let rows = rows_in(&dir.path().join("archive"));
    assert_eq!(rows.len(), 2);
    let human = rows.iter().find(|r| r["cls"] == "human").unwrap();
    let last = rows.iter().find(|r| r["cls"] == "final").unwrap();
    assert_eq!(human["turn_id"], last["turn_id"]);
    assert_eq!(human["turn_id"], "prompt-0001");
    assert_eq!(last["model"], "example-model");
    assert_eq!(last["effort"], "high");
    assert_eq!(last["harness"], "claude");
    assert_eq!(last["stop_reason"], "end_turn");
    assert_eq!(last["account"], "acct-example");
    assert_eq!(human["id"], expected_id("claude-human"));
    assert_eq!(last["id"], expected_id("claude-final"));
    assert_eq!(human["ts"], T0);
    assert_eq!(last["ts"], T1);

    let replay = run_claude(
        &archive,
        "UserPromptSubmit",
        "claude-user-prompt-submit",
        T0,
    );
    let replay_stop = run_claude(&archive, "Stop", "claude-stop", T1);
    assert_eq!(replay, vec![Outcome::Duplicate]);
    assert_eq!(replay_stop, vec![Outcome::Duplicate]);
    assert_eq!(rows_in(&dir.path().join("archive")).len(), 2);
}

#[test]
fn claude_interrupt_writes_a_cancelled_final_with_no_invented_text() {
    let rows = claude_hook(
        &ctx(),
        "Interrupt",
        &payload("claude-interrupt"),
        ts_ms("2026-12-14T03:10:00.000Z"),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].stop_reason.as_deref(), Some("cancelled"));
    assert_eq!(rows[0].text, "");
    assert_eq!(rows[0].turn_id, "prompt-0002");
}

#[test]
fn a_subagent_hook_writes_nothing() {
    let mut subagent = payload("claude-stop");
    subagent["agent_id"] = json!("sub-1");
    assert!(claude_hook(&ctx(), "Stop", &subagent, ts_ms(T1)).is_empty());
}

#[test]
fn codex_stop_hook_and_notify_for_one_turn_leave_one_final_and_notify_alone_writes_it() {
    let dir = tempfile::tempdir().unwrap();
    let archive = Archive::new(config(&dir.path().join("archive")));
    for row in codex_hook(
        &ctx(),
        "UserPromptSubmit",
        &payload("codex-user-prompt-submit"),
        ts_ms(T0),
    ) {
        archive.append(row);
    }
    for row in codex_hook(&ctx(), "Stop", &payload("codex-stop"), ts_ms(T1)) {
        archive.append(row);
    }
    let notified: Vec<Outcome> = codex_notify(&ctx(), &payload("codex-notify"), ts_ms(T1))
        .into_iter()
        .map(|row| archive.append(row))
        .collect();
    assert_eq!(
        notified,
        vec![Outcome::Duplicate, Outcome::Written, Outcome::Duplicate],
        "first prompt and the final collapse; the added message is new"
    );
    let rows = rows_in(&dir.path().join("archive"));
    let finals: Vec<_> = rows.iter().filter(|r| r["cls"] == "final").collect();
    assert_eq!(finals.len(), 1);
    assert_eq!(finals[0]["id"], expected_id("codex-final"));
    assert_eq!(rows.iter().filter(|r| r["cls"] == "human").count(), 2);

    let alone = tempfile::tempdir().unwrap();
    let archive = Archive::new(config(&alone.path().join("archive")));
    for row in codex_notify(&ctx(), &payload("codex-notify"), ts_ms(T1)) {
        archive.append(row);
    }
    let rows = rows_in(&alone.path().join("archive"));
    assert_eq!(rows.iter().filter(|r| r["cls"] == "final").count(), 1);
    assert_eq!(rows.iter().filter(|r| r["cls"] == "human").count(), 2);
}

#[test]
fn the_row_text_is_only_the_last_assistant_message_never_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("transcript.jsonl");
    fs::write(
        &transcript,
        "{\"type\":\"thinking\",\"thinking\":\"private reasoning\"}\n{\"type\":\"tool_use\",\"name\":\"Read\"}\n",
    )
    .unwrap();
    let mut stop = payload("claude-stop");
    stop["transcript_path"] = json!(transcript.to_string_lossy());
    let archive = Archive::new(config(&dir.path().join("archive")));
    for row in claude_hook(&ctx(), "Stop", &stop, ts_ms(T1)) {
        archive.append(row);
    }
    let rows = rows_in(&dir.path().join("archive"));
    assert_eq!(rows[0]["text"], stop["last_assistant_message"]);
    let raw = fs::read_to_string(first_jsonl(&dir.path().join("archive"))).unwrap();
    assert!(!raw.contains("private reasoning") && !raw.contains("tool_use"));
}

fn first_jsonl(dir: &Path) -> std::path::PathBuf {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            return first_jsonl(&path);
        }
        if path.extension().is_some_and(|e| e == "jsonl") {
            return path;
        }
    }
    panic!("no jsonl under {}", dir.display());
}

#[test]
fn a_prompt_containing_a_secret_is_stored_redacted_and_the_raw_value_is_nowhere() {
    let dir = tempfile::tempdir().unwrap();
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    let mut prompt = payload("claude-user-prompt-submit");
    prompt["prompt"] = json!(format!("Use {secret} for the call"));
    let archive_dir = dir.path().join("archive");
    let archive = Archive::new(config(&archive_dir));
    for row in claude_hook(&ctx(), "UserPromptSubmit", &prompt, ts_ms(T0)) {
        archive.append(row);
    }
    let rows = rows_in(&archive_dir);
    assert!(rows[0]["redactions"].as_u64().unwrap() >= 1);
    assert!(!rows[0]["text"].as_str().unwrap().contains(&secret));
    assert_each_file_lacks(dir.path(), &secret);
}

fn assert_each_file_lacks(dir: &Path, needle: &str) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            assert_each_file_lacks(&path, needle);
        } else {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !String::from_utf8_lossy(&bytes).contains(needle),
                "{} holds the raw secret",
                path.display()
            );
        }
    }
}

#[test]
fn an_empty_prompt_or_answer_writes_no_row_except_an_interrupt() {
    let mut empty = payload("claude-stop");
    empty["last_assistant_message"] = json!("");
    assert!(claude_hook(&ctx(), "Stop", &empty, ts_ms(T1)).is_empty());
    let mut prompt = payload("claude-user-prompt-submit");
    prompt["prompt"] = json!("  \n");
    assert!(claude_hook(&ctx(), "UserPromptSubmit", &prompt, ts_ms(T0)).is_empty());
}
