//! Write-capable permission requests (#4398, slice N9) against a scripted
//! stdio provider. The request shape is the one agy 1.5.32 sends for its
//! `write_file` and `edit_file` tools in plan mode.

use std::fs;
use std::path::Path;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::Digest;

use super::turn_tests::{Harness, harness_with};
use super::wake::Outcome;
use super::wake_tests::{PROVIDER, queue_wake, replies, wake};

const ID: &str = "agy-write";

/// Builds a request from the workspace root.
type Build = fn(&Path) -> Value;
/// Edits a request's `toolCall`.
type EditCall = fn(&mut Value);
const CONTENT: &str = "synthetic-file-content\n";

/// A `write_file` request for `path`, every path field set to it.
fn write_request(path: &str) -> Value {
    let input = json!({ "Path": path, "Content": CONTENT });
    json!({
        "jsonrpc": "2.0", "method": "session/request_permission", "id": 900,
        "params": {
            "sessionId": "f9bff36a-8b35-4a34-8be3-706623580c78",
            "toolCall": {
                "toolCallId": "t1", "kind": "edit", "name": "write_file",
                "status": "pending", "title": "File synthetic",
                "rawInput": input, "args": input,
                "locations": [{ "path": path }],
                "content": [{ "type": "diff", "path": path, "newText": CONTENT }]
            },
            "options": [
                {"kind": "allow_once", "optionId": "allow", "name": "Allow"},
                {"kind": "reject_once", "optionId": "reject", "name": "Deny"}
            ]
        }
    })
}

fn audit(h: &Harness) -> Vec<Value> {
    fs::read_to_string(
        h.context
            .state_dir
            .join(format!("agy-approvals/{ID}.jsonl")),
    )
    .unwrap_or_default()
    .lines()
    .map(|line| serde_json::from_str(line).unwrap())
    .collect()
}

/// One wake whose turn asks the request `build` makes from the workspace
/// root; returns the harness, the request and the selected outcome.
fn ask(build: impl FnOnce(&Path) -> Value) -> (Harness, Value, Value) {
    let h = harness_with(PROVIDER);
    h.start_idle(ID);
    let request = build(&h.root);
    fs::write(h.root.join("permission-request"), request.to_string()).unwrap();
    let candidate = queue_wake(&h, ID);
    assert_eq!(wake(&h, ID, &candidate), Outcome::Submitted);
    h.wait_file("reply-ready");
    let reply = replies(&h).remove(0);
    (h, request, reply["result"]["outcome"].clone())
}

fn inside(root: &Path, name: &str) -> String {
    root.join(name).to_str().unwrap().to_owned()
}

