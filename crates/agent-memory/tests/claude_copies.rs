//! Each way in which Claude Code copies or continues a session. The rows are
//! synthetic. Their shapes come from synthetic sessions of the stated versions.

use std::fs;

use agent_memory::transcript_import::{Harness, ImportOptions, Owner, Owners, Source, import};
use agent_memory::{ArchiveConfig, Row};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

/// How a version writes the rows that `claude --fork-session` copies.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Version {
    /// No mark, and the copied prompts keep their `promptId`.
    V2_1_150,
    /// No mark, but the copied prompts get the `promptId` of the first own turn.
    V2_1_250,
    /// `requestSessionId` in the copied answers.
    V2_1_330,
    /// Also `turnPromptId` in all prompts.
    V2_1_354,
}
use Version::*;

fn row(kind: &str, uuid: &str, session: &str) -> Value {
    json!({"type":kind,"uuid":uuid,"sessionId":session,"isSidechain":false,
        "timestamp":"2026-12-05T10:00:00.000Z"})
}

fn user(uuid: &str, session: &str, prompt: &str, content: Value) -> Value {
    let mut row = row("user", uuid, session);
    row["promptId"] = prompt.into();
    row["message"] = json!({"role":"user","content":content});
    row
}

/// The `uuid` of a prompt or answer is its text.
fn prompt(session: &str, id: &str, text: &str) -> Value {
    let mut row = user(text, session, id, text.into());
    row["turnPromptId"] = id.into();
    row
}

fn answer(session: &str, text: &str) -> Value {
    let mut row = row("assistant", text, session);
    row["message"] = json!({"role":"assistant","model":"claude-test-1","stop_reason":"end_turn",
        "content":[{"type":"text","text":text}]});
    row
}

fn turn(session: &str, text: &str) -> Vec<Value> {
    let answered = format!("{text} answer");
    vec![
        prompt(session, &format!("p-{text}"), text),
        answer(session, &answered),
    ]
}

/// A slash command, which runs a turn but is not a prompt that is stored.
fn command_turn(session: &str, text: &str) -> Vec<Value> {
    let id = format!("p-{text}");
    let mut command = prompt(session, &id, &format!("{text} command"));
    command["message"]["content"] =
        "<command-message>hello</command-message>\n<command-name>/hello</command-name>".into();
    let expansion = json!([{"type":"text","text":"Say hello."}]);
    let mut expansion = user(&format!("{text} expansion"), session, &id, expansion);
    expansion["isMeta"] = true.into();
    let answer = answer(session, &format!("{text} answer"));
    vec![command, expansion, answer]
}

/// A turn with a tool call, during which a second prompt was queued.
fn queued_turn(session: &str, text: &str) -> Vec<Value> {
    let id = format!("p-{text}");
    let mut call = answer(session, &format!("{text} call"));
    call["message"]["content"] = json!([{"type":"tool_use","name":"Bash","input":{}}]);
    let result = json!([{"type":"tool_result","content":"done"}]);
    let mut queued = row("attachment", &format!("{text} queued"), session);
    queued["attachment"] = json!({"type":"queued_command","commandMode":"prompt",
        "origin":{"kind":"human"},"prompt":format!("{text} queued")});
    vec![
        prompt(session, &id, text),
        call,
        user(&format!("{text} result"), session, &id, result),
        queued,
        answer(session, &format!("{text} answer")),
    ]
}

/// `claude --resume <parent> --fork-session` with a first prompt.
fn fork(version: Version, parent: &[Value], session: &str, text: &str) -> Vec<Value> {
    fork_with(version, parent, session, turn(session, text))
}

fn fork_with(version: Version, parent: &[Value], session: &str, own: Vec<Value>) -> Vec<Value> {
    let mut rows = parent.to_vec();
    for row in &mut rows {
        let ran_by = row["sessionId"].take();
        row["sessionId"] = session.into();
        if version >= V2_1_250 && row["type"] == "user" {
            row["promptId"] = own[0]["promptId"].clone();
        }
        if version >= V2_1_330 && row["type"] == "assistant" && row["requestSessionId"].is_null() {
            row["requestSessionId"] = ran_by;
        }
    }
    rows.extend(own);
    if version < V2_1_354 {
        for row in &mut rows {
            row.as_object_mut().unwrap().remove("turnPromptId");
        }
    }
    rows
}

