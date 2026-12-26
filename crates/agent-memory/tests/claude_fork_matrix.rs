//! Every combination of a parent session and a fork of it. Only the fork is
//! read, as if the parent was deleted, and no copied turn may be stored.
//!
//! The rows are synthetic. Their shapes come from synthetic sessions of real
//! Claude Code versions. Not covered, because no version writes it: a fork
//! without an own row. Claude then writes no file. A fork by an older version
//! than that of its parent is not covered either.

use agent_memory::transcript_import::{Harness, Owner, parse_counted};
use serde_json::{Value, json};

/// The patch number in 2.1. Versions from 2.1.334 write the same marks.
type Version = u32;
const VERSIONS: [Version; 5] = [250, 300, 330, 333, 354];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Prompt,
    /// A prompt that was interrupted before an answer.
    Open,
    Command,
    Shell,
    Image,
    Notification,
    Clear,
    /// `/model`
    Local,
    /// `/context` and `/rename`, which add a row for the model.
    LocalWithNote,
    Scheduled,
}
use Action::*;

const FIRST_ACTIONS: [Action; 9] = [
    Prompt,
    Open,
    Command,
    Shell,
    Image,
    Notification,
    Local,
    LocalWithNote,
    Scheduled,
];

/// Who runs a session, and what the process writes as its `session_id`.
#[derive(Clone, Copy)]
struct Run<'a> {
    session: &'a str,
    process: Option<&'a str>,
    version: Version,
}

impl Run<'_> {
    fn row(self, kind: &str, uuid: String) -> Value {
        json!({"type":kind,"uuid":uuid,"sessionId":self.session,
            "version":format!("2.1.{}", self.version),"timestamp":"2026-12-05T10:00:00.000Z"})
    }

    fn user(self, text: &str, id: &str, content: Value) -> Value {
        let mut row = self.row("user", format!("{text} {content}"));
        row["promptId"] = id.into();
        if self.version >= 334 && content != "<bash-input>ls</bash-input>" {
            row["turnPromptId"] = id.into();
        }
        row["message"] = json!({"role":"user","content":content});
        row
    }

    fn answer(self, text: &str) -> Value {
        let mut row = self.row("assistant", format!("{text} answer"));
        if let Some(process) = self.process {
            row["session_id"] = process.into();
        }
        row["message"] = json!({"role":"assistant","model":"claude-test-1",
            "stop_reason":"end_turn","content":[{"type":"text","text":format!("{text} answer")}]});
        row
    }

    fn act(self, action: Action, text: &str, id: &str) -> Vec<Value> {
        let user = |content: &str| self.user(text, id, content.into());
        let system = |subtype: &str| {
            let mut row = self.row("system", format!("{text} {subtype}"));
            row["subtype"] = subtype.into();
            row
        };
        let meta = |content: &str| {
            let mut row = user(content);
            row["isMeta"] = true.into();
            row
        };
        let image = json!([{"type":"image","source":{"type":"base64"}}]);
        let answer = self.answer(text);
        match action {
            Prompt => vec![user(text), answer],
            Open => vec![user(text)],
            Command => {
                let expansion = meta("Say hello.");
                vec![
                    user("<command-name>/hello</command-name>"),
                    expansion,
                    answer,
                ]
            }
            Shell => {
                let output = user("<bash-stdout>a</bash-stdout>");
                vec![user("<bash-input>ls</bash-input>"), output, answer]
            }
            Image => {
                let note = meta("[Image: source: a.png]");
                vec![self.user(text, id, image), note, answer]
            }
            Notification => vec![user("<task-notification>done</task-notification>"), answer],
            Clear => {
                let mut row = user("<command-name>/clear</command-name>");
                if self.version < 334 {
                    row.as_object_mut().unwrap().remove("promptId");
                }
                vec![row]
            }
            Local => vec![system("local_command")],
            LocalWithNote => vec![system("local_command"), meta("## Context Usage")],
            Scheduled => vec![system("scheduled_task_fire"), meta(text), answer],
        }
    }

    /// `claude --resume <parent> --fork-session`, and its first own action.
    fn fork(self, parent: &[Value], first: Action, text: &str) -> Vec<Value> {
        let id = format!("p-{text}");
        let mut rows = parent.to_vec();
        let open = parent.last().unwrap()["type"] == "user";
        for row in &mut rows {
            let origin = std::mem::replace(&mut row["sessionId"], self.session.into());
            if self.version == 250 {
                row["version"] = "2.1.250".into();
            }
            if row["type"] == "user" {
                row["promptId"] = id.as_str().into();
                if first == Scheduled && self.version >= 334 {
                    row.as_object_mut().unwrap().remove("promptId");
                }
            }
            let answer = row["type"] == "assistant";
            if answer && self.version >= 330 && row["requestSessionId"].is_null() {
                row["requestSessionId"] = origin;
            }
        }
        if open {
            let mut row = Run {
                process: None,
                ..self
            }
            .answer(&format!("{text} continued"));
            row["message"]["content"][0]["text"] = "No response requested.".into();
            rows.push(row);
        }
        rows.extend(self.act(first, text, &id));
        rows
    }
}

