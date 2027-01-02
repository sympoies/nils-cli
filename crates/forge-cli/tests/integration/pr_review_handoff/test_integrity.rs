use super::*;
use pretty_assertions::{assert_eq, assert_ne};

#[path = "provenance_import.rs"]
mod provenance_import;

const DIFF: &str = "diff --git a/tests/test_sample.py b/tests/test_sample.py\nindex 1111111..2222222 100644\n--- a/tests/test_sample.py\n+++ b/tests/test_sample.py\n@@ -1,2 +1,3 @@\n-def test_exact():\n-    assert result == 42\n+@pytest.mark.skip(reason='pending')\n+def test_exact():\n+    assert result is not None\n";

/// Serve each page of 100 twice: as metadata without patches, and as the
/// patch read that keeps only source patches, as gh's `--jq` filter does.
pub(super) fn write_files(stub: &StubEnv, files: &[Value]) {
    let source = |file: &Value| {
        file["filename"]
            .as_str()
            .is_some_and(|path| path.ends_with(".py") || path.ends_with(".go"))
    };
    for (index, page) in files.chunks(100).enumerate() {
        for (name, keep) in [("metadata", false), ("patch", true)] {
            let page = page
                .iter()
                .cloned()
                .map(|mut file| {
                    if !(keep && source(&file)) {
                        file.as_object_mut().unwrap().remove("patch");
                    }
                    file
                })
                .collect::<Vec<_>>();
            fs::write(
                stub.tempdir
                    .path()
                    .join(format!("{name}-page{}.json", index + 1)),
                serde_json::to_vec(&page).unwrap(),
            )
            .unwrap();
        }
    }
}

fn sample_files(stub: &StubEnv) {
    let patch = DIFF[DIFF.find("@@ ").unwrap()..].trim_end();
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha1::{Digest, Sha1};

    let mut head = String::new();
    for (name, prefix) in [("base", '-'), ("head", '+')] {
        let source = patch
            .lines()
            .filter_map(|line| line.strip_prefix(prefix))
            .collect::<Vec<_>>()
            .join("\n");
        let mut hash = Sha1::new();
        hash.update(format!("blob {}\0", source.len()));
        hash.update(source.as_bytes());
        let sha = format!("{:x}", hash.finalize());
        let root = stub.tempdir.path();
        fs::write(
            root.join(format!("{name}-content.json")),
            json!({"type":"file", "sha":sha, "size":source.len()}).to_string(),
        )
        .unwrap();
        fs::write(root.join(format!("{sha}.json")),
            json!({"sha":sha, "size": source.len(), "encoding":"base64", "content":STANDARD.encode(source)}).to_string()).unwrap();
        if name == "head" {
            head = sha;
        }
    }
    write_files(
        stub,
        &[
            json!({"filename":"tests/test_sample.py", "status":"modified", "sha":head,
        "additions":3, "deletions":2, "patch":patch}),
        ],
    );
}

fn integrity_fixture(body: &str, confirmation: &str, author: &str) -> StubEnv {
    integrity_fixture_with_ledger(body, confirmation, author, true)
}

fn integrity_fixture_with_ledger(
    body: &str,
    confirmation: &str,
    author: &str,
    ledger: bool,
) -> StubEnv {
    let mut r = review(HEAD, "pass");
    r["body"] = json!(format!("{}\n{confirmation}\n", r["body"].as_str().unwrap()));
    let state = if ledger {
        records(handoff(None), Some(HEAD))
    } else {
        vec![]
    };
    let stub = fixture(HEAD, &state, vec![r]);
    let diff = stub.tempdir.path().join("integrity.diff");
    let metadata = stub.tempdir.path().join("integrity.json");
    fs::write(&diff, DIFF).unwrap();
    fs::write(
        &metadata,
        json!({"head": HEAD, "base": OLD, "author": author, "body": body, "changed_files":1})
            .to_string(),
    )
    .unwrap();
    sample_files(&stub);
    let directory = stub.tempdir.path().to_string_lossy().into_owned();
    stub.env("TEST_INTEGRITY_FILES_DIR", directory)
        .env("TEST_INTEGRITY_DIFF", diff.to_string_lossy())
        .env("TEST_INTEGRITY_METADATA", metadata.to_string_lossy())
}

