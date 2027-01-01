//! Each way in which Claude Code copies or continues a session. The rows are
//! synthetic. Their shapes come from synthetic sessions of the stated versions.

use std::fs;

use agent_memory::transcript_import::{
    Harness, ImportOptions, Owner, Owners, Report, SkippedPrompts, Source, VersionRange, import,
    parse,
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

/// The `uuid` of a prompt or answer is its text. A copied row keeps `session_id`
/// and `turnPromptId`.
fn prompt(session: &str, id: &str, text: &str) -> Value {
    let mut row = user(text, session, id, text.into());
    row["turnPromptId"] = id.into();
    row
}

fn answer(session: &str, text: &str) -> Value {
    let mut row = row("assistant", text, session);
    row["session_id"] = session.into();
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
        batch: None,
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
    let mut parent = [turn("parent", "zero"), turn("parent", "one")].concat();
    // The fork holds the first turn back, because no row proves it.
    let fork = fork(V2_1_150, &parent, "fork", "two");
    parent.extend(turn("parent", "three"));
    let (rows, unattributed) =
        import_all(&[("parent", "builder", &parent), ("fork", "builder", &fork)]);
    assert_eq!(
        rows,
        stored(&[
            ("parent", "zero"),
            ("parent", "zero answer"),
            ("parent", "three"),
            ("parent", "three answer"),
            ("fork", "two"),
            ("fork", "two answer"),
        ])
    );
    assert_eq!(unattributed, 5);
}

/// A later run reads only the transcripts that changed. It must still see that
/// the other transcript has the same rows.
#[test]
fn a_copy_without_a_mark_is_still_seen_when_only_one_transcript_changed() {
    let home = TempDir::new().unwrap();
    let mut parent = [turn("parent", "zero"), turn("parent", "one")].concat();
    let mut fork = fork(V2_1_150, &parent, "fork", "two");
    let own = [
        ("parent", "zero"),
        ("parent", "zero answer"),
        ("fork", "two"),
        ("fork", "two answer"),
    ];
    let first = [
        ("parent", "builder", &parent[..]),
        ("fork", "builder", &fork),
    ];
    assert_eq!(import_changed(&home, &first), (stored(&own), 5));

    fork.extend(turn("fork", "three"));
    let own = [&own[..], &[("fork", "three"), ("fork", "three answer")]].concat();
    let second = [
        ("parent", "builder", &parent[..]),
        ("fork", "builder", &fork),
    ];
    assert_eq!(import_changed(&home, &second), (stored(&own), 5));

    parent.extend(turn("parent", "four"));
    let own = [&own[..], &[("parent", "four"), ("parent", "four answer")]].concat();
    let third = [
        ("parent", "builder", &parent[..]),
        ("fork", "builder", &fork),
    ];
    assert_eq!(import_changed(&home, &third), (stored(&own), 5));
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

/// Each prompt states that it is an own one.
#[test]
fn prompts_that_share_a_turn_are_not_a_copy() {
    let rows = [
        prompt("main", "p1", "one"),
        prompt("main", "p1", "two"),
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

/// The stored file of each role.
fn archived(home: &TempDir) -> [Option<String>; 2] {
    ["builder", "worker"].map(|role| {
        let path = home
            .path()
            .join(format!("archive/{role}/2026-12.host-a.jsonl"));
        path.try_exists()
            .unwrap()
            .then(|| fs::read_to_string(path).unwrap())
    })
}

/// Imports `lines` under owner `b` in both capture modes, from an empty
/// archive, then replays the same import. Only the stated rows are stored,
/// and the replay writes nothing and changes no stored bytes.
fn check_session_link(capture: &'static str, lines: &[Value], expected: &[(&str, &str)]) {
    let home = TempDir::new().unwrap();
    let lines = written_by("2.1.310", lines);
    let sources = [("a", "builder", &[][..]), ("b", "worker", &lines[..])];
    let run = || {
        import_with(&home, &sources, |options| {
            options.capture = capture;
            options.unchanged = None;
        })
    };
    let (first, report) = run();
    let before = archived(&home);
    let (replay, second) = run();
    assert_eq!(archived(&home), before);
    assert_eq!(second.total_written(), 0);
    assert_eq!(replay, first);
    assert_eq!(first, stored(expected), "{capture}");
    assert_eq!(report.total_written(), expected.len());
}

/// An input of another session with no proof, and an answer of this session
/// that links to it. Neither row belongs to either owner.
fn check_foreign_input(capture: &'static str) {
    let mut input = user("input", "a", "first", "ordinary".into());
    input["parentUuid"] = Value::Null;
    let mut reply = answer("b", "answer");
    reply["parentUuid"] = "input".into();
    check_session_link(capture, &[input, reply], &[]);
}

#[test]
fn import_rejects_foreign_ordinary_prompt() {
    check_foreign_input("import");
}

#[test]
fn reconcile_rejects_foreign_ordinary_prompt() {
    check_foreign_input("reconcile");
}

/// A proven input of session `a` and an answer of session `b` without
/// `session_id`, linked by `parentUuid` and then by the unstated parent.
/// Only the proven prompt is stored.
#[test]
fn a_proven_input_cannot_claim_a_foreign_answer() {
    let input = prompt("a", "first", "ordinary");
    let mut reply = answer("b", "answer");
    reply.as_object_mut().unwrap().remove("session_id");
    // The uuid of a prompt is its text, so the reply links to the input.
    reply["parentUuid"] = "ordinary".into();
    check_session_link(
        "import",
        &[input.clone(), reply.clone()],
        &[("a", "ordinary")],
    );
    reply.as_object_mut().unwrap().remove("parentUuid");
    check_session_link("reconcile", &[input, reply], &[("a", "ordinary")]);
}

/// A row inherits proof from its parent only within one session.
#[test]
fn a_prompt_inherits_proof_only_from_its_own_session() {
    let parent = answer("b", "parent");
    let mut input = user("input", "a", "first", "ordinary".into());
    input["parentUuid"] = "parent".into();
    check_session_link("import", &[parent.clone(), input.clone()], &[]);
    input["sessionId"] = "b".into();
    check_session_link("import", &[parent.clone(), input], &[("b", "ordinary")]);
}

/// An answer that cannot reach its input proves none of the rows between
/// them, here an input of `a` and a queued prompt of `b`.
#[test]
fn an_answer_cannot_claim_part_of_a_path_to_a_foreign_input() {
    let input = user("input", "a", "first", "ordinary".into());
    let mut queued = row("attachment", "queued", "b");
    queued["parentUuid"] = "input".into();
    queued["attachment"] = json!({"type":"queued_command","prompt":"queued text"});
    let mut reply = answer("b", "answer");
    reply["parentUuid"] = "queued".into();
    let lines = written_by("2.1.310", &[input, queued, reply]);
    let (rows, skipped) = import_all(&[("a", "builder", &[]), ("b", "worker", &lines)]);
    assert_eq!(rows, stored(&[]));
    // Both the input and the queued prompt must remain unproven.
    assert_eq!(skipped, 2);
}

/// A row without `sessionId` neither carries proof nor joins a proof chain.
#[test]
fn a_missing_session_cannot_bridge_a_parent_chain() {
    let input = user("input", "b", "first", "ordinary".into());
    let gap = json!({"type":"attachment","uuid":"gap","parentUuid":"input"});
    let mut reply = answer("b", "answer");
    reply["parentUuid"] = "gap".into();
    check_session_link("import", &[input, gap.clone(), reply.clone()], &[]);

    let input = prompt("b", "first", "input");
    reply.as_object_mut().unwrap().remove("session_id");
    check_session_link("import", &[input, gap, reply], &[("b", "input")]);
}

/// An answer that states no `session_id`, and `session` as its `sessionId`.
fn unproven_answer(session: Option<&str>, text: &str, parent: Option<&str>) -> Value {
    let mut row = answer("b", text);
    row.as_object_mut().unwrap().remove("session_id");
    row["sessionId"] = session.into();
    row["parentUuid"] = parent.into();
    row
}

/// A row that is not an input and states no `promptId`, of each kind that can
/// stand between two answers of a turn.
fn rows_between() -> [Value; 3] {
    let attachment = row("attachment", "gap", "a");
    let mut result = row("user", "gap", "a");
    result["message"] = json!({"content":[{"type":"tool_result","content":"done"}]});
    let mut note = row("user", "gap", "a");
    note["isMeta"] = true.into();
    note["message"] = json!({"content":[{"type":"text","text":"note"}]});
    [attachment, result, note]
}

/// A proven prompt of `b`, its answer "early", a row that breaks the proof, and
/// the answer "late" that continues the turn. The row in between is of another
/// session, or states none.
fn broken_turns() -> Vec<Vec<Value>> {
    let gaps = rows_between().into_iter().flat_map(|gap| {
        [Some("a"), None].map(|session| {
            let mut gap = gap.clone();
            gap["sessionId"] = session.into();
            gap["parentUuid"] = "early".into();
            gap
        })
    });
    gaps.map(|gap| {
        vec![
            prompt("b", "first", "question"),
            unproven_answer(Some("b"), "early", Some("question")),
            gap,
            unproven_answer(Some("b"), "late", Some("gap")),
        ]
    })
    .collect()
}

/// "late" is not stored, because nothing proves it. "early" did not end the
/// turn, so it is not stored as the answer either.
fn check_broken_turns(capture: &'static str) {
    for lines in broken_turns() {
        check_session_link(capture, &lines, &[("b", "question")]);
    }
}

#[test]
fn import_does_not_store_the_answer_before_an_unproven_one() {
    check_broken_turns("import");
}

#[test]
fn reconcile_does_not_store_the_answer_before_an_unproven_one() {
    check_broken_turns("reconcile");
}

/// The turn goes on after the row in between, so an answer that proves itself is
/// still the answer of the turn.
#[test]
fn a_later_answer_that_proves_itself_is_stored() {
    for capture in ["import", "reconcile"] {
        for mut lines in broken_turns() {
            lines[3]["session_id"] = "b".into();
            check_session_link(capture, &lines, &[("b", "question"), ("b", "late")]);
        }
    }
}

/// The archive already holds "late", from a transcript that proved it.
#[test]
fn an_archive_with_the_later_answer_does_not_get_the_earlier_one() {
    for capture in ["import", "reconcile"] {
        for lines in broken_turns() {
            let home = TempDir::new().unwrap();
            let run = |lines: &[Value]| {
                let lines = written_by("2.1.310", lines);
                let sources = [("a", "builder", &[][..]), ("b", "worker", &lines[..])];
                import_with(&home, &sources, |options| {
                    options.capture = capture;
                    options.unchanged = None;
                })
            };
            let mut proven = lines.clone();
            proven.remove(2);
            proven[2]["parentUuid"] = "early".into();
            let (rows, _) = run(&proven);
            assert_eq!(rows, stored(&[("b", "question"), ("b", "late")]));
            let before = archived(&home);
            let (_, report) = run(&lines);
            assert_eq!(archived(&home), before, "{capture}");
            assert_eq!(report.total_written(), 0);
        }
    }
}

/// The text and `incomplete` mark of each row that `files` yield.
fn parsed(files: &[&[Value]]) -> Vec<(String, Option<bool>)> {
    let text = |rows: &&[Value]| {
        let lines = written_by("2.1.310", rows);
        let lines: Vec<_> = lines.iter().map(Value::to_string).collect();
        lines.join("\n")
    };
    let files: Vec<_> = files.iter().map(text).collect();
    let files: Vec<_> = files.iter().map(String::as_str).collect();
    let owner = Owner {
        role: "worker".into(),
        session_id: "session-b".into(),
        host: "host-a".into(),
        ..Default::default()
    };
    let rows = parse(Harness::Claude, &files, &owner);
    rows.into_iter()
        .map(|row| (row.text, row.incomplete))
        .collect()
}

/// A tool call that nothing proves also shows that the turn went on.
#[test]
fn an_unproven_tool_call_leaves_the_answer_before_it_incomplete() {
    for mut lines in broken_turns() {
        lines[3]["message"]["content"] = json!([{"type":"tool_use","name":"Bash","input":{}}]);
        lines.extend(turn("b", "next"));
        let rows = [
            ("question", None),
            ("early", Some(true)),
            ("next", None),
            ("next answer", None),
        ];
        let rows = rows.map(|(text, incomplete)| (text.to_string(), incomplete));
        assert_eq!(parsed(&[&lines]), rows);
    }
}

/// An input ends the turn before it, also when it is skipped. So does a row that
/// states the `promptId` of another turn. A later answer is not of that turn.
#[test]
fn a_skipped_input_or_row_of_another_turn_ends_the_turn() {
    let both = [turn("b", "one"), turn("b", "two")].concat();
    let [_, mut other_turn, _] = rows_between();
    other_turn["promptId"] = "p-one".into();
    let input = |text: &str| {
        let mut input = row("user", "gap", "a");
        input["message"] = json!({"content":text});
        input
    };
    let command = input("<command-name>/hello</command-name>");
    for gap in [input("skipped"), command, other_turn] {
        for session in [Some("a"), None] {
            let mut gap = gap.clone();
            gap["sessionId"] = session.into();
            gap["parentUuid"] = "two answer".into();
            let late = unproven_answer(Some("b"), "late", Some("gap"));
            let lines = [&both[..], &[gap, late]].concat();
            let rows = ["one", "one answer", "two", "two answer"].map(|text| ("b", text));
            check_session_link("import", &lines, &rows);
        }
    }
}

/// An unproven answer that no parent links to the turn says nothing about it.
fn check_unlinked_answer(capture: &'static str) {
    for session in [None, Some("b")] {
        let mut lines = turn("b", "one");
        lines.push(unproven_answer(session, "unlinked", None));
        let one = [("b", "one"), ("b", "one answer")];
        check_session_link(capture, &lines, &one);
        lines.extend(turn("b", "two"));
        let both = [&one[..], &[("b", "two"), ("b", "two answer")]].concat();
        check_session_link(capture, &lines, &both);
    }
}

#[test]
fn import_keeps_a_proven_answer_before_an_unlinked_one() {
    check_unlinked_answer("import");
}

#[test]
fn reconcile_keeps_a_proven_answer_before_an_unlinked_one() {
    check_unlinked_answer("reconcile");
}

/// A row that continues an earlier turn is not a part of the last one, also
/// when a continued file repeats the rows of that turn.
#[test]
fn an_unproven_answer_replaces_only_the_answer_of_its_own_turn() {
    let both = [turn("b", "one"), turn("b", "two")].concat();
    let after = |text: &str| unproven_answer(None, "more", Some(text));
    let texts = |files: &[&[Value]]| -> Vec<_> {
        let rows = parsed(files).into_iter();
        rows.map(|(text, _)| text).collect()
    };
    let all = ["one", "one answer", "two", "two answer"];
    for (parent, expected) in [("one answer", &all[..]), ("two answer", &all[..3])] {
        let same_file = [&both[..], &[after(parent)]].concat();
        assert_eq!(texts(&[&same_file]), expected, "{parent}");
        assert_eq!(texts(&[&both, &same_file]), expected, "{parent}");
    }
    // One session states all rows, so the link that the second file lacks
    // changes nothing.
    let mut whole = both.clone();
    for row in &mut whole {
        row.as_object_mut().unwrap().remove("session_id");
    }
    let more = unproven_answer(Some("b"), "more", Some("two answer"));
    assert_eq!(texts(&[&whole, &[whole[3].clone(), more]]), all);
}

/// An answer can prove its prompt after another branch of the turn was read.
/// The session never changes, so that branch does not replace the answer.
#[test]
fn an_unproven_branch_of_the_same_session_keeps_the_proven_answer() {
    let input = user("question", "b", "first", "question".into());
    let mut branch = row("attachment", "branch", "b");
    branch["parentUuid"] = "question".into();
    let mut proven = answer("b", "proven");
    proven["parentUuid"] = "question".into();
    let more = unproven_answer(Some("b"), "more", Some("branch"));
    let rows = [("b", "question"), ("b", "proven")];
    check_session_link("import", &[input, branch, proven, more], &rows);
}

#[test]
fn a_copied_prompt_without_an_answer_is_not_stored() {
    let unanswered = |text: &str| prompt("parent", &format!("p-{text}"), text);
    let only = vec![unanswered("one"), unanswered("two")];
    let after_an_answer = [turn("parent", "zero"), only.clone()].concat();
    for ((version, number), parent) in UNMARKED
        .into_iter()
        .flat_map(|version| [(version, &only), (version, &after_an_answer)])
    {
        // The own prompt has the same `promptId`, but the fork ran its answer.
        let own = [turn("fork", "own"), turn("fork", "next")].concat();
        let fork = written_by(number, &fork_with(version, parent, "fork", own));
        let (rows, skipped, prompts) = import_alone(&fork);
        let texts = [
            ("fork", "own"),
            ("fork", "own answer"),
            ("fork", "next"),
            ("fork", "next answer"),
        ];
        assert_eq!(rows, stored(&texts), "{number}");
        assert_eq!(prompts, 2, "{number}");
        let copied = if parent == &only { 2 } else { 3 };
        assert_eq!(total(skipped), copied, "{number}");
        if parent == &only {
            assert_eq!(skipped.before_first_own_row, 2, "{number}");
        }

        let command = [command_turn("fork", "own")];
        for own in command.into_iter().chain(other_turns("fork", "own")) {
            let fork = written_by(number, &fork_with(version, parent, "fork", own));
            let (rows, skipped, prompts) = import_alone(&fork);
            assert_eq!(rows, stored(&[("fork", "own answer")]), "{number}");
            assert_eq!(prompts, 0, "{number}");
            assert!(skipped.before_first_own_row > 0, "{number}");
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
                    before_first_own_row: 2,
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
        "",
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
    let mut row = answer(session, "No response requested.");
    row.as_object_mut().unwrap().remove("session_id");
    row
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

/// `claude -p` writes no `session_id`, so nothing shows that this is not a fork.
#[test]
fn a_first_turn_without_any_proof_is_held_back_and_counted() {
    let mut first = turn("main", "one");
    first[1].as_object_mut().unwrap().remove("session_id");
    let session = [first.clone(), turn("main", "two")].concat();
    let (rows, skipped, prompts) = import_alone(&unmarked("2.1.300", &session));
    assert_eq!(rows, stored(&[("main", "two"), ("main", "two answer")]));
    assert_eq!((prompts, skipped.before_first_own_row), (1, 1));

    // Later versions state the turn in the prompt.
    let own = [("main", "one"), ("main", "one answer")];
    let (rows, ..) = import_alone(&written_by("2.1.354", &first));
    assert_eq!(rows, stored(&own));
}

/// The copy of a compacted session names a later row as the one before the
/// compaction, and that row follows from it.
#[test]
fn a_copied_compaction_does_not_hide_the_own_turns() {
    let mut boundary = row("system", "boundary", "fork");
    boundary["subtype"] = "compact_boundary".into();
    boundary["logicalParentUuid"] = "one answer".into();
    let mut summary = user("summary", "fork", "p-own", "Summary.".into());
    summary["isCompactSummary"] = true.into();
    let mut copied = answer("fork", "one answer");
    copied["session_id"] = "parent".into();
    let mut rows = vec![boundary, summary, copied];
    rows.extend(turn("fork", "own"));
    rows.extend(turn("fork", "next"));
    let mut parent = Value::Null;
    for row in &mut rows {
        row["parentUuid"] = std::mem::replace(&mut parent, row["uuid"].clone());
    }
    let (rows, ..) = import_alone(&unmarked("2.1.300", &rows));
    let own = ["own", "own answer", "next", "next answer"];
    assert_eq!(rows, stored(&own.map(|text| ("fork", text))));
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