/// `/branch`, which also marks the copied rows.
fn branch(parent: &[Value], session: &str, text: &str) -> Vec<Value> {
    let own = turn(session, text);
    let mut rows = parent.to_vec();
    for row in &mut rows {
        let ran_by = row["sessionId"].take();
        row["forkedFrom"] = json!({"sessionId":ran_by,"messageUuid":row["uuid"]});
        row["sessionId"] = session.into();
        if row["type"] == "assistant" && row["requestSessionId"].is_null() {
            row["requestSessionId"] = ran_by;
        }
    }
    rows.extend(own);
    rows
}

/// Imports each transcript, whose owner has the given role. Returns the
/// conversation and text of the stored rows, and the unattributed count.
fn import_all(transcripts: &[(&str, &str, &[Value])]) -> (Vec<(String, String)>, usize) {
    import_changed(&TempDir::new().unwrap(), transcripts)
}

/// The same, but skips what has not changed since the last run in `home`.
fn import_changed(
    home: &TempDir,
    transcripts: &[(&str, &str, &[Value])],
) -> (Vec<(String, String)>, usize) {
    let dir = home.path().join("transcripts");
    let archive = home.path().join("archive");
    fs::create_dir_all(&dir).unwrap();
    let mut owners = Owners::default();
    let mut sources = Vec::new();
    for (conversation, role, rows) in transcripts {
        let file = dir.join(format!("{conversation}.jsonl"));
        let lines: Vec<_> = rows.iter().map(Value::to_string).collect();
        let text = lines.join("\n");
        // A transcript with the same content keeps its time.
        if fs::read_to_string(&file).ok().as_deref() != Some(&text) {
            fs::write(&file, text).unwrap();
        }
        let owner = Owner {
            role: role.to_string(),
            session_id: format!("session-{conversation}"),
            host: "host-a".into(),
            ..Default::default()
        };
        owners.claim(Harness::Claude, conversation, &owner);
        sources.push(Source {
            harness: Harness::Claude,
            owner: Some(owner),
            conversation: conversation.to_string(),
            files: vec![file],
        });
    }
    let roles = Some("[archive]\nroles = [\"builder\"]");
    let options = ImportOptions {
        config: ArchiveConfig::resolve(&|_| None, roles, archive.clone()),
        host: "host-a".into(),
        since: None,
        dry_run: false,
        notice: |_| None,
        owners,
        capture: "import",
        session: None,
        unchanged: Some(home.path().join("unchanged.json")),
    };
    let report = import(&sources, &options).unwrap();
    let month = archive.join("builder/2026-12.host-a.jsonl");
    let stored = fs::read_to_string(month).unwrap_or_default();
    let rows = stored.lines().map(|line| {
        let row: Row = serde_json::from_str(line).unwrap();
        let conversation = row.provider_session_id.unwrap();
        assert_eq!(row.session_id, format!("session-{conversation}"));
        (conversation, row.text)
    });
    (rows.collect(), report.unattributed)
}

fn stored(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |(conversation, text): &(&str, &str)| (conversation.to_string(), text.to_string());
    rows.iter().map(own).collect()
}

const MARKED: [Version; 3] = [V2_1_250, V2_1_330, V2_1_354];

#[test]
fn a_fork_stores_only_its_own_turns() {
    let parent = [turn("parent", "one"), queued_turn("parent", "two")].concat();
    for version in MARKED {
        let mut fork = fork(version, &parent, "fork", "three");
        fork.extend(turn("fork", "four"));
        let (rows, unattributed) =
            import_all(&[("parent", "builder", &parent), ("fork", "builder", &fork)]);
        assert_eq!(
            rows,
            stored(&[
                ("parent", "one"),
                ("parent", "one answer"),
                ("parent", "two"),
                ("parent", "two queued"),
                ("parent", "two answer"),
                ("fork", "three"),
                ("fork", "three answer"),
                ("fork", "four"),
                ("fork", "four answer"),
            ]),
            "{version:?}"
        );
        assert_eq!(unattributed, 3, "{version:?}");
    }
}

#[test]
fn a_fork_of_a_fork_stores_only_its_own_turns() {
    let parent = turn("parent", "one");
    for version in MARKED {
        let first = fork(version, &parent, "first", "two");
        let second = fork(version, &first, "second", "three");
        let (rows, unattributed) = import_all(&[
            ("parent", "builder", &parent),
            ("first", "builder", &first),
            ("second", "builder", &second),
        ]);
        assert_eq!(
            rows,
            stored(&[
                ("parent", "one"),
                ("parent", "one answer"),
                ("first", "two"),
                ("first", "two answer"),
                ("second", "three"),
                ("second", "three answer"),
            ]),
            "{version:?}"
        );
        assert_eq!(unattributed, 3, "{version:?}");
    }
}

