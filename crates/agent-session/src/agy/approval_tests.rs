use pretty_assertions::assert_eq;

#[test]
fn execute_requires_understood_attributable_auditable_requests() {
    use serde_json::{Value, json};

    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let policy = super::approval::Policy::load(&context, "fixture", directory.path()).unwrap();
    let request: Value = serde_json::from_str(&super::wake_tests::permission_request(
        "printf synthetic-command",
    ))
    .unwrap();
    let conversation = request["params"]["sessionId"].as_str().unwrap();
    let mut wrong_conversation = request.clone();
    wrong_conversation["params"]["sessionId"] = json!("other-session");
    let mut ambiguous = request.clone();
    ambiguous["params"]["options"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "allow_once", "optionId": "also-allow"}));
    let mut malformed = request.clone();
    malformed["params"]["toolCall"]["rawInput"]["Env"] = json!({"KEY": "synthetic-canary"});
    let mut oversized = request.clone();
    oversized["params"]["toolCall"]["rawInput"]["CommandLine"] = json!("x".repeat(8193));
    let mut unknown = request.clone();
    unknown["params"]["toolCall"]["kind"] = json!("synthetic-kind-canary");
    for (candidate, reason) in [
        (wrong_conversation, "other-conversation"),
        (ambiguous, "allow-option-ambiguous"),
        (malformed, "unexpected-input"),
        (oversized, "command-too-long"),
        (unknown, "not-execute"),
    ] {
        assert_eq!(policy.decide(&candidate, conversation), None, "{reason}");
    }

    let path = context.state_dir.join("agy-approvals/fixture.jsonl");
    let audit = std::fs::read_to_string(&path).unwrap();
    let reasons: Vec<_> = audit
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["reason"].clone())
        .collect();
    assert_eq!(
        reasons,
        [
            "other-conversation",
            "allow-option-ambiguous",
            "unexpected-input",
            "command-too-long",
            "not-execute"
        ]
    );
    assert!(!audit.contains("synthetic-"));
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(policy.decide(&request, conversation), None);
}

#[test]
fn execute_refuses_symlinked_cwd_and_unverified_tmpdir() {
    let lock = nils_test_support::GlobalStateLock::new();
    let root = nils_test_support::tempdir::ScopedTempDir::new();
    let outside = nils_test_support::tempdir::ScopedTempDir::new();
    let _tmp = nils_test_support::EnvGuard::set(&lock, "TMPDIR", outside.path().to_str().unwrap());
    let root = root.path().canonicalize().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let link = root.join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let context = crate::CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let policy = super::approval::Policy::load(&context, "fixture", &root).unwrap();
    let request = super::wake_tests::permission_request("pwd");
    for cwd in [&link, &outside] {
        let mut request: serde_json::Value = serde_json::from_str(&request).unwrap();
        request["params"]["toolCall"]["rawInput"]["Cwd"] = serde_json::json!(cwd);
        assert_eq!(
            policy.decide(&request, request["params"]["sessionId"].as_str().unwrap()),
            None,
            "{cwd:?}"
        );
    }
}

/// The field name comes from the provider, so only a short identifier is kept.
#[test]
fn the_audit_names_the_refused_field_within_a_limit_and_never_its_value() {
    use serde_json::{Value, json};

    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let policy = super::approval::Policy::load(&context, "fixture", directory.path()).unwrap();
    let longest = "x".repeat(64);
    let too_long = "x".repeat(65);
    let cases = [
        ("Some_Field2", "Some_Field2"),
        (&longest, &longest),
        (&too_long, "invalid-name"),
        ("", "invalid-name"),
        ("make test", "invalid-name"),
        ("/private/path", "invalid-name"),
        ("caf\u{e9}", "invalid-name"),
        ("line\nbreak", "invalid-name"),
    ];
    for (name, _) in cases {
        let mut request: Value =
            serde_json::from_str(&super::wake_tests::permission_request("pwd")).unwrap();
        request["params"]["toolCall"]["rawInput"][name] = json!("synthetic-value");
        let conversation = request["params"]["sessionId"].as_str().unwrap();
        assert_eq!(policy.decide(&request, conversation), None, "{name:?}");
    }
    let audit =
        std::fs::read_to_string(context.state_dir.join("agy-approvals/fixture.jsonl")).unwrap();
    assert!(!audit.contains("synthetic-value"));
    let recorded: Vec<Value> = audit
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["refused_field"].clone())
        .collect();
    assert_eq!(recorded, cases.map(|(_, recorded)| json!(recorded)));
}

/// The request agy 1.6.4 sends for `read_file` outside the workspace.
fn read_request(input: serde_json::Value) -> serde_json::Value {
    use serde_json::json;

    let mut request: serde_json::Value =
        serde_json::from_str(&super::wake_tests::permission_request("")).unwrap();
    request["params"]["toolCall"] = json!({
        "sessionUpdate": "tool_call", "toolCallId": "t1", "name": "read_file",
        "status": "pending", "kind": "read", "title": "File ../outside/note.txt",
        "locations": [{ "path": input["Path"] }],
        "args": input, "rawInput": input,
    });
    request
}

