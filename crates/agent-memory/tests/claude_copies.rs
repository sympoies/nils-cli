//! Each way in which Claude Code copies or continues a session. The rows are
//! synthetic. Their shapes come from synthetic sessions of the stated versions.

use std::fs;

use agent_memory::transcript_import::{
    Harness, ImportOptions, Owner, Owners, Report, SkippedPrompts, Source, VersionRange, import,
};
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
    let mut rows = copied(version, parent, session, &own[0]["promptId"]);
    rows.extend(own);
    if version < V2_1_354 {
        for row in &mut rows {
            row.as_object_mut().unwrap().remove("turnPromptId");
        }
    }
    rows
}

/// The rows that a fork copies. `first` is the `promptId` of its first own turn.
fn copied(version: Version, parent: &[Value], session: &str, first: &Value) -> Vec<Value> {
    let mut rows = parent.to_vec();
    for row in &mut rows {
        let ran_by = row["sessionId"].take();
        row["sessionId"] = session.into();
        if version >= V2_1_250 && row["type"] == "user" {
            row["promptId"] = first.clone();
        }
        if version >= V2_1_330 && row["type"] == "assistant" && row["requestSessionId"].is_null() {
            row["requestSessionId"] = ran_by;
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
    let (rows, report) = import_with(home, transcripts, |_| {});
    (rows, report.unattributed)
}

fn import_with(
    home: &TempDir,
    transcripts: &[(&str, &str, &[Value])],
    change: impl FnOnce(&mut ImportOptions),
) -> (Vec<(String, String)>, Report) {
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
    let roles = Some("[archive]\nroles = [\"builder\", \"worker\"]");
    let mut options = ImportOptions {
        config: ArchiveConfig::resolve(&|_| None, roles, archive.clone()),
        host: "host-a".into(),
        since: None,
        dry_run: false,
        notice: |_| None,
        owners,
        capture: "import",
        session: None,
        unchanged: Some(home.path().join("unchanged.json")),
        repeated_text: false,
        held_texts: Some(home.path().join("held-texts.json")),
    };
    change(&mut options);
    let report = import(&sources, &options).unwrap();
    let month = |role| archive.join(format!("{role}/2026-12.host-a.jsonl"));
    let stored = ["builder", "worker"].map(|role| fs::read_to_string(month(role)));
    let stored = stored.map(Result::unwrap_or_default).concat();
    let rows = stored.lines().map(|line| {
        let row: Row = serde_json::from_str(line).unwrap();
        let conversation = row.provider_session_id.unwrap();
        assert_eq!(row.session_id, format!("session-{conversation}"));
        (conversation, row.text)
    });
    (rows.collect(), report)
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

/// Since 2.1.336 a copied prompt has a mark, so two prompts of one turn are not
/// a copy.
#[test]
fn prompts_that_share_a_turn_are_not_a_copy() {
    let rows = [
        user("one", "main", "p1", "one".into()),
        user("two", "main", "p1", "two".into()),
        answer("main", "answer"),
    ];
    let rows = written_by("2.1.336", &rows);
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

fn written_by(version: &str, rows: &[Value]) -> Vec<Value> {
    let mut rows = rows.to_vec();
    rows.iter_mut()
        .for_each(|row| row["version"] = version.into());
    rows
}

/// `!` runs a shell command. Claude then answers.
fn shell_turn(session: &str, text: &str) -> Vec<Value> {
    let id = format!("p-{text}");
    let output = "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>";
    vec![
        user(
            &format!("{text} shell"),
            session,
            &id,
            "<bash-input>ls</bash-input>".into(),
        ),
        user(&format!("{text} output"), session, &id, output.into()),
        answer(session, &format!("{text} answer")),
    ]
}

/// A prompt with only an image. No row is stored for it.
fn image_turn(session: &str, text: &str) -> Vec<Value> {
    let mut rows = turn(session, text);
    rows[0]["message"]["content"] = json!([{"type":"image","source":{"type":"base64",
        "media_type":"image/png","data":"AA=="}}]);
    rows
}

/// Input that runs a turn, but is no prompt with a text and no slash command.
fn other_turns(session: &str, text: &str) -> [Vec<Value>; 3] {
    let mut notification = turn(session, text);
    notification[0]["message"]["content"] = "<task-notification>done</task-notification>".into();
    let image = image_turn(session, text);
    [shell_turn(session, text), notification, image]
}

/// Imports one transcript, as if the parent of a fork was deleted. Returns its
/// rows, and the skipped and the stored prompts of its version.
fn import_alone(rows: &[Value]) -> (Vec<(String, String)>, SkippedPrompts, usize) {
    let conversation = rows[0]["sessionId"].as_str().unwrap();
    let transcripts = [(conversation, "builder", rows)];
    let (rows, report) = import_with(&TempDir::new().unwrap(), &transcripts, |_| {});
    let counts = report.claude.into_values().next().unwrap_or_default();
    (rows, counts.skipped, counts.prompts)
}

/// The skipped prompts of all reasons.
fn total(skipped: SkippedPrompts) -> usize {
    let reasons = serde_json::to_value(skipped).unwrap();
    let counts = reasons.as_object().unwrap().values();
    counts.map(|count| count.as_u64().unwrap() as usize).sum()
}

const UNMARKED: [(Version, &str); 5] = [
    (V2_1_250, "2.1.250"),
    (V2_1_250, "2.1.310"),
    (V2_1_330, "2.1.330"),
    (V2_1_330, "2.1.333"),
    // A row that states no version.
    (V2_1_250, ""),
];

#[test]
fn a_copied_prompt_without_an_answer_is_not_stored() {
    let unanswered = |text: &str| prompt("parent", &format!("p-{text}"), text);
    let only = vec![unanswered("one"), unanswered("two")];
    let after_an_answer = [turn("parent", "zero"), only.clone()].concat();
    for ((version, number), parent) in UNMARKED
        .into_iter()
        .flat_map(|version| [(version, &only), (version, &after_an_answer)])
    {
        // The own prompt shares the `promptId` with the copied one, and nothing
        // tells them apart, so neither is stored.
        let own = [turn("fork", "own"), turn("fork", "next")].concat();
        let fork = written_by(number, &fork_with(version, parent, "fork", own));
        let (rows, skipped, prompts) = import_alone(&fork);
        let texts = [
            ("fork", "own answer"),
            ("fork", "next"),
            ("fork", "next answer"),
        ];
        assert_eq!(rows, stored(&texts), "{number}");
        assert_eq!(prompts, 1, "{number}");
        let copied = if parent == &only { 2 } else { 3 };
        assert_eq!(total(skipped), copied + 1, "{number}");
        if parent == &only {
            assert_eq!(skipped.shared_prompt_id, 3, "{number}");
        }

        let command = [command_turn("fork", "own")];
        for own in command.into_iter().chain(other_turns("fork", "own")) {
            let fork = written_by(number, &fork_with(version, parent, "fork", own));
            let (rows, skipped, prompts) = import_alone(&fork);
            assert_eq!(rows, stored(&[("fork", "own answer")]), "{number}");
            assert_eq!(prompts, 0, "{number}");
            assert!(skipped.shared_prompt_id > 0, "{number}");
        }
    }
}

#[test]
fn a_fork_that_starts_with_another_input_stores_only_its_own_turns() {
    let parent = [turn("parent", "one"), turn("parent", "two")].concat();
    for (version, number) in UNMARKED {
        for own in other_turns("fork", "own") {
            let own = [own, turn("fork", "next")].concat();
            let fork = written_by(number, &fork_with(version, &parent, "fork", own));
            let (rows, skipped, prompts) = import_alone(&fork);
            let texts = [
                ("fork", "own answer"),
                ("fork", "next"),
                ("fork", "next answer"),
            ];
            assert_eq!(rows, stored(&texts), "{number}");
            assert_eq!(prompts, 1, "{number}");
            let expected = match version {
                // The mark of the copied answers comes first.
                V2_1_330 => SkippedPrompts {
                    marked_copy: 2,
                    ..Default::default()
                },
                _ => SkippedPrompts {
                    answered_prompt_id: 1,
                    answered_prompt_id_other_input: 1,
                    ..Default::default()
                },
            };
            assert_eq!(skipped, expected, "{number}");
        }
    }
}

/// Nothing in such a transcript shows whether a fork copied its turns.
#[test]
fn turns_of_a_version_without_any_sign_are_not_stored() {
    let parent = [turn("parent", "one"), command_turn("parent", "two")].concat();
    for number in ["1.0.128", "2.0.50", "2.1.150", "2.1.200", "2.1.249"] {
        let old = written_by(number, &fork(V2_1_150, &parent, "fork", "own"));
        let (rows, skipped, prompts) = import_alone(&old);
        assert_eq!((rows, prompts), (stored(&[]), 0), "{number}");
        assert_eq!(skipped.old_version, 2, "{number}");

        // The turns that a later version added are its own.
        let resumed = [old, written_by("2.1.354", &turn("fork", "resumed"))].concat();
        let (rows, skipped, prompts) = import_alone(&resumed);
        let own = [("fork", "resumed"), ("fork", "resumed answer")];
        assert_eq!((rows, prompts), (stored(&own), 1), "{number}");
        assert_eq!(skipped.old_version, 2, "{number}");
    }
}

/// No rule may drop a turn of a session that is not a fork.
#[test]
fn a_session_of_a_version_with_signs_keeps_all_its_turns() {
    let interrupted = |id: &str| {
        let marker = "[Request interrupted by user]";
        user(&format!("stop {id}"), "main", id, marker.into())
    };
    let mut notification = turn("main", "job");
    notification[0]["message"]["content"] = "<task-notification>done</task-notification>".into();
    // The result of a tool is not an input, also if it comes with an image.
    let screenshot = json!([{"type":"tool_result","content":[{"type":"image"}]},
        {"type":"image"}]);
    let main = [
        turn("main", "one"),
        vec![interrupted("p-one")],
        vec![prompt("main", "p-two", "two"), interrupted("p-two")],
        shell_turn("main", "shell"),
        command_turn("main", "hello"),
        notification,
        queued_turn("main", "tool"),
        image_turn("main", "image"),
        vec![user("shot", "main", "p-image", screenshot)],
        turn("main", "last"),
    ]
    .concat();
    let own = [
        "one",
        "one answer",
        "two",
        "shell answer",
        "hello answer",
        "job answer",
        "tool",
        "tool queued",
        "tool answer",
        "image answer",
        "last",
        "last answer",
    ];
    for number in ["2.1.250", "2.1.310", "2.1.330", "2.1.336", "2.1.354", ""] {
        let (rows, skipped, prompts) = import_alone(&written_by(number, &main));
        assert_eq!(rows, stored(&own.map(|text| ("main", text))), "{number}");
        assert_eq!(skipped, SkippedPrompts::default(), "{number}");
        assert_eq!(prompts, 5, "{number}");
    }
}

#[test]
fn the_report_counts_the_transcripts_of_each_version() {
    let old = written_by("2.1.200", &turn("old", "a"));
    let middle = written_by("2.1.310", &turn("middle", "b"));
    let marked = written_by("2.1.333", &turn("marked", "c"));
    let new = written_by("2.1.354", &[turn("new", "d"), turn("new", "e")].concat());
    let other = written_by("2.1.354", &turn("other", "f"));
    let transcripts = [
        ("old", "builder", &old[..]),
        ("middle", "builder", &middle),
        ("marked", "worker", &marked),
        ("new", "builder", &new),
        ("other", "other", &other),
    ];
    let dry = |options: &mut ImportOptions| options.dry_run = true;
    let (rows, report) = import_with(&TempDir::new().unwrap(), &transcripts, dry);
    assert_eq!(rows, stored(&[]));
    let counts = report.claude.iter().map(|(range, counts)| {
        assert_eq!(counts.transcripts, 1);
        (range.label(), counts.prompts, counts.skipped.old_version)
    });
    assert_eq!(
        counts.collect::<Vec<_>>(),
        [
            ("before 2.1.250", 0, 1),
            ("2.1.250 to 2.1.329", 1, 0),
            ("2.1.330 to 2.1.335", 1, 0),
            ("2.1.336 and later", 2, 0),
        ]
    );
    assert!(!report.claude.contains_key(&VersionRange::Unknown));
}

/// The rows of one text, with other ids than those of the origin.
fn repeated(session: &str, text: &str, time: &str) -> Vec<Value> {
    let mut rows = turn(session, text);
    for row in &mut rows {
        row["uuid"] = format!("{session} {}", row["uuid"]).into();
        row["timestamp"] = time.into();
        row["version"] = "2.1.354".into();
    }
    rows
}

const EARLY: &str = "2026-12-05T10:00:00.000Z";
const LATE: &str = "2026-12-06T10:00:00.000Z";

#[test]
fn a_text_of_two_roles_is_held_back() {
    let one = [repeated("one", "same", EARLY), repeated("one", "a", EARLY)].concat();
    let again = |time| [repeated("two", "same", time), repeated("two", "b", time)].concat();
    let own = [("one", "a"), ("one", "a answer")];
    let own_too = [("two", "b"), ("two", "b answer")];
    let held = [&own[..], &own_too].concat();
    let allow = |options: &mut ImportOptions| options.repeated_text = true;
    let run = |two: &[Value], role: &str, change: &dyn Fn(&mut ImportOptions)| {
        let transcripts = [("one", "builder", &one[..]), ("two", role, two)];
        let (rows, report) = import_with(&TempDir::new().unwrap(), &transcripts, change);
        let counts = (report.same_text_same_time, report.same_text_other_time);
        let claude = report.claude[&VersionRange::From2_1_336];
        let skipped = claude.skipped;
        // Half of the held rows are prompts.
        assert_eq!(skipped.same_text_same_time * 2, counts.0);
        assert_eq!(skipped.same_text_other_time * 2, counts.1);
        (rows, counts)
    };
    assert_eq!(
        run(&again(EARLY), "worker", &|_| {}),
        (stored(&held), (4, 0))
    );
    assert_eq!(
        run(&again(EARLY), "worker", &allow),
        (stored(&held), (4, 0))
    );
    assert_eq!(
        run(&again(LATE), "worker", &|_| {}),
        (stored(&held), (0, 4))
    );
    let (rows, counts) = run(&again(LATE), "worker", &allow);
    assert_eq!((rows.len(), counts), (8, (0, 0)));

    // One role can say the same thing in two conversations.
    let (rows, counts) = run(&again(EARLY), "builder", &|_| {});
    assert_eq!((rows.len(), counts), (8, (0, 0)));

    // The other role is not archived. The same time still shows a copy.
    assert_eq!(run(&again(EARLY), "other", &|_| {}), (stored(&own), (2, 0)));
    let (rows, counts) = run(&again(LATE), "other", &|_| {});
    assert_eq!((rows.len(), counts), (4, (0, 0)));
}

#[test]
fn a_text_stays_held_back_when_only_one_transcript_changed() {
    let home = TempDir::new().unwrap();
    let one = repeated("one", "same", EARLY);
    let mut two = repeated("two", "same", LATE);
    let run = |two: &[Value]| {
        let transcripts = [("one", "builder", &one[..]), ("two", "worker", two)];
        import_with(&home, &transcripts, |_| {}).0
    };
    assert_eq!(run(&two), stored(&[]));
    two.extend(repeated("two", "b", LATE));
    assert_eq!(run(&two), stored(&[("two", "b"), ("two", "b answer")]));
}

/// The rows of an older version in a session that a later version forks.
fn unmarked(number: &str, rows: &[Value]) -> Vec<Value> {
    let mut rows = written_by(number, rows);
    for row in &mut rows {
        row.as_object_mut().unwrap().remove("turnPromptId");
    }
    rows
}

/// Claude adds this answer when it continues after a prompt without one.
fn no_response(session: &str) -> Value {
    answer(session, "No response requested.")
}

/// The version of the copied prompt decides whether it can have a mark, not
/// that of the fork.
#[test]
fn a_later_version_does_not_store_the_prompts_of_an_unmarked_parent() {
    let open = |text: &str| prompt("parent", &format!("p-{text}"), text);
    let parents = [
        (2, [turn("parent", "one"), turn("parent", "two")].concat()),
        (2, [turn("parent", "one"), vec![open("two")]].concat()),
        (1, vec![open("one")]),
    ];
    for (_, number) in UNMARKED {
        for (count, parent) in &parents {
            let parent = unmarked(number, parent);
            for fork_number in ["2.1.336", "2.1.354"] {
                let own = [
                    turn("fork", "own"),
                    command_turn("fork", "own"),
                    shell_turn("fork", "own"),
                ];
                let own = own.into_iter().chain(other_turns("fork", "own"));
                for (index, own) in own.enumerate() {
                    for mut continued in [vec![], vec![no_response("fork")]] {
                        let first = own[0]["promptId"].clone();
                        let mut fork = copied(V2_1_354, &parent, "fork", &first);
                        continued.extend(own.clone());
                        continued.extend(turn("fork", "next"));
                        fork.extend(written_by(fork_number, &continued));
                        let (rows, skipped, prompts) = import_alone(&fork);
                        let mut texts = vec![
                            ("fork", "own answer"),
                            ("fork", "next"),
                            ("fork", "next answer"),
                        ];
                        if index == 0 {
                            // The mark shows that this prompt is an own one.
                            texts.insert(0, ("fork", "own"));
                        }
                        let case = format!("{number} to {fork_number}, {count}, {index}");
                        assert_eq!(rows, stored(&texts), "{case}");
                        assert_eq!(prompts, texts.len() - 2, "{case}");
                        assert_eq!(total(skipped), *count, "{case}");
                    }
                }
            }
        }
    }
}

/// `session_id` is the process that ran the turn. A copy keeps that of the
/// origin.
fn ran_by(process: &str, rows: &[Value]) -> Vec<Value> {
    let mut rows = rows.to_vec();
    for row in rows.iter_mut().filter(|row| row["type"] == "assistant") {
        row["session_id"] = process.into();
    }
    rows
}

/// A command that Claude Code runs itself, such as `/model`. It writes no input.
fn local_command(session: &str, text: &str) -> Vec<Value> {
    let part = |part: &str, content: &str| {
        let mut row = row("system", &format!("{text} {part}"), session);
        row["subtype"] = "local_command".into();
        row["content"] = content.into();
        row
    };
    vec![
        part("name", "<command-name>/model</command-name>"),
        part(
            "output",
            "<local-command-stdout>done</local-command-stdout>",
        ),
    ]
}

/// The same, with a row for the model, such as `/context` or `/rename`.
fn local_command_with_a_note(session: &str, id: &str, text: &str) -> Vec<Value> {
    let mut note = user(
        &format!("{text} note"),
        session,
        id,
        "## Context Usage".into(),
    );
    note["isMeta"] = true.into();
    [local_command(session, text), vec![note]].concat()
}

/// A prompt that Claude Code sends itself at a planned time.
fn scheduled_turn(session: &str, id: &str, text: &str) -> Vec<Value> {
    let mut fire = row("system", &format!("{text} fire"), session);
    fire["subtype"] = "scheduled_task_fire".into();
    let mut rows = turn(session, text);
    rows[0]["promptId"] = id.into();
    rows[0]["turnPromptId"] = id.into();
    rows[0]["isMeta"] = true.into();
    rows.insert(0, fire);
    rows
}

/// The parents of forks that do not start with an input, and their prompts.
fn parents_with_a_process() -> [(usize, Vec<Value>); 3] {
    let open = vec![prompt("parent", "p-open", "open")];
    let two = [turn("parent", "one"), turn("parent", "two")].concat();
    let parents = [
        (1, turn("parent", "one")),
        (2, two.clone()),
        (3, [two, open].concat()),
    ];
    parents.map(|(count, rows)| (count, ran_by("parent", &rows)))
}

#[test]
fn a_fork_that_starts_with_a_local_command_stores_only_its_own_turns() {
    let next = ran_by("fork", &turn("fork", "next"));
    for (version, number) in UNMARKED {
        for (count, parent) in parents_with_a_process() {
            let parent = unmarked(number, &parent);
            let starts = [
                local_command("fork", "own"),
                local_command_with_a_note("fork", "p-fork", "own"),
            ];
            for start in &starts {
                for own in [start.clone(), [start.clone(), next.clone()].concat()] {
                    let copies = copied(version, &parent, "fork", &"p-fork".into());
                    let same = [copies, unmarked(number, &own)].concat();
                    let copies = copied(V2_1_354, &parent, "fork", &"p-fork".into());
                    let later = [vec![no_response("fork")], own.clone()].concat();
                    let later = [copies, written_by("2.1.354", &later)].concat();
                    for fork in [same, later] {
                        let (rows, skipped, prompts) = import_alone(&fork);
                        let with_next = own.len() > start.len();
                        let texts = [("fork", "next"), ("fork", "next answer")];
                        let texts = if with_next { &texts[..] } else { &[] };
                        assert_eq!(rows, stored(texts), "{number} {count}");
                        assert_eq!(prompts, usize::from(with_next), "{number} {count}");
                        assert_eq!(total(skipped), count, "{number} {count}");
                    }
                }
            }
        }
    }
}

/// 2.1.354 copies the prompts without a `promptId` when it runs a scheduled
/// prompt first. 2.1.300 writes that of the scheduled prompt.
#[test]
fn a_fork_that_starts_with_a_scheduled_prompt_stores_only_its_own_turns() {
    let own = [
        scheduled_turn("fork", "p-fork", "own"),
        turn("fork", "next"),
    ];
    let own = ran_by("fork", &own.concat());
    for (version, number) in [(V2_1_250, "2.1.300"), (V2_1_354, "2.1.354")] {
        for (count, parent) in parents_with_a_process() {
            let id = if version == V2_1_354 {
                Value::Null
            } else {
                "p-fork".into()
            };
            let copies = copied(version, &unmarked("2.1.300", &parent), "fork", &id);
            let mut own = own.clone();
            if version == V2_1_250 {
                own = unmarked(number, &own);
            }
            let fork = [copies, written_by(number, &own)].concat();
            let (rows, skipped, prompts) = import_alone(&fork);
            let texts = [
                ("fork", "own answer"),
                ("fork", "next"),
                ("fork", "next answer"),
            ];
            assert_eq!(rows, stored(&texts), "{number} {count}");
            assert_eq!((prompts, total(skipped)), (1, count), "{number} {count}");
        }
    }
}

/// Such a row is no sign of a fork when the same process ran the turns around it.
#[test]
fn a_local_command_does_not_hide_the_turns_of_a_normal_session() {
    let clear = |id: &str| {
        let text = "<command-name>/clear</command-name>";
        let mut row = user("clear", "main", id, text.into());
        if id.is_empty() {
            row.as_object_mut().unwrap().remove("promptId");
        }
        vec![row]
    };
    let one = turn("main", "one");
    let two = turn("main", "two");
    let own = [
        ("main", "one"),
        ("main", "one answer"),
        ("main", "two"),
        ("main", "two answer"),
    ];
    let actions = [
        local_command("main", "a"),
        local_command_with_a_note("main", "p-a", "a"),
        scheduled_turn("main", "p-a", "a")[..2].to_vec(),
    ];
    for number in ["2.1.250", "2.1.330", "2.1.354"] {
        for action in &actions {
            // After `/clear` the process still has the id of the session before.
            for (start, process) in [
                (vec![], "main"),
                (clear(""), "before"),
                (clear("p-clear"), "before"),
            ] {
                let whole = [&start[..], &one, action, &two, action].concat();
                let ended = [&start[..], &one, action].concat();
                for (session, own) in [(whole, &own[..]), (ended, &own[..2])] {
                    let mut session = ran_by(process, &written_by(number, &session));
                    if number != "2.1.354" {
                        session = unmarked(number, &session);
                    }
                    let (rows, skipped, prompts) = import_alone(&session);
                    assert_eq!(rows, stored(own), "{number} {process}");
                    assert_eq!(skipped, SkippedPrompts::default(), "{number} {process}");
                    assert_eq!(prompts, own.len() / 2, "{number} {process}");
                }
            }
            // `/resume` continues the session in the process of another one.
            let resumed = [action.clone(), two.clone()].concat();
            let session = [ran_by("main", &one), ran_by("other", &resumed)].concat();
            let (rows, skipped, _) = import_alone(&unmarked(number, &session));
            assert_eq!(rows, stored(&own), "{number}");
            assert_eq!(skipped, SkippedPrompts::default(), "{number}");
        }
    }
}

/// `claude -p` writes no `session_id`, so this can be a fork too.
#[test]
fn a_prompt_before_a_local_command_is_held_back_when_no_process_is_known() {
    let later = [local_command("main", "a"), turn("main", "two")].concat();
    let session = [turn("main", "one"), ran_by("main", &later)].concat();
    let (rows, skipped, prompts) = import_alone(&unmarked("2.1.300", &session));
    assert_eq!(rows, stored(&[("main", "two"), ("main", "two answer")]));
    assert_eq!((prompts, skipped.before_first_action), (1, 1));
}

/// The rows of such a parent are not stored, but they still show a copy.
#[test]
fn the_turns_of_an_old_parent_protect_a_fork_without_any_sign() {
    let parent = written_by("2.1.200", &queued_turn("parent", "one"));
    let mut same_rows = written_by("2.1.250", &queued_turn("fork", "one"));
    same_rows.extend(written_by("2.1.250", &turn("fork", "own")));
    let mut other_ids = same_rows.clone();
    for row in &mut other_ids {
        row["uuid"] = format!("other {}", row["uuid"]).into();
    }
    let own = stored(&[("fork", "own"), ("fork", "own answer")]);
    let run = |role: &str, fork: &[Value]| {
        // The own turn has another time than the copied one.
        let mut fork = fork.to_vec();
        for row in fork.iter_mut().rev().take(2) {
            row["timestamp"] = LATE.into();
        }
        let transcripts = [("parent", role, &parent[..]), ("fork", "worker", &fork)];
        let (rows, report) = import_with(&TempDir::new().unwrap(), &transcripts, |_| {});
        let counts = report.claude[&VersionRange::From2_1_250];
        assert_eq!((rows, counts.prompts), (own.clone(), 1), "{role}");
        (report.same_text_same_time, counts.skipped)
    };
    for role in ["builder", "worker", "other"] {
        let expected = SkippedPrompts {
            in_two_transcripts: 2,
            ..Default::default()
        };
        assert_eq!(run(role, &same_rows), (0, expected), "{role}");
    }
    for role in ["builder", "other"] {
        let expected = SkippedPrompts {
            same_text_same_time: 2,
            ..Default::default()
        };
        assert_eq!(run(role, &other_ids), (3, expected), "{role}");
    }
}