#[test]
fn a_fork_that_starts_with_a_command_stores_only_its_own_turns() {
    let parent = turn("parent", "one");
    for version in MARKED {
        let own = command_turn("fork", "two");
        let mut fork = fork_with(version, &parent, "fork", own);
        fork.extend(turn("fork", "three"));
        let (rows, unattributed) =
            import_all(&[("parent", "builder", &parent), ("fork", "builder", &fork)]);
        assert_eq!(
            rows,
            stored(&[
                ("parent", "one"),
                ("parent", "one answer"),
                ("fork", "two answer"),
                ("fork", "three"),
                ("fork", "three answer"),
            ]),
            "{version:?}"
        );
        assert_eq!(unattributed, 1, "{version:?}");
    }
}

#[test]
fn a_fork_of_a_session_with_only_commands_stores_only_its_own_turns() {
    let parent = [command_turn("parent", "one"), command_turn("parent", "two")].concat();
    let typed = (turn("fork", "own"), vec!["own", "own answer"]);
    let command = (command_turn("fork", "own"), vec!["own answer"]);
    for version in MARKED {
        for (own, texts) in [&typed, &command] {
            let fork = fork_with(version, &parent, "fork", own.clone());
            let (rows, unattributed) =
                import_all(&[("parent", "builder", &parent), ("fork", "builder", &fork)]);
            let mut expected = stored(&[("parent", "one answer"), ("parent", "two answer")]);
            expected.extend(texts.iter().map(|text| ("fork".into(), text.to_string())));
            assert_eq!(rows, expected, "{version:?}");
            assert_eq!(unattributed, 2, "{version:?}");
        }
    }
}

#[test]
fn a_fork_does_not_store_the_turns_of_a_parent_that_is_not_listed() {
    let parent = queued_turn("parent", "one");
    for version in [V2_1_150, V2_1_250, V2_1_330, V2_1_354] {
        let fork = fork(version, &parent, "fork", "two");
        let (rows, unattributed) =
            import_all(&[("parent", "other", &parent), ("fork", "builder", &fork)]);
        let own = stored(&[("fork", "two"), ("fork", "two answer")]);
        assert_eq!(rows, own, "{version:?}");
        assert!(unattributed > 0, "{version:?}");
    }
}

/// Nothing shows which of the two transcripts is the copy, so the common rows
/// are counted for both and stored for none.
#[test]
fn a_copy_that_cannot_be_told_from_its_origin_is_counted_and_not_stored() {
    let mut parent = turn("parent", "one");
    let fork = fork(V2_1_150, &parent, "fork", "two");
    parent.extend(turn("parent", "three"));
    let (rows, unattributed) =
        import_all(&[("parent", "builder", &parent), ("fork", "builder", &fork)]);
    assert_eq!(
        rows,
        stored(&[
            ("parent", "three"),
            ("parent", "three answer"),
            ("fork", "two"),
            ("fork", "two answer"),
        ])
    );
    assert_eq!(unattributed, 4);
}

/// A later run reads only the transcripts that changed. It must still see that
/// the other transcript has the same rows.
#[test]
fn a_copy_without_a_mark_is_still_seen_when_only_one_transcript_changed() {
    let home = TempDir::new().unwrap();
    let mut parent = turn("parent", "one");
    let mut fork = fork(V2_1_150, &parent, "fork", "two");
    let own = [("fork", "two"), ("fork", "two answer")];
    let first = [
        ("parent", "builder", &parent[..]),
        ("fork", "builder", &fork),
    ];
    assert_eq!(import_changed(&home, &first), (stored(&own), 4));

    fork.extend(turn("fork", "three"));
    let own = [&own[..], &[("fork", "three"), ("fork", "three answer")]].concat();
    let second = [
        ("parent", "builder", &parent[..]),
        ("fork", "builder", &fork),
    ];
    assert_eq!(import_changed(&home, &second), (stored(&own), 4));

    parent.extend(turn("parent", "four"));
    let own = [&own[..], &[("parent", "four"), ("parent", "four answer")]].concat();
    let third = [
        ("parent", "builder", &parent[..]),
        ("fork", "builder", &fork),
    ];
    assert_eq!(import_changed(&home, &third), (stored(&own), 4));
}