#[test]
fn observed_read_file_input_is_approved_outside_the_workspace() {
    use serde_json::{Value, json};

    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let policy = super::approval::Policy::load(&context, "fixture", directory.path()).unwrap();
    let path = "/synthetic-outside/note.txt";
    for input in [
        json!({ "Path": path }),
        json!({ "Path": path, "StartLine": 1, "EndLine": 20 }),
        json!({ "Path": path, "ByteOffset": 100 }),
        json!({ "Path": path, "ImageOptions": { "MediaResolution": "low" } }),
        json!({ "Path": path, "DocumentOptions": { "ContentLayers": ["page_image", "page_text"] } }),
    ] {
        let request = read_request(input.clone());
        let conversation = request["params"]["sessionId"].as_str().unwrap();
        assert_eq!(
            policy.decide(&request, conversation),
            Some("allow"),
            "{input}"
        );
    }
    let audit =
        std::fs::read_to_string(context.state_dir.join("agy-approvals/fixture.jsonl")).unwrap();
    assert!(!audit.contains("synthetic-outside"));
    for line in audit.lines() {
        let row: Value = serde_json::from_str(line).unwrap();
        assert_eq!(row["reason"], "autonomous-read");
        assert_eq!(row["tool_kind"], "read");
    }
}

#[test]
fn a_read_that_is_not_the_observed_shape_stays_refused() {
    use serde_json::{Value, json};

    let directory = nils_test_support::tempdir::ScopedTempDir::new();
    let context = crate::CliContext {
        state_dir: directory.path().join("state"),
        host: None,
    };
    let policy = super::approval::Policy::load(&context, "fixture", directory.path()).unwrap();
    let path = "/synthetic-outside/note.txt";
    let with = |key: &str, value: Value| {
        let mut input = json!({ "Path": path });
        input[key] = value;
        read_request(input)
    };
    let edited = |pointer: &str, value: Value| {
        let mut request = with("StartLine", json!(1));
        *request.pointer_mut(pointer).unwrap() = value;
        request
    };
    let too_long = format!("/{}", "x".repeat(8 * 1024));
    let cases = [
        ("unknown field", with("Recursive", json!(true)), "Recursive"),
        (
            "command field",
            with("CommandLine", json!("id")),
            "CommandLine",
        ),
        ("line as text", with("StartLine", json!("1")), "StartLine"),
        ("negative line", with("EndLine", json!(-1)), "EndLine"),
        (
            "fractional offset",
            with("ByteOffset", json!(1.5)),
            "ByteOffset",
        ),
        ("path type", with("Path", json!([path])), "Path"),
        ("relative path", with("Path", json!("../note.txt")), "Path"),
        ("home path", with("Path", json!("~/note.txt")), "Path"),
        ("NUL in path", with("Path", json!("/synthetic\0")), "Path"),
        ("long path", with("Path", json!(too_long)), "Path"),
        (
            "image option",
            with("ImageOptions", json!({ "Other": "low" })),
            "ImageOptions",
        ),
        (
            "image type",
            with("ImageOptions", json!({ "MediaResolution": 1 })),
            "ImageOptions",
        ),
        (
            "document page",
            with(
                "DocumentOptions",
                json!({ "ContentLayers": [], "StartPage": 1 }),
            ),
            "DocumentOptions",
        ),
        (
            "document layer",
            with("DocumentOptions", json!({ "ContentLayers": [1] })),
            "DocumentOptions",
        ),
        ("missing path", read_request(json!({ "StartLine": 1 })), ""),
        (
            "other args",
            edited("/params/toolCall/args", json!({ "Path": "/other" })),
            "",
        ),
        (
            "other tool",
            edited("/params/toolCall/name", json!("read_url")),
            "",
        ),
    ];
    for (case, request, _) in &cases {
        let conversation = request["params"]["sessionId"].as_str().unwrap();
        assert_eq!(policy.decide(request, conversation), None, "{case}");
    }
    let other_kind = edited("/params/toolCall/kind", json!("search"));
    let conversation = other_kind["params"]["sessionId"].as_str().unwrap();
    assert_eq!(policy.decide(&other_kind, conversation), None, "other kind");
    let read = with("StartLine", json!(1));
    assert_eq!(policy.decide(&read, "other-session"), None);

    let audit =
        std::fs::read_to_string(context.state_dir.join("agy-approvals/fixture.jsonl")).unwrap();
    assert!(!audit.contains("synthetic"));
    let rows: Vec<Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for ((case, _, field), row) in cases.iter().zip(&rows) {
        assert_eq!(row["reason"], "unexpected-input", "{case}");
        assert_eq!(
            row["refused_field"].as_str().unwrap_or(""),
            *field,
            "{case}"
        );
        assert_eq!(row["tool_kind"], "read", "{case}");
    }
    let last: Vec<_> = rows[cases.len()..]
        .iter()
        .map(|row| [&row["tool_kind"], &row["reason"]])
        .collect();
    assert_eq!(last[0][0], "other");
    assert_eq!(last[1], ["read", "other-conversation"]);
}