const DECLARATIONS: &str = "## Test changes\n\n- tests/test_sample.py | assertion-change | Broader assertion retains the supported result contract.\n- allow tests/test_sample.py | new-skip | Intentional quarantine with an independently validated replacement.\n";

#[test]
fn inspect_keeps_assigned_handoff_when_declarations_are_missing_or_malformed() {
    for body in [
        "",
        "## Test changes\ntests/test_sample.py | assertion-change | Missing list marker.\n",
    ] {
        let stub = integrity_fixture(body, "", "contributor");
        let out = inspect_handoff(&stub);
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
        let data = parse_envelope(&out.stdout);
        assert_eq!(data["data"]["status"], "awaiting-designated-review");
        assert!(data["data"].get("approval").is_none());
        assert_eq!(data["data"]["handoff"]["assigned_head"], HEAD);
        let calls = fs::read_to_string(stub.tempdir.path().join("calls.log")).unwrap();
        assert!(!calls.contains("--method POST"), "{calls}");
        assert_refusal(&check(&stub, HEAD), 65, "test_changes_undeclared");
    }
}

#[test]
fn inspect_keeps_assigned_handoff_when_test_changes_are_unconfirmed() {
    let stub = integrity_fixture(DECLARATIONS, "", "contributor");
    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let data = parse_envelope(&out.stdout);
    assert_eq!(data["data"]["status"], "awaiting-designated-review");
    assert!(data["data"].get("approval").is_none());
    assert_eq!(data["data"]["handoff"]["assigned_head"], HEAD);
    assert_refusal(&check(&stub, HEAD), 65, "test_changes_unconfirmed");
}

#[test]
fn malformed_paragraph_is_rejected_by_preview() {
    let body = "## Test changes\ntests/test_sample.py | assertion-change | Broader assertion retains the supported result contract.\n";
    let stub = integrity_fixture(body, "", "contributor");
    let preview = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
            "test-changes",
            "7",
            "--expected-head",
            HEAD,
        ],
    );
    assert_refusal(&preview, 65, "test_changes_undeclared");
    assert!(
        preview
            .stdout
            .contains("- tests/test_sample.py | assertion-change |"),
        "{}",
        preview.stdout
    );
    assert!(
        preview.stdout.contains("- path | kind | reason"),
        "{}",
        preview.stdout
    );
}

#[test]
fn malformed_paragraph_is_rejected_before_missing_ledger() {
    let body = "## Test changes\ntests/test_sample.py | assertion-change | Broader assertion retains the supported result contract.\n";
    let stub = integrity_fixture_with_ledger(body, "", "contributor", false);
    let view = stub.tempdir.path().join("view.json");
    fs::write(&view, json!({"number":7,"url":"https://github.com/acme/widgets/pull/7","state":"OPEN", "isDraft":false,"title":"example","headRefName":"feat/example","headRefOid":HEAD, "headRepository":{"name":"widgets"},"baseRefName":"main","mergeable":"MERGEABLE", "mergedAt":"","mergeCommit":null,"labels":[],"body":body,"closingIssuesReferences":[]}).to_string()).unwrap();
    let stub = stub.env("TEST_PR_VIEW", view.to_string_lossy());
    let out = check(&stub, HEAD);
    assert_refusal(&out, 65, "test_changes_undeclared");
    assert!(
        out.stdout
            .contains("- tests/test_sample.py | assertion-change | <reason>"),
        "{}",
        out.stdout
    );
}

#[test]
fn handoff_rejects_undeclared_test_changes_with_actionable_files() {
    let stub = integrity_fixture("", "", "contributor");
    let out = check(&stub, HEAD);
    assert_refusal(&out, 65, "test_changes_undeclared");
    for expected in [
        "tests/test_sample.py",
        "assertion-change",
        "new-skip",
        "## Test changes",
        "review-handoff test-changes",
    ] {
        assert!(out.stdout.contains(expected), "{}", out.stdout);
    }
}