#[test]
fn a_branch_stores_only_its_own_turns() {
    let parent = queued_turn("parent", "one");
    let first = fork(V2_1_354, &parent, "first", "two");
    let second = branch(&first, "second", "three");
    let (rows, unattributed) =
        import_all(&[("first", "builder", &first), ("second", "builder", &second)]);
    assert_eq!(
        rows,
        stored(&[
            ("first", "two"),
            ("first", "two answer"),
            ("second", "three"),
            ("second", "three answer"),
        ])
    );
    // Two prompts of the parent in each, and the turn of the first fork.
    assert_eq!(unattributed, 5);
}

/// `--resume`, `/compact` and `/clear` copy nothing.
#[test]
fn a_continued_session_keeps_all_its_turns() {
    let command = |session: &str, id: &str, text: &str| user(text, session, id, text.into());
    let mut summary = command("main", "p-compact", "This session is being continued");
    summary["isCompactSummary"] = true.into();
    summary["isVisibleInTranscriptOnly"] = true.into();
    let mut caveat = command("main", "p-compact", "<local-command-caveat>Caveat");
    caveat["isMeta"] = true.into();
    let main = [
        turn("main", "one"),
        turn("main", "resumed"),
        command_turn("main", "hello"),
        queued_turn("main", "tool"),
        vec![
            summary,
            caveat,
            command("main", "p-compact", "<command-name>/compact</command-name>"),
            command("main", "p-compact", "<local-command-stdout>Compacted"),
        ],
        turn("main", "compacted"),
    ]
    .concat();
    let mut clear = command("next", "", "<command-name>/clear</command-name>");
    clear.as_object_mut().unwrap().remove("promptId");
    let next = [vec![clear], turn("next", "cleared")].concat();
    let (rows, unattributed) =
        import_all(&[("main", "builder", &main), ("next", "builder", &next)]);
    assert_eq!(
        rows,
        stored(&[
            ("main", "one"),
            ("main", "one answer"),
            ("main", "resumed"),
            ("main", "resumed answer"),
            ("main", "hello answer"),
            ("main", "tool"),
            ("main", "tool queued"),
            ("main", "tool answer"),
            ("main", "compacted"),
            ("main", "compacted answer"),
            ("next", "cleared"),
            ("next", "cleared answer"),
        ])
    );
    assert_eq!(unattributed, 0);

    // A fork of the compacted session.
    let fork = fork(V2_1_354, &main, "fork", "own");
    let (rows, unattributed) = import_all(&[("fork", "builder", &fork)]);
    assert_eq!(rows, stored(&[("fork", "own"), ("fork", "own answer")]));
    // Five prompts and two commands.
    assert_eq!(unattributed, 7);
}

/// Two prompts with one `promptId` show a copy only if an answer is between them.
#[test]
fn prompts_that_share_a_turn_are_not_a_copy() {
    let rows = [
        user("one", "main", "p1", "one".into()),
        user("two", "main", "p1", "two".into()),
        answer("main", "answer"),
    ];
    let (rows, unattributed) = import_all(&[("main", "builder", &rows)]);
    let own = [("main", "one"), ("main", "two"), ("main", "answer")];
    assert_eq!((rows, unattributed), (stored(&own), 0));
}

/// The copy ends in its own file. A turn of the file before it is not a part.
#[test]
fn a_fork_keeps_the_rows_of_an_earlier_file() {
    let text = |rows: &[Value]| {
        let lines: Vec<_> = rows.iter().map(Value::to_string).collect();
        lines.join("\n")
    };
    let owner = Owner {
        role: "builder".into(),
        session_id: "session-fork".into(),
        host: "host-a".into(),
        ..Default::default()
    };
    let earlier = text(&turn("fork", "earlier"));
    for version in MARKED {
        let fork = text(&fork(version, &turn("parent", "one"), "fork", "two"));
        let files = [earlier.as_str(), fork.as_str()];
        let rows = agent_memory::transcript_import::parse(Harness::Claude, &files, &owner);
        let texts: Vec<_> = rows.iter().map(|row| row.text.as_str()).collect();
        let own = ["earlier", "earlier answer", "two", "two answer"];
        assert_eq!(texts, own, "{version:?}");
    }
}
