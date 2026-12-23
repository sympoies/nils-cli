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