/// The lines of the file. Each row names the one before it. Claude does not
/// wait for the copies, so the first own answer or, before 2.1.334, a scheduled
/// prompt can stand before some of them.
fn file(rows: &[Value], early_answer: bool) -> String {
    let mut rows = rows.to_vec();
    let mut parent = Value::Null;
    for row in &mut rows {
        row["parentUuid"] = std::mem::replace(&mut parent, row["uuid"].clone());
    }
    let find = |rows: &[Value], uuid: &str| rows.iter().position(|row| row["uuid"] == uuid);
    if early_answer && let Some(answer) = find(&rows, "own first answer") {
        let answer = rows.remove(answer);
        rows.insert(1, answer);
    }
    let old = |row: &Value| row["version"].as_str() < Some("2.1.334");
    if let Some(prompt) = find(&rows, "own first \"own first\"")
        && rows[prompt]["isMeta"] == true
        && old(&rows[prompt])
    {
        let prompt = rows.remove(prompt);
        rows.insert(0, prompt);
    }
    let lines: Vec<_> = rows.iter().map(Value::to_string).collect();
    lines.join("\n")
}

#[test]
fn no_copied_turn_is_stored_for_any_fork() {
    let mut forks = 0;
    let mut wrong = Vec::new();
    for version in VERSIONS {
        for fork_version in VERSIONS.into_iter().filter(|fork| *fork >= version) {
            for begin in [None, Some(Prompt), Some(Clear), Some(Scheduled)] {
                for end in [None, Some(Prompt), Some(Open)] {
                    let process = match begin {
                        // `claude -p`
                        None => None,
                        Some(Clear) => Some("before"),
                        Some(_) => Some("parent"),
                    };
                    let run = Run {
                        session: "parent",
                        process,
                        version,
                    };
                    let mut parent = run.act(begin.unwrap_or(Prompt), "copied begin", "p-begin");
                    if let Some(end) = end {
                        parent.extend(run.act(end, "copied end", "p-end"));
                    } else if begin == Some(Clear) {
                        // Claude writes no transcript for only a `/clear`.
                        continue;
                    }
                    for middle in [None, Some(Prompt), Some(Local), Some(Scheduled)] {
                        let mut parent = parent.clone();
                        if let Some(middle) = middle {
                            let run = Run {
                                session: "middle",
                                process: Some("middle"),
                                version,
                            };
                            parent = run.fork(&parent, middle, "copied middle");
                            parent.extend(run.act(Prompt, "copied two", "p-two"));
                            parent.extend(run.act(Prompt, "copied three", "p-three"));
                        }
                        for first in FIRST_ACTIONS {
                            for next in [false, true] {
                                let run = Run {
                                    session: "fork",
                                    process: Some("fork"),
                                    version: fork_version,
                                };
                                let mut fork = run.fork(&parent, first, "own first");
                                if next {
                                    fork.extend(run.act(Prompt, "own next", "p-next"));
                                }
                                for early in [false, true] {
                                    forks += 1;
                                    if let Err(error) = check(&fork, first, next, early) {
                                        wrong.push(format!(
                                            "2.1.{version} to 2.1.{fork_version}, {begin:?}, \
                                             {end:?}, {middle:?}, {first:?}, next {next}, \
                                             early {early}: {error}"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let count = wrong.len();
    assert!(
        wrong.is_empty(),
        "{count} of {forks} forks:\n{}",
        wrong.join("\n")
    );
}

fn check(fork: &[Value], first: Action, next: bool, early: bool) -> Result<(), String> {
    let owner = Owner {
        role: "builder".into(),
        session_id: "session-fork".into(),
        host: "host-a".into(),
        ..Default::default()
    };
    let parsed = parse_counted(Harness::Claude, &[&file(fork, early)], &owner);
    let texts: Vec<_> = parsed.rows.iter().map(|row| row.text.as_str()).collect();
    if let Some(copy) = texts.iter().find(|text| !text.starts_with("own ")) {
        return Err(format!("stored {copy:?}"));
    }
    let mut own = Vec::new();
    if first == Prompt {
        own.push("own first");
    }
    if ![Open, Local, LocalWithNote].contains(&first) {
        own.push("own first answer");
    }
    if next {
        own.extend(["own next", "own next answer"]);
    }
    if let Some(missing) = own.iter().find(|text| !texts.contains(text)) {
        return Err(format!("lost {missing:?}"));
    }
    let is_copy = |row: &&Value| {
        let text = row["message"]["content"].as_str().unwrap_or_default();
        text.starts_with("copied ") && row["isMeta"].is_null()
    };
    let copies = fork.iter().filter(is_copy).count();
    if parsed.unattributed < copies {
        return Err(format!(
            "{} of {copies} copies counted",
            parsed.unattributed
        ));
    }
    Ok(())
}
