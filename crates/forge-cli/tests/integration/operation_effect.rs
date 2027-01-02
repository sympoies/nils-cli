use super::support::{StubEnv, parse_envelope, run_forge_cli};

#[test]
fn issue_view_emits_a_bound_network_read_descriptor() {
    let stub = StubEnv::new();
    let output = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "issue",
            "view",
            "670",
            "--repo",
            "graysurf/agent-runtime-kit",
            "--format",
            "json",
        ],
    );

    assert_eq!(output.code, 0, "stderr={}", output.stderr);
    let json = parse_envelope(&output.stdout);
    assert_eq!(json["schema_version"], "cli.forge-cli.operation-effect.v1");
    assert_eq!(json["ok"], true);
    assert_eq!(
        json["data"]["schema_version"],
        "execution.operation-effect.v1"
    );
    assert_eq!(json["data"]["producer"]["tool"], "forge-cli");
    assert_eq!(
        json["data"]["producer"]["release"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(json["data"]["capability_class"], "tool_contract");
    assert_eq!(json["data"]["effect"], "read_only");
    assert_eq!(json["data"]["operation"], "issue.view");
    assert_eq!(json["data"]["provider_effect"], "network_read");
}

#[test]
fn issue_edit_is_never_described_as_read_only() {
    let stub = StubEnv::new();
    let output = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "issue",
            "edit",
            "670",
            "--title",
            "changed",
            "--repo",
            "graysurf/agent-runtime-kit",
        ],
    );

    assert_eq!(output.code, 0, "stderr={}", output.stderr);
    assert_ne!(
        parse_envelope(&output.stdout)["data"]["effect"],
        "read_only"
    );
}

#[test]
fn unknown_inner_flags_produce_no_descriptor() {
    let stub = StubEnv::new();
    let output = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "issue",
            "view",
            "670",
            "--unknown-effect-flag",
        ],
    );

    assert_eq!(output.code, 64);
    assert!(output.stdout.is_empty());
    assert!(output.stderr.contains("unexpected argument"));
}

#[test]
fn inbox_requires_explicit_no_cache_to_avoid_managed_state_writes() {
    let stub = StubEnv::new();
    let cached = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "inbox",
            "list",
        ],
    );
    let uncached = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "inbox",
            "list",
            "--no-cache",
        ],
    );

    assert_eq!(cached.code, 0, "stderr={}", cached.stderr);
    assert_ne!(
        parse_envelope(&cached.stdout)["data"]["effect"],
        "read_only"
    );
    assert_eq!(uncached.code, 0, "stderr={}", uncached.stderr);
    assert_eq!(
        parse_envelope(&uncached.stdout)["data"]["effect"],
        "read_only"
    );
}

#[test]
fn nested_pr_query_variants_are_read_only_but_posting_remains_mutation() {
    let stub = StubEnv::new();
    let cases: &[(&[&str], &str)] = &[
        (&["pr", "review", "validate"], "read_only"),
        (
            &[
                "pr",
                "pending-review",
                "inspect",
                "42",
                "--review",
                "PRR_test",
            ],
            "read_only",
        ),
        (
            &["pr", "review", "42", "--comment", "review outcome"],
            "mutation",
        ),
    ];

    for (command, expected) in cases {
        let mut args = vec!["operation-effect", "--format", "json", "--"];
        args.extend_from_slice(command);
        let output = run_forge_cli(&stub, &args);
        assert_eq!(
            output.code, 0,
            "command={command:?}; stderr={}",
            output.stderr
        );
        assert_eq!(
            parse_envelope(&output.stdout)["data"]["effect"],
            *expected,
            "command={command:?}"
        );
    }
}

#[test]
fn ruleset_inspection_is_an_identity_bound_read() {
    let stub = StubEnv::new();
    for verb in ["list", "get"] {
        let mut args = vec![
            "operation-effect",
            "--format",
            "json",
            "--",
            "repo",
            "ruleset",
            verb,
        ];
        if verb == "get" {
            args.push("7");
        }
        args.extend(["--repo", "example/widget"]);
        let out = run_forge_cli(&stub, &args);
        assert_eq!(out.code, 0, "{out:?}");
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data["operation"], format!("repo.ruleset.{verb}"));
        assert_eq!(data["effect"], "read_only");
        assert_eq!(data["provider_effect"], "network_read");
    }
}

#[test]
fn ruleset_replacement_classifies_preview_as_read_only() {
    let stub = StubEnv::new();
    for preview in [true, false] {
        let mut args = vec![
            "operation-effect",
            "--format",
            "json",
            "--",
            "repo",
            "ruleset",
            "replace",
            "7",
            "--file",
            "file",
            "--repo",
            "example/widget",
        ];
        if preview {
            args.push("--dry-run");
        } else {
            args.extend(["--expected-digest", "abc"]);
        }
        let out = run_forge_cli(&stub, &args);
        assert_eq!(out.code, 0, "{out:?}");
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data["operation"], "repo.ruleset.replace");
        assert_eq!(
            data["effect"],
            if preview { "read_only" } else { "mutation" }
        );
        assert_eq!(
            data["provider_effect"],
            if preview {
                "network_read"
            } else {
                "network_write"
            }
        );
    }
}

#[test]
fn branch_protection_inspection_is_an_identity_bound_read() {
    let stub = StubEnv::new();
    for verb in ["list", "get"] {
        let mut args = vec![
            "operation-effect",
            "--format",
            "json",
            "--",
            "repo",
            "branch-protection",
            verb,
        ];
        if verb == "get" {
            args.push("RULE");
        }
        args.extend(["--repo", "example/widget"]);
        let out = run_forge_cli(&stub, &args);
        assert_eq!(out.code, 0, "{out:?}");
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data["operation"], format!("repo.branch-protection.{verb}"));
        assert_eq!(data["effect"], "read_only");
        assert_eq!(data["provider_effect"], "network_read");
    }
}

#[test]
fn branch_protection_replacement_classifies_preview_as_read_only() {
    let stub = StubEnv::new();
    for preview in [true, false] {
        let mut args = vec![
            "operation-effect",
            "--format",
            "json",
            "--",
            "repo",
            "branch-protection",
            "replace",
            "RULE",
            "--file",
            "file",
            "--repo",
            "example/widget",
        ];
        if preview {
            args.push("--dry-run");
        } else {
            args.extend(["--expected-digest", "abc"]);
        }
        let out = run_forge_cli(&stub, &args);
        assert_eq!(out.code, 0, "{out:?}");
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data["operation"], "repo.branch-protection.replace");
        assert_eq!(
            data["effect"],
            if preview { "read_only" } else { "mutation" }
        );
        assert_eq!(
            data["provider_effect"],
            if preview {
                "network_read"
            } else {
                "network_write"
            }
        );
    }
}