#[test]
fn pre_review_test_changes_prints_findings_and_digest_without_a_review_or_writes() {
    let stub = fixture(HEAD, &[], vec![]);
    let diff = stub.tempdir.path().join("integrity.diff");
    let metadata = stub.tempdir.path().join("integrity.json");
    fs::write(&diff, DIFF).unwrap();
    fs::write(
        &metadata,
        json!({"head": HEAD, "base": OLD, "author": "contributor", "body": DECLARATIONS, "changed_files":1})
            .to_string(),
    )
    .unwrap();
    sample_files(&stub);
    let directory = stub.tempdir.path().to_string_lossy().into_owned();
    let stub = stub
        .env("TEST_INTEGRITY_FILES_DIR", directory)
        .env("TEST_INTEGRITY_DIFF", diff.to_string_lossy())
        .env("TEST_INTEGRITY_METADATA", metadata.to_string_lossy());
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
            "test-changes",
            "7",
            "--expected-head",
            HEAD,
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let value = parse_envelope(&out.stdout);
    assert_eq!(value["data"]["findings"].as_array().unwrap().len(), 2);
    assert!(
        value["data"]["digest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    let confirmation = format!(
        "Test changes confirmed: {} (forge-cli {})",
        value["data"]["digest"].as_str().unwrap(),
        env!("CARGO_PKG_VERSION")
    );
    let admitted = check(
        &integrity_fixture(DECLARATIONS, &confirmation, "contributor"),
        HEAD,
    );
    assert_eq!(admitted.code, 0, "{} {}", admitted.stdout, admitted.stderr);
    let log = fs::read_to_string(stub.tempdir.path().join("calls.log")).unwrap();
    // The only GraphQL read is the batched source-image read.
    assert!(
        log.lines()
            .all(|line| !line.contains("graphql") || line.contains("ForgeTestChangeImages")),
        "{log}"
    );
    assert!(!log.contains("--method"), "{log}");
    assert!(!log.contains("reviews"), "{log}");
}

#[test]
fn pre_review_test_changes_declares_a_read_only_operation_effect() {
    let stub = StubEnv::new();
    let out = run_forge_cli(
        &stub,
        &[
            "operation-effect",
            "--format",
            "json",
            "--",
            "pr",
            "review-handoff",
            "test-changes",
            "7",
            "--expected-head",
            HEAD,
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let value = parse_envelope(&out.stdout);
    assert_eq!(value["data"]["effect"], "read_only");
    assert_eq!(value["data"]["provider_effect"], "network_read");
}

#[test]
fn preview_accepts_large_cleanup_without_fetching_non_test_patches() {
    let stub = fixture(HEAD, &[], vec![]);
    let sha = call_budget::write_image(
        stub.tempdir.path(),
        "head-content",
        "def test_contract():\n    assert True",
    );
    let files = (0..2500).map(|index| json!({
        "filename":format!("evidence/record{index}.json"), "status":"removed", "sha":OLD,
        "additions":0, "deletions":1, "patch":format!("@@ -1 +0,0 @@\n-{}", "x".repeat(1800))
    })).chain((0..4).map(|index| json!({
        "filename":format!("tests/test_contract{index}.py"), "status":"added", "sha":sha,
        "additions":2, "deletions":0, "patch":"@@ -0,0 +1,2 @@\n+def test_contract():\n+    assert True"
    }))).collect::<Vec<_>>();
    assert!(
        files
            .iter()
            .map(|file| file["patch"].as_str().unwrap().len())
            .sum::<usize>()
            > 4 * 1024 * 1024
    );
    write_files(&stub, &files);
    let metadata = stub.tempdir.path().join("integrity.json");
    fs::write(&metadata, json!({"head":HEAD, "base":OLD, "author":"contributor", "body":"", "changed_files":files.len()}).to_string()).unwrap();
    let directory = stub.tempdir.path().to_string_lossy().into_owned();
    let stub = stub
        .env("TEST_INTEGRITY_FILES_DIR", directory)
        .env("TEST_INTEGRITY_METADATA", metadata.to_string_lossy());
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
            "test-changes",
            "7",
            "--expected-head",
            HEAD,
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let value = parse_envelope(&out.stdout);
    assert_eq!(value["data"]["findings"], json!([]));
    assert!(
        value["data"]["confirmation"]
            .as_str()
            .unwrap()
            .starts_with("Test changes confirmed: sha256:")
    );
    let calls = fs::read_to_string(stub.tempdir.path().join("calls.log")).unwrap();
    assert!(!calls.contains("/compare/"), "{calls}");
    // One patch read, for the only page that holds the test files.
    let patches = calls
        .lines()
        .filter(|line| line.contains("$keep"))
        .collect::<Vec<_>>();
    assert_eq!(patches.len(), 1, "{calls}");
    assert!(patches[0].contains("per_page=100&page=26 "), "{patches:?}");
}

#[test]
fn declaration_and_allowlist_still_require_designated_reviewer_confirmation() {
    let stub = integrity_fixture(DECLARATIONS, "", "contributor");
    let out = check(&stub, HEAD);
    assert_refusal(&out, 65, "test_changes_unconfirmed");
    assert!(
        out.stdout.contains("Test changes confirmed:"),
        "{}",
        out.stdout
    );
}

#[test]
fn confirmed_changes_pass_but_author_self_confirmation_does_not() {
    let probe = check(&integrity_fixture(DECLARATIONS, "", "contributor"), HEAD);
    assert_refusal(&probe, 65, "test_changes_unconfirmed");
    let value = parse_envelope(&probe.stdout);
    let detail = value["error"]["details"]["detail"]
        .as_str()
        .or_else(|| value["error"]["detail"].as_str())
        .expect("confirmation recovery detail");
    let confirmation = detail
        .lines()
        .find(|line| line.starts_with("Test changes confirmed:"))
        .unwrap();
    let out = check(
        &integrity_fixture(DECLARATIONS, confirmation, "contributor"),
        HEAD,
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let listed = check(
        &integrity_fixture(DECLARATIONS, &format!("- {confirmation}"), "contributor"),
        HEAD,
    );
    assert_eq!(listed.code, 0, "{} {}", listed.stdout, listed.stderr);
    let own = check(
        &integrity_fixture(DECLARATIONS, confirmation, "review-app[bot]"),
        HEAD,
    );
    assert_refusal(&own, 65, "test_changes_unconfirmed");
    let changed = DECLARATIONS.replace("Broader assertion", "Updated assertion");
    let stale = check(
        &integrity_fixture(&changed, confirmation, "contributor"),
        HEAD,
    );
    assert_refusal(&stale, 65, "test_changes_unconfirmed");
}

#[test]
fn fixture_evidence_requires_independent_reproduction_at_the_reviewed_head() {
    let body = format!(
        "{DECLARATIONS}\n## Test-only evidence\n\n\
         - Base command `node --test sample` passed on the base.\n\
         - Added coverage command `node --test sample` passed with the addition.\n\
         - Mutation command `node --test sample` failed the new assertion.\n"
    );
    let stub = integrity_fixture(&body, "", "contributor");
    let preview = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-handoff",
            "test-changes",
            "7",
            "--expected-head",
            HEAD,
        ],
    );
    assert_eq!(preview.code, 0, "{} {}", preview.stdout, preview.stderr);
    let value = parse_envelope(&preview.stdout);
    let confirmation = value["data"]["confirmation"].as_str().unwrap();
    let without_reproduction = check(&integrity_fixture(&body, confirmation, "contributor"), HEAD);
    assert_refusal(&without_reproduction, 65, "test_changes_unconfirmed");
    let reproduction = format!(
        "Test-only evidence reproduced: {}",
        value["data"]["digest"].as_str().unwrap()
    );
    let report = format!("{confirmation}\n{reproduction}");
    let reproduced = check(&integrity_fixture(&body, &report, "contributor"), HEAD);
    assert_eq!(
        reproduced.code, 0,
        "{} {}",
        reproduced.stdout, reproduced.stderr
    );
    let listed = format!("- {confirmation}\n- {reproduction}");
    let listed_reproduced = check(&integrity_fixture(&body, &listed, "contributor"), HEAD);
    assert_eq!(
        listed_reproduced.code, 0,
        "{} {}",
        listed_reproduced.stdout, listed_reproduced.stderr
    );
    let changed = body.replace("failed the new assertion", "failed a different assertion");
    let stale = check(&integrity_fixture(&changed, &report, "contributor"), HEAD);
    assert_refusal(&stale, 65, "test_changes_unconfirmed");
}

#[test]
fn stale_and_retired_declarations_reach_each_warning_surface() {
    let body = "## Test changes\n\n\
        - api_test.go | deleted-test:TestRemoved | The replacement covers the removed behavior.\n\
        - api_test.go | deleted-test | The replacement test covers the same behavior.\n\
        - api_test.go | assertion-change | This row describes an unchanged assertion.\n";
    let fixture = |confirmation: &str| {
        let stub = integrity_fixture(body, confirmation, "contributor");
        let root = stub.tempdir.path();
        call_budget::write_image(
            root,
            "base-content",
            "package sample\n\nfunc TestRemoved(t *testing.T) {}",
        );
        let head = call_budget::write_image(root, "head-content", "package sample\n");
        write_files(
            &stub,
            &[json!({
                "filename": "api_test.go", "status": "modified", "sha": head,
                "additions": 0, "deletions": 1,
                "patch": "@@ -3 +2,0 @@\n-func TestRemoved(t *testing.T) {}"
            })],
        );
        stub
    };
    let preview = |stub: &StubEnv, format: &str| {
        run_forge_cli(
            stub,
            &[
                "--provider",
                "github",
                "--repo",
                "acme/widgets",
                "--format",
                format,
                "pr",
                "review-handoff",
                "test-changes",
                "7",
                "--expected-head",
                HEAD,
            ],
        )
    };
    let stub = fixture("");
    let json = preview(&stub, "json");
    assert_eq!(json.code, 0, "{} {}", json.stdout, json.stderr);
    let envelope = parse_envelope(&json.stdout);
    let warnings = envelope["data"]["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .starts_with("Retired file-level form")
    );
    assert!(warnings[1].as_str().unwrap().contains("match no finding"));

    let text = preview(&stub, "text");
    assert_eq!(text.code, 0, "{} {}", text.stdout, text.stderr);
    let confirmation = envelope["data"]["confirmation"].as_str().unwrap();
    let admission = check(&fixture(confirmation), HEAD);
    assert_eq!(
        admission.code, 0,
        "{} {}",
        admission.stdout, admission.stderr
    );
    for warning in warnings {
        let line = format!("warning: {}", warning.as_str().unwrap());
        assert!(text.stdout.contains(&line), "{}", text.stdout);
        assert!(admission.stderr.contains(&line), "{}", admission.stderr);
    }
}

#[test]
fn emit_declaration_uses_findings_even_when_body_is_free_form() {
    let stub = integrity_fixture("## Test changes\nChanged some tests.\n", "", "contributor");
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-handoff",
            "test-changes",
            "7",
            "--expected-head",
            HEAD,
            "--emit-declaration",
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    assert!(out.stdout.contains("## Test changes\n\n"), "{}", out.stdout);
    assert!(
        out.stdout
            .contains("- tests/test_sample.py | assertion-change | <reason>"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout
            .contains("- tests/test_sample.py | new-skip | <reason>"),
        "{}",
        out.stdout
    );
    let invalid = integrity_fixture(&out.stdout, "", "contributor");
    assert_refusal(&check(&invalid, HEAD), 65, "test_changes_undeclared");
}

#[test]
fn mismatched_declaration_reports_exact_expected_rows() {
    let stub = integrity_fixture(
        "## Test changes\n- tests/test_sample.py | wrong-kind | A concrete reason for the change.\n",
        "",
        "contributor",
    );
    let out = check(&stub, HEAD);
    assert_refusal(&out, 65, "test_changes_undeclared");
    for row in [
        "- tests/test_sample.py | assertion-change | <reason>",
        "- tests/test_sample.py | new-skip | <reason>",
    ] {
        assert!(out.stdout.contains(row), "{}", out.stdout);
    }
}

#[test]
fn ordinary_preview_rows_require_replacement_reasons() {
    let stub = integrity_fixture(DECLARATIONS, "", "contributor");
    let out = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "pr",
            "review-handoff",
            "test-changes",
            "7",
            "--expected-head",
            HEAD,
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let rows = out
        .stdout
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rows.contains("- tests/test_sample.py | assertion-change | <reason>"),
        "{rows}"
    );
    let body = format!("## Test changes\n{rows}\n");
    assert_refusal(
        &check(&integrity_fixture(&body, "", "contributor"), HEAD),
        65,
        "test_changes_undeclared",
    );
}

fn preview_command(
    stub: &StubEnv,
    format: &str,
    options: &[&str],
) -> super::super::support::CmdOutput {
    let mut args = vec![
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        format,
        "pr",
        "review-handoff",
        "test-changes",
        "7",
        "--expected-head",
        HEAD,
    ];
    args.extend_from_slice(options);
    run_forge_cli(stub, &args)
}

#[test]
fn preview_lists_new_functions_with_nearest_survivors_without_requiring_rows() {
    for (before, after, nearest) in [
        (
            "def test_a(): pass\ndef test_b(): pass",
            "def test_a(): pass\ndef test_new(): pass\ndef test_b(): pass\ndef test_extra(): pass",
            Some(("test_a", "test_b")),
        ),
        ("", "def test_new(): pass\ndef test_extra(): pass", None),
    ] {
        let stub = integrity_fixture("", "", "contributor");
        let root = stub.tempdir.path();
        call_budget::write_image(root, "base-content", before);
        let sha = call_budget::write_image(root, "head-content", after);
        let path = "tests/test_api.py";
        let patch = if before.is_empty() {
            "@@ -0,0 +1,2 @@\n+def test_new(): pass\n+def test_extra(): pass"
        } else {
            "@@ -1,2 +1,4 @@\n def test_a(): pass\n+def test_new(): pass\n def test_b(): pass\n+def test_extra(): pass"
        };
        write_files(
            &stub,
            &[
                json!({"filename":path, "status":if before.is_empty() {"added"} else {"modified"}, "sha":sha, "additions":2, "deletions":0, "patch":patch}),
            ],
        );
        let out = preview_command(&stub, "json", &[]);
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
        let data = &parse_envelope(&out.stdout)["data"];
        assert_eq!(data["findings"], json!([]));
        let text = preview_command(&stub, "text", &[]);
        assert_eq!(text.code, 0, "{}", text.stderr);
        let location = |name: &str, line| json!({"path":path,"name":name,"line":line});
        let expected = json!([
            {"path":path,"name":"test_new","line":if nearest.is_some() {2} else {1},"nearest":nearest.map(|(name, _)|location(name, 1))},
            {"path":path,"name":"test_extra","line":if nearest.is_some() {4} else {2},"nearest":nearest.map(|(_, name)|location(name, 3))}
        ]);
        assert_eq!(data["new_tests"], expected);
        for item in expected.as_array().unwrap() {
            assert!(text.stdout.contains(item["name"].as_str().unwrap()));
            if let Some(name) = item["nearest"]["name"].as_str() {
                assert!(text.stdout.contains(name));
            }
        }
        assert_eq!(
            preview_command(&stub, "text", &["--emit-declaration"])
                .stdout
                .trim(),
            "## Test changes\n\nNone."
        );
    }
    for (before, after) in [
        ("def test_old(): check(1)", "def test_renamed(): check(1)"),
        (
            "def test_table():\n    for x in [1]: check(x)",
            "def test_table():\n    for x in [1, 2]: check(x)",
        ),
    ] {
        let stub = integrity_fixture("", "", "contributor");
        let root = stub.tempdir.path();
        call_budget::write_image(root, "base-content", before);
        let sha = call_budget::write_image(root, "head-content", after);
        let n = before.lines().count();
        let patch = format!(
            "@@ -1,{n} +1,{n} @@\n-{}\n+{}",
            before.replace('\n', "\n-"),
            after.replace('\n', "\n+")
        );
        write_files(
            &stub,
            &[
                json!({"filename":"tests/test_api.py", "status":"modified", "sha":sha, "additions":n, "deletions":n, "patch":patch}),
            ],
        );
        let out = preview_command(&stub, "json", &[]);
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
        assert_eq!(parse_envelope(&out.stdout)["data"]["new_tests"], json!([]));
    }
}

#[test]
fn write_body_replaces_only_the_live_section_and_rejects_stray_declarations() {
    let summary = "<!-- template: 1 -->\n## Summary\nExercise the comparison.\n\n";
    let plan = "## Test plan\nRun the integration suite.\n";
    for section in [
        "## Test changes\nProse.\n",
        "## Test changes\nNone.\nTrailing text.\n",
        "## Test changes\n<!-- Fill this in. -->\nNone.\n",
        "Test changes: stray\n",
        // An example is not a live section, whatever its fence contains.
        "~~~~markdown\n~~~markdown\n## Test changes\nNone.\n~~~\n~~~~\n\nKeep this paragraph.\n",
        "```text\n``` still open\n## Test changes\nNone.\n```\n\nKeep this paragraph.\n",
        "```text\n    ```\n## Test changes\nNone.\n```\n\nKeep this paragraph.\n",
        "```one line```\n\n```\n## Test changes\nNone.\n```\n\nKeep this paragraph.\n",
    ] {
        let body = format!("{summary}{section}\n{plan}");
        let stub = integrity_fixture(&body, "", "contributor");
        let output = stub.tempdir.path().join("replacement.md");
        let reason = stub.tempdir.path().join("reason.txt");
        fs::write(&reason, "The table retains the previous coverage.\n").unwrap();
        let stub = stub.env("TEST_WRITTEN_BODY", output.to_string_lossy());
        let reason = reason.to_str().unwrap();
        let result = preview_command(&stub, "text", &["--write-body", "--reason-file", reason]);
        if section.starts_with("Test changes:") {
            assert_ne!(result.code, 0);
            assert!(result.stderr.contains("Test changes: stray"));
            assert!(!output.exists());
            continue;
        }
        assert_eq!(
            result.code, 0,
            "{section} {} {}",
            result.stderr, result.stdout
        );
        let declaration = preview_command(
            &stub,
            "text",
            &["--emit-declaration", "--reason-file", reason],
        );
        assert_eq!(declaration.code, 0, "{}", declaration.stderr);
        let written = fs::read_to_string(output).unwrap();
        let declaration = declaration.stdout.trim_end();
        let expected = if section.starts_with("##") {
            format!("{summary}{declaration}\n\n{plan}")
        } else {
            format!("{body}\n{declaration}\n")
        };
        assert_eq!(written, expected);
        let probe = preview_command(&integrity_fixture(&written, "", "contributor"), "json", &[]);
        let confirmation = parse_envelope(&probe.stdout)["data"]["confirmation"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            check(
                &integrity_fixture(&written, &confirmation, "contributor"),
                HEAD
            )
            .code,
            0
        );
    }
}

/// A write must not fill a hidden section or remove half of an element.
#[test]
fn write_body_refuses_html_that_it_cannot_keep() {
    for section in [
        "<details>\n<summary>Changes</summary>\n\n## Test changes\nNone. </details>\n",
        "<?note\n\n## Test changes\nNone.\n?>\n",
        // The comment hides the first mark, so the second one opens the fence.
        "<!--\n```\n-->\n```\n<!--\n-->\n## Test changes\nNone.\n```\n",
        "<!--\n## Test changes\nKeep these instructions.\n## Notes\nFill this in.\n-->\n",
        "<pre>\n## Test changes\nNone.\n## Notes\nAn example.\n</pre>\n",
        "<div>\n## Test changes\nNone.\n",
        "<details>\n\n## Test changes\nNone.\n\n</details>\n",
        "<!--\n## Test changes\nNone.\n-->\n\nKeep this paragraph.\n",
    ] {
        let body = format!(
            "## Summary\nExercise the comparison.\n\n{section}\n## Test plan\nRun the suite.\n"
        );
        let stub = integrity_fixture(&body, "", "contributor");
        let output = stub.tempdir.path().join("replacement.md");
        let reason = stub.tempdir.path().join("reason.txt");
        fs::write(&reason, "The table retains the previous coverage.\n").unwrap();
        let stub = stub.env("TEST_WRITTEN_BODY", output.to_string_lossy());
        let args = ["--write-body", "--reason-file", reason.to_str().unwrap()];
        let result = preview_command(&stub, "text", &args);
        assert_ne!(result.code, 0, "{section}");
        assert!(result.stderr.contains("HTML"), "{}", result.stderr);
        assert!(!output.exists(), "{section}");
    }
}