#[test]
fn an_in_workspace_edit_is_approved_and_recorded_by_digest_only() {
    let cases: [(&str, Build); 3] = [
        ("new file in a new directory", |root| {
            write_request(&inside(root, "notes/new.md"))
        }),
        ("replace in an existing file", |root| {
            fs::write(root.join("existing.txt"), "hello\n").unwrap();
            let path = inside(root, "existing.txt");
            let mut request = write_request(&path);
            let input = json!({ "Path": path, "Target": "hello", "Replacement": "goodbye" });
            request["params"]["toolCall"]["name"] = json!("edit_file");
            request["params"]["toolCall"]["rawInput"] = input.clone();
            request["params"]["toolCall"]["args"] = input;
            request
        }),
        ("delete kind", |root| {
            let mut request = write_request(&inside(root, "existing.txt"));
            let call = &mut request["params"]["toolCall"];
            call["kind"] = json!("delete");
            call["rawInput"] = json!({ "Path": call["rawInput"]["Path"].clone() });
            call["args"] = call["rawInput"].clone();
            request
        }),
    ];
    for (case, build) in cases {
        let (h, request, outcome) = ask(build);
        let rows = audit(&h);
        assert_eq!(
            outcome,
            json!({"outcome": "selected", "optionId": "allow"}),
            "{case}: {rows:?}"
        );
        h.wait_denials(ID, 0);
        assert_eq!(rows.len(), 1, "{case}");
        let call = &request["params"]["toolCall"];
        assert_eq!(rows[0]["decision"], "approve", "{case}");
        assert_eq!(rows[0]["reason"], "workspace-write", "{case}");
        assert_eq!(rows[0]["tool_kind"], call["kind"], "{case}");
        assert_eq!(rows[0]["program"], Value::Null, "{case}");
        let digest: String = sha2::Sha256::digest(call["rawInput"].to_string().as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(rows[0]["command_sha256"], digest, "{case}");
        let raw = fs::read_to_string(
            h.context
                .state_dir
                .join(format!("agy-approvals/{ID}.jsonl")),
        )
        .unwrap();
        for text in [
            "synthetic-file-content",
            "goodbye",
            "notes/new.md",
            "existing.txt",
        ] {
            assert!(!raw.contains(text), "{case}: {raw}");
        }
    }
}

#[test]
fn writes_outside_the_roots_or_with_unknown_input_are_refused_counted_and_recorded() {
    let cases: [(&str, &str, Build); 8] = [
        ("missing replacement", "unexpected-input", |root| {
            let mut request = write_request(&inside(root, "notes.txt"));
            let call = &mut request["params"]["toolCall"];
            call["name"] = json!("edit_file");
            call["rawInput"] = json!({"Path":call["rawInput"]["Path"], "Target":"x"});
            call["args"] = call["rawInput"].clone();
            request
        }),
        ("null item", "unexpected-input", |root| {
            let mut request = write_request(&inside(root, "notes.txt"));
            request["params"]["toolCall"]["content"] = json!([null]);
            request
        }),
        ("missing diff path", "unexpected-input", |root| {
            let mut request = write_request(&inside(root, "notes.txt"));
            request["params"]["toolCall"]["content"] = json!([{"type":"diff","newText":"x"}]);
            request
        }),
        ("outside absolute path", "path-outside-workspace", |_| {
            write_request("/etc/agy-synthetic-outside.txt")
        }),
        ("parent component", "path-outside-workspace", |root| {
            write_request(&inside(root, "notes/../../agy-synthetic-outside.txt"))
        }),
        ("symlink escape", "path-outside-workspace", |root| {
            std::os::unix::fs::symlink("/etc", root.join("escape")).unwrap();
            write_request(&inside(root, "escape/agy-synthetic-outside.txt"))
        }),
        ("unknown field", "unexpected-input", |root| {
            let mut request = write_request(&inside(root, "notes.txt"));
            let call = &mut request["params"]["toolCall"];
            call["rawInput"]["Mode"] = json!("0755");
            call["args"] = call["rawInput"].clone();
            request
        }),
        ("outside location", "path-outside-workspace", |root| {
            let mut request = write_request(&inside(root, "notes.txt"));
            request["params"]["toolCall"]["locations"] = json!([{ "path": "/etc/hosts" }]);
            request
        }),
    ];
    for (case, reason, build) in cases {
        let (h, _, outcome) = ask(build);
        assert_eq!(
            outcome,
            json!({"outcome": "selected", "optionId": "reject"}),
            "{case}"
        );
        h.wait_denials(ID, 1);
        let rows = audit(&h);
        assert_eq!(rows.len(), 1, "{case}");
        assert_eq!(rows[0]["decision"], "deny", "{case}");
        assert_eq!(rows[0]["reason"], reason, "{case}");
        assert_eq!(rows[0]["tool_kind"], "edit", "{case}");
    }
}

/// The refusal boundaries of the path and option checks, without a provider.
#[test]
fn every_path_and_the_single_allow_option_are_checked() {
    let workspace = nils_test_support::tempdir::ScopedTempDir::new();
    let private_tmp = nils_test_support::tempdir::ScopedTempDir::new();
    let root = workspace.path();
    let roots = [
        root.canonicalize().unwrap(),
        private_tmp.path().canonicalize().unwrap(),
    ];
    fs::write(root.join("notes.txt"), "hello\n").unwrap();
    std::os::unix::fs::symlink("/etc/hosts", root.join("hosts")).unwrap();
    std::os::unix::fs::symlink("/nonexistent-agy-target/x", root.join("dangling")).unwrap();
    let check = |request: Value| super::write_approval::check(&request["params"], &roots);
    let notes = inside(root, "notes.txt");

    assert_eq!(check(write_request(&notes)), Ok(()));
    assert_eq!(
        check(write_request(&inside(private_tmp.path(), "scratch/out.md"))),
        Ok(()),
        "the private temporary directory is the second root"
    );
    let mut overwrite = write_request(&notes);
    let call = &mut overwrite["params"]["toolCall"];
    call["rawInput"]["Overwrite"] = json!(true);
    call["args"] = call["rawInput"].clone();
    assert_eq!(check(overwrite), Ok(()), "the observed Overwrite flag");

    for (case, request) in [
        ("linked file outside", write_request(&inside(root, "hosts"))),
        ("dangling link", write_request(&inside(root, "dangling"))),
        ("relative path", write_request("notes.txt")),
        ("home form", write_request("~/notes.txt")),
        ("file form", write_request(&format!("file://{notes}"))),
    ] {
        assert_eq!(check(request), Err("path-outside-workspace"), "{case}");
    }

    let edits: [(&str, &str, EditCall); 7] = [
        ("outside diff path", "path-outside-workspace", |call| {
            call["content"][0]["path"] = json!("/etc/hosts");
        }),
        ("args differ from rawInput", "unexpected-input", |call| {
            call["args"]["Path"] = json!("/etc/hosts");
        }),
        ("mistyped content", "unexpected-input", |call| {
            call["rawInput"]["Content"] = json!(5);
            call["args"] = call["rawInput"].clone();
        }),
        ("missing path", "unexpected-input", |call| {
            call["rawInput"] = json!({ "Content": "x" });
            call["args"] = call["rawInput"].clone();
        }),
        ("append not a boolean", "unexpected-input", |call| {
            call["rawInput"]["Append"] = json!("true");
            call["args"] = call["rawInput"].clone();
        }),
        ("unknown field next to append", "unexpected-input", |call| {
            call["rawInput"]["Append"] = json!(true);
            call["rawInput"]["Mode"] = json!("0755");
            call["args"] = call["rawInput"].clone();
        }),
        (
            "outside path with append",
            "path-outside-workspace",
            |call| {
                call["rawInput"]["Path"] = json!("/etc/hosts");
                call["rawInput"]["Append"] = json!(true);
                call["args"] = call["rawInput"].clone();
            },
        ),
    ];
    for (case, reason, edit) in edits {
        let mut request = write_request(&notes);
        edit(&mut request["params"]["toolCall"]);
        assert_eq!(check(request), Err(reason), "{case}");
    }
    for (case, locations) in [
        ("location not a list", json!({ "path": notes })),
        (
            "unknown location field",
            json!([{ "path": notes, "mode": 1 }]),
        ),
    ] {
        let mut request = write_request(&notes);
        request["params"]["toolCall"]["locations"] = locations;
        assert_eq!(check(request), Err("unexpected-input"), "{case}");
    }

    for (case, extra) in [
        (
            "allow always too",
            json!({"kind": "allow_always", "optionId": "always"}),
        ),
        (
            "second allow once",
            json!({"kind": "allow_once", "optionId": "again"}),
        ),
    ] {
        let mut request = write_request(&notes);
        request["params"]["options"]
            .as_array_mut()
            .unwrap()
            .push(extra);
        assert_eq!(check(request), Err("allow-option-ambiguous"), "{case}");
    }
}

/// The append request shape agy 1.6.4 sends for `write_file` (#5181):
/// `rawInput` carries a boolean `Append` beside `Path` and `Content`,
/// repeated as `args`.
#[test]
fn a_write_file_with_a_boolean_append_is_approved() {
    let workspace = nils_test_support::tempdir::ScopedTempDir::new();
    let private_tmp = nils_test_support::tempdir::ScopedTempDir::new();
    let root = workspace.path();
    let roots = [
        root.canonicalize().unwrap(),
        private_tmp.path().canonicalize().unwrap(),
    ];
    let check = |request: Value| super::write_approval::check(&request["params"], &roots);

    for append in [json!(true), json!(false)] {
        let mut request = write_request(&inside(root, "in.txt"));
        let call = &mut request["params"]["toolCall"];
        call["rawInput"]["Append"] = append.clone();
        call["args"] = call["rawInput"].clone();
        assert_eq!(check(request), Ok(()), "the observed Append flag");
    }
}

#[test]
fn inherited_system_tmp_is_not_a_write_root() {
    use crate::runtime_environment::session_tmp;
    use nils_test_support::EnvGuard;
    let h = harness_with(PROVIDER);
    let system = nils_test_support::tempdir::ScopedTempDir::new();
    let _opt = EnvGuard::set(
        &h.lock,
        session_tmp::OPT_OUT_KEY,
        session_tmp::OPT_OUT_VALUE,
    );
    let _tmp = EnvGuard::set(&h.lock, "TMPDIR", system.path().to_str().unwrap());
    let policy = super::approval::Policy::load(&h.context, ID, &h.root).unwrap();
    let request = write_request(&inside(system.path(), "unrelated.txt"));
    assert_eq!(
        policy.decide(&request, request["params"]["sessionId"].as_str().unwrap()),
        None
    );
}

#[test]
fn only_the_owning_session_can_write_to_its_private_tmp() {
    let h = harness_with(PROVIDER);
    h.start_idle(ID);
    let workspace = h.root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let tmp = h
        .home()
        .join("agent-home/tmp")
        .join(crate::runtime_environment::session_tmp::dir_name(ID));
    assert!(tmp.is_dir());
    let _tmp = nils_test_support::EnvGuard::set(&h.lock, "TMPDIR", tmp.to_str().unwrap());
    let request = write_request(&inside(&tmp, "scratch.txt"));
    let conversation = request["params"]["sessionId"].as_str().unwrap();
    for (session, expected) in [(ID, Some("allow")), ("other-session", None)] {
        let policy = super::approval::Policy::load(&h.context, session, &workspace).unwrap();
        assert_eq!(policy.decide(&request, conversation), expected, "{session}");
    }
}

/// The `edit_file` request agy 1.6.2 sends for several edits in one call:
/// `Edits` replaces `Target` and `Replacement`, with one diff per edit.
fn multi_edit_request(path: &str) -> Value {
    let mut request = write_request(path);
    let call = &mut request["params"]["toolCall"];
    call["name"] = json!("edit_file");
    call["rawInput"] = json!({ "Path": path, "Edits": [
        { "Target": "alpha = 1", "Replacement": "alpha = 10" },
        { "Target": "beta = 2", "Replacement": "" }
    ]});
    call["args"] = call["rawInput"].clone();
    call["content"] = json!([
        { "type": "diff", "path": path, "oldText": "alpha = 1", "newText": "alpha = 10" },
        { "type": "diff", "path": path, "oldText": "beta = 2", "newText": "" }
    ]);
    request
}

#[test]
fn a_multi_edit_call_in_the_workspace_is_approved() {
    let (h, _, outcome) = ask(|root| multi_edit_request(&inside(root, "sample.txt")));
    let rows = audit(&h);
    assert_eq!(
        outcome,
        json!({"outcome": "selected", "optionId": "allow"}),
        "{rows:?}"
    );
    assert_eq!(rows[0]["reason"], "workspace-write");
}

#[test]
fn a_multi_edit_call_is_refused_whole_for_one_bad_path_or_unknown_shape() {
    let workspace = nils_test_support::tempdir::ScopedTempDir::new();
    let root = workspace.path();
    let roots = [root.canonicalize().unwrap()];
    std::os::unix::fs::symlink("/etc", root.join("escape")).unwrap();
    let sample = inside(root, "sample.txt");
    let check = |request: &Value| super::write_approval::check(&request["params"], &roots);

    let escaped = multi_edit_request(&inside(root, "escape/sample.txt"));
    assert_eq!(check(&escaped), Err("path-outside-workspace"), "symlink");
    let cases: [(&str, &str, EditCall); 9] = [
        ("one diff outside", "path-outside-workspace", |call| {
            call["content"][1]["path"] = json!("/etc/hosts");
        }),
        ("one location outside", "path-outside-workspace", |call| {
            let inside = call["locations"][0].clone();
            call["locations"] = json!([inside, { "path": "/etc/hosts" }]);
        }),
        ("unknown key", "unexpected-input", |call| {
            call["rawInput"]["ArtifactMetadata"] = json!({});
        }),
        ("unknown edit key", "unexpected-input", |call| {
            call["rawInput"]["Edits"][1]["Path"] = json!("/etc/hosts");
        }),
        ("mistyped edit field", "unexpected-input", |call| {
            call["rawInput"]["Edits"][1]["Target"] = json!(5);
        }),
        ("edit without replacement", "unexpected-input", |call| {
            call["rawInput"]["Edits"][1] = json!({ "Target": "x" });
        }),
        ("edits not a list", "unexpected-input", |call| {
            call["rawInput"]["Edits"] = json!({ "Target": "x", "Replacement": "y" });
        }),
        ("no edits", "unexpected-input", |call| {
            call["rawInput"]["Edits"] = json!([]);
        }),
        ("both edit forms", "unexpected-input", |call| {
            call["rawInput"]["Target"] = json!("x");
            call["rawInput"]["Replacement"] = json!("y");
        }),
    ];
    for (case, reason, edit) in cases {
        let mut request = multi_edit_request(&sample);
        let call = &mut request["params"]["toolCall"];
        edit(call);
        call["args"] = call["rawInput"].clone();
        assert_eq!(check(&request), Err(reason), "{case}");
    }
}
