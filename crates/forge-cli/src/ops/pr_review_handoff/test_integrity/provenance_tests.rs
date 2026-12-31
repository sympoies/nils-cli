use super::*;
use crate::backend::BackendSuccess;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use std::cell::RefCell;

const UPSTREAM: &str = "cccccccccccccccccccccccccccccccccccccccc";
const TREE: &str = "dddddddddddddddddddddddddddddddddddddddd";
const BLOB: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

#[test]
fn ordinary_cleanup_ignores_large_non_test_deletions() {
    let mut fixture = ImportFixture::new(0);
    fixture.body.clear();
    fixture.files = (0..2500)
        .map(|n| {
            json!({
                "filename": format!("evidence/record{n}.json"), "status": "removed",
                "sha": BLOB, "additions": 0, "deletions": 1,
                "patch": format!("@@ -1 +0,0 @@\n-{}", "x".repeat(1800))
            })
        })
        .chain((0..4).map(|n| {
            json!({
                "filename": format!("tests/contract{n}.rs"), "status": "added",
                "sha": ordinary_tests::blob_id("#[test]\nfn contract() { assert!(true); }"), "additions": 2, "deletions": 0,
                "patch": "@@ -0,0 +1,2 @@\n+#[test]\n+fn contract() { assert!(true); }"
            })
        }))
        .collect();
    assert!(
        fixture
            .files
            .iter()
            .map(|f| f["patch"].as_str().unwrap().len())
            .sum::<usize>()
            > 4 * 1024 * 1024
    );
    let (_, _, inspected) = comparison(&fixture, &fixture.ctx(), 7, HEAD).unwrap();
    assert!(inspected.findings.is_empty());
    assert!(inspected.before.is_empty());
    assert_eq!(inspected.after["tests/contract0.rs"].cases[0].line, 2);
    let calls = fixture.calls.borrow();
    assert!(!calls.iter().any(|call| call.contains("/compare/")));
    // 26 metadata pages, then one patch read for the page holding the tests.
    assert_eq!(
        calls.iter().filter(|call| call.contains("/files?")).count(),
        27
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.ends_with("&page=26"))
            .count(),
        2
    );
}

struct ImportFixture {
    body: String,
    files: Vec<Value>,
    tree: Value,
    calls: RefCell<Vec<String>>,
    truncate: bool,
    commit: String,
    images: ordinary_tests::Images,
}

impl ImportFixture {
    fn new(count: usize) -> Self {
        let content = "x".repeat(11_600);
        let files = (0..count)
            .map(|n| {
                json!({
                    "filename": format!("vendor/tests/import{n}.test.ts"), "status": "added",
                    "sha": BLOB, "additions": 1, "deletions": 0,
                    "patch": format!("@@ -0,0 +1 @@\n+{content}")
                })
            })
            .collect::<Vec<_>>();
        let tree = json!({"sha": TREE, "truncated": false,
            "tree": (0..count).map(|n| json!({"path": format!("tests/import{n}.test.ts"),
                "type": "blob", "mode": "100644", "sha": BLOB})).collect::<Vec<_>>()});
        Self {
            body: format!(
                "## Provenance import\n{{\"repository\":\"acme/upstream\",\"commit\":\"{UPSTREAM}\",\"mappings\":[{{\"destination\":\"vendor/\",\"source\":\"\"}}],\"adaptations\":[]}}\n"
            ),
            files,
            tree,
            calls: RefCell::new(Vec::new()),
            truncate: false,
            commit: UPSTREAM.into(),
            images: ordinary_tests::Images::default(),
        }
    }

    fn ctx(&self) -> ProviderContext {
        ProviderContext {
            provider: crate::provider::Provider::GitHub,
            host: "github.com".into(),
            source: crate::provider::DetectionSource::Flag,
            repo: Some("acme/widgets".into()),
        }
    }

    fn inspect(&self) -> Result<(Subject, String, Vec<diff::Finding>), ForgeError> {
        comparison(self, &self.ctx(), 7, HEAD)
            .map(|(subject, binding, inspected)| (subject, binding, inspected.findings))
    }
}

impl BackendRunner for ImportFixture {
    fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        let argv = call.plan_argv();
        // No batched image read: every image takes the per-file read.
        if argv.iter().any(|arg| arg == "graphql") {
            return Err(incomplete());
        }
        let endpoint = argv.iter().find(|arg| arg.starts_with("repos/")).unwrap();
        self.calls.borrow_mut().push(endpoint.clone());
        let stdout = if let Some(response) = self.images.response(endpoint) {
            response.to_string()
        } else if endpoint.contains("/files?") {
            let page: usize = endpoint.rsplit("page=").next().unwrap().parse().unwrap();
            let start = (page - 1) * 100;
            let end = (start + 100).min(self.files.len());
            let end = if self.truncate {
                end.saturating_sub(1).max(start)
            } else {
                end
            };
            let mut batch = self.files[start.min(end)..end].to_vec();
            ordinary_tests::keep_patches(&mut batch, &argv);
            serde_json::to_string(&batch).unwrap()
        } else if endpoint.contains("/git/commits/") {
            json!({"sha": self.commit, "tree": {"sha": TREE}}).to_string()
        } else if endpoint.contains("/git/trees/") {
            self.tree.to_string()
        } else if endpoint.contains("/compare/")
            && argv
                .iter()
                .any(|arg| arg == "{sha: .merge_base_commit.sha}")
        {
            json!({"sha": BASE}).to_string()
        } else if endpoint.contains("/compare/") {
            self.files.iter().map(|file| format!("diff --git a/{0} b/{0}\nnew file mode 100644\n--- /dev/null\n+++ b/{0}\n{1}\n", file["filename"].as_str().unwrap(), file["patch"].as_str().unwrap())).collect()
        } else {
            json!({"head": HEAD, "base": BASE, "author": "contributor", "body": self.body,
                "changed_files": self.files.len()})
            .to_string()
        };
        Ok(BackendSuccess {
            stdout,
            stderr: String::new(),
        })
    }
}

#[test]
fn invalid_provenance_semantics_do_not_claim_trailing_prose() {
    let body = "## Provenance import\n{\n  \"repository\": \"owner/repo\",\n  \"commit\": \"short\",\n  \"mappings\": [{\"destination\": \"vendor/\", \"source\": \"\"}],\n  \"adaptations\": []\n}\n";
    let error = validate_body_sections(body).unwrap_err().to_string();
    assert!(error.contains("full commit SHA"), "{error}");
    assert!(
        error.contains("\\\"commit\\\": \\\"short\\\"") || error.contains("\"commit\": \"short\""),
        "{error}"
    );
    assert!(error.contains("test-change-admission-v1.md"), "{error}");
    assert!(!error.contains("Trailing line"), "{error}");
}

#[test]
fn empty_second_mapping_destination_reports_its_line() {
    let body = "## Provenance import\n{\n\"repository\":\"owner/repo\",\n\"commit\":\"0123456789012345678901234567890123456789\",\n\"mappings\":[\n{\"destination\":\"vendor/\",\"source\":\"\"},\n{\"destination\":\"\",\"source\":\"other/\"}\n],\n\"adaptations\":[]\n}";
    let error = validate_body_sections(body).unwrap_err().to_string();
    assert_eq!(
        error
            .lines()
            .find(|line| line.starts_with("Offending line:")),
        Some("Offending line: {\"destination\":\"\",\"source\":\"other/\"}")
    );
}

#[test]
fn empty_destination_reports_selected_mapping_across_json_layouts() {
    for (mappings, expected) in [
        (
            "[{\"destination\":\"vendor/\",\"source\":\"\"},{\"destination\":\"\",\"source\":\"second/\"},\n{\"destination\":\"\",\"source\":\"third/\"}]",
            "Offending line: \"mappings\":[{\"destination\":\"vendor/\",\"source\":\"\"},{\"destination\":\"\",\"source\":\"second/\"},",
        ),
        (
            "[{\"destination\":\"vendor/\",\"source\":\"\"},\n{\"destination\":\n\"\",\"source\":\"second/\"}]",
            "Offending line: \"\",\"source\":\"second/\"}] ,",
        ),
    ] {
        let body = format!(
            "## Provenance import\n{{\n\"repository\":\"owner/repo\",\n\"commit\":\"0123456789012345678901234567890123456789\",\n\"mappings\":{mappings} ,\n\"adaptations\":[]\n}}"
        );
        let error = validate_body_sections(&body).unwrap_err().to_string();
        assert_eq!(
            error
                .lines()
                .find(|line| line.starts_with("Offending line:")),
            Some(expected)
        );
    }
}

#[test]
fn overlapping_mappings_report_the_conflicting_destination() {
    let body = "## Provenance import\n{\n\"repository\":\"owner/repo\",\n\"commit\":\"0123456789012345678901234567890123456789\",\n\"mappings\":[\n{\"destination\":\"vendor/\",\"source\":\"\"},\n{\"destination\":\"vendor/nested/\",\"source\":\"\"}\n],\n\"adaptations\":[]\n}";
    let error = validate_body_sections(body).unwrap_err().to_string();
    assert!(error.contains("must not overlap"), "{error}");
    assert!(error.contains("vendor/nested/"), "{error}");
}

#[test]
fn provenance_author_preflight_and_preview_agree_on_the_same_head() {
    let mut fixture = ImportFixture::new(1);
    let declaration = fixture
        .body
        .strip_prefix("## Provenance import\n")
        .unwrap()
        .trim();
    let corrected = format!("## Provenance import\n```json\n{declaration}\n```\n");
    for (body, accepted) in [
        (format!("{corrected}Extra prose here.\n"), false),
        (corrected, true),
    ] {
        fixture.body = body;
        assert_eq!(validate_body_sections(&fixture.body).is_ok(), accepted);
        assert_eq!(
            preview(
                &fixture,
                &fixture.ctx(),
                7,
                HEAD,
                nils_common::cli_contract::OutputFormat::Json,
                false
            )
            .is_ok(),
            accepted
        );
    }
}

#[test]
fn complete_large_identical_import_is_admitted_only_after_independent_confirmation() {
    let fixture = ImportFixture::new(625);
    assert!(
        fixture
            .files
            .iter()
            .map(|f| f["patch"].as_str().unwrap().len())
            .sum::<usize>()
            > 7_200_000
    );
    let (subject, binding, findings) = fixture.inspect().unwrap();
    assert!(findings.is_empty());
    assert!(binding.contains("sha256:"));
    assert!(
        !fixture
            .calls
            .borrow()
            .iter()
            .any(|call| call.contains("/compare/"))
    );
    assert_eq!(
        ensure(&fixture, &fixture.ctx(), 7, HEAD, "reviewer", "", None)
            .unwrap_err()
            .kind(),
        "test_changes_unconfirmed"
    );
    let report = format!(
        "Test changes confirmed: {} (forge-cli {})",
        digest(&subject, &binding),
        env!("CARGO_PKG_VERSION")
    );
    ensure(&fixture, &fixture.ctx(), 7, HEAD, "reviewer", &report, None).unwrap();
    assert_eq!(
        ensure(
            &fixture,
            &fixture.ctx(),
            7,
            HEAD,
            "contributor",
            &report,
            None
        )
        .unwrap_err()
        .kind(),
        "test_changes_unconfirmed"
    );
}

#[test]
fn declared_adaptation_remains_visible_and_needs_normal_declaration() {
    let mut fixture = ImportFixture::new(625);
    fixture.files[0]["sha"] = json!(ordinary_tests::blob_id("test.skip('contract', () => {});"));
    fixture.files[0]["patch"] = json!("@@ -0,0 +1 @@\n+test.skip('contract', () => {});");
    fixture.body = fixture.body.replace(
        "\"adaptations\":[]",
        "\"adaptations\":[\"vendor/tests/import0.test.ts\"]",
    );
    let (_, _, findings) = fixture.inspect().unwrap();
    assert_eq!(
        findings,
        vec![
            diff::Finding {
                path: "vendor/tests/import0.test.ts".into(),
                kind: "import-adaptation".into()
            },
            diff::Finding {
                path: "vendor/tests/import0.test.ts".into(),
                kind: "new-skip".into()
            }
        ]
    );
    assert_eq!(
        ensure(&fixture, &fixture.ctx(), 7, HEAD, "reviewer", "", None)
            .unwrap_err()
            .kind(),
        "test_changes_undeclared"
    );
}

#[test]
fn incomplete_provider_enumeration_and_upstream_tree_are_refused() {
    let mut fixture = ImportFixture::new(625);
    fixture.truncate = true;
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "test_changes_incomplete"
    );
    fixture.truncate = false;
    fixture.tree["truncated"] = json!(true);
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "provenance_import_incomplete"
    );
}

#[test]
fn wrong_upstream_commit_missing_blob_and_undeclared_adaptation_are_refused() {
    let mut fixture = ImportFixture::new(1);
    fixture.commit = BASE.into();
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "provenance_import_mismatch"
    );
    fixture.commit = UPSTREAM.into();
    fixture.tree["tree"] = json!([]);
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "provenance_import_mismatch"
    );
    fixture.tree["tree"] =
        json!([{"path":"tests/import0.test.ts","type":"blob","mode":"100644","sha":HEAD}]);
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "provenance_import_mismatch"
    );
}

#[test]
fn undeclared_large_import_keeps_existing_comparison_limits() {
    let mut fixture = ImportFixture::new(625);
    fixture.body.clear();
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "test_changes_limit_exceeded"
    );
}

#[test]
fn provenance_keeps_residual_file_and_byte_limits() {
    let mut fixture = ImportFixture::new(300);
    let paths: Vec<_> = fixture
        .files
        .iter()
        .map(|file| file["filename"].clone())
        .collect();
    fixture.body = fixture.body.replace(
        "\"adaptations\":[]",
        &format!("\"adaptations\":{}", json!(paths)),
    );
    for file in &mut fixture.files {
        file["sha"] = json!(ordinary_tests::blob_id(&"x".repeat(11_600)));
    }
    assert_limit(fixture.inspect().unwrap_err(), "file_count");
    let mut fixture = ImportFixture::new(1);
    fixture.files[0]["sha"] = json!(ordinary_tests::blob_id(&"x".repeat(4 * 1024 * 1024)));
    fixture.files[0]["patch"] = json!(format!("@@ -0,0 +1 @@\n+{}", "x".repeat(4 * 1024 * 1024)));
    fixture.body = fixture.body.replace(
        "\"adaptations\":[]",
        "\"adaptations\":[\"vendor/tests/import0.test.ts\"]",
    );
    assert_limit(fixture.inspect().unwrap_err(), "diff_bytes");
}

#[test]
fn duplicate_paths_missing_residual_patches_and_whole_hunk_truncation_fail_closed() {
    let mut fixture = ImportFixture::new(2);
    fixture.files[1] = fixture.files[0].clone();
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "test_changes_incomplete"
    );
    let mut fixture = ImportFixture::new(1);
    fixture.files[0]["status"] = json!("modified");
    fixture.files[0]["patch"] = Value::Null;
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "test_changes_incomplete"
    );
    fixture.files[0]["patch"] = json!("@@ -1 +1 @@\n-assert!(a);\n+assert!(b);");
    fixture.files[0]["deletions"] = json!(1);
    fixture.files[0]["additions"] = json!(2);
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "test_changes_incomplete"
    );
}

#[test]
fn existing_modified_and_deleted_tests_cannot_be_omitted_by_import_mappings() {
    let mut fixture = ImportFixture::new(2);
    fixture.files[0] = json!({"filename":"vendor/tests/import0.test.ts", "status":"modified",
        "sha":BLOB, "additions":1, "deletions":1, "patch":"@@ -1 +1 @@\n-assert(value === 42);\n+assert(value);"});
    fixture.files[1] = json!({"filename":"vendor/tests/import1.test.ts", "status":"removed",
        "sha":ordinary_tests::blob_id("// shared test helper"), "additions":0, "deletions":1, "patch":"@@ -1 +0,0 @@\n-// shared test helper"});
    fixture.images.add(
        &mut fixture.files[0],
        "assert(value === 42);",
        "assert(value);",
    );
    let (_, _, inspected) = comparison(&fixture, &fixture.ctx(), 7, HEAD).unwrap();
    let deleted = "vendor/tests/import1.test.ts";
    assert_eq!(inspected.before[deleted].source, "// shared test helper");
    assert!(!inspected.after.contains_key(deleted));
    assert_eq!(
        inspected.findings,
        vec![
            diff::Finding {
                path: "vendor/tests/import0.test.ts".into(),
                kind: "assertion-change".into()
            },
            diff::Finding {
                path: "vendor/tests/import1.test.ts".into(),
                kind: "deleted-test".into()
            }
        ]
    );
}

#[test]
fn verified_blob_and_declaration_changes_expire_confirmation() {
    let mut fixture = ImportFixture::new(1);
    let (subject, binding, _) = fixture.inspect().unwrap();
    let report = format!(
        "Test changes confirmed: {} (forge-cli {})",
        digest(&subject, &binding),
        env!("CARGO_PKG_VERSION")
    );
    let original = provenance::summary(&binding).unwrap()["manifest_digest"].clone();
    fixture.files[0]["sha"] = json!(HEAD);
    fixture.tree["tree"][0]["sha"] = json!(HEAD);
    let (_, binding, _) = fixture.inspect().unwrap();
    assert_ne!(
        provenance::summary(&binding).unwrap()["manifest_digest"],
        original
    );
    assert_eq!(
        ensure(&fixture, &fixture.ctx(), 7, HEAD, "reviewer", &report, None)
            .unwrap_err()
            .kind(),
        "test_changes_unconfirmed"
    );
    fixture.files[0]["sha"] = json!(BLOB);
    fixture.tree["tree"][0]["sha"] = json!(BLOB);
    fixture.body.push('\n');
    assert_eq!(
        ensure(&fixture, &fixture.ctx(), 7, HEAD, "reviewer", &report, None)
            .unwrap_err()
            .kind(),
        "test_changes_unconfirmed"
    );
}

#[test]
fn invalid_or_example_declarations_cannot_activate_an_import_exemption() {
    let mut fixture = ImportFixture::new(1);
    let original = fixture.body.clone();
    fixture.files[0]["sha"] = json!(ordinary_tests::blob_id(&"x".repeat(11_600)));
    fixture.body = format!("```markdown\n{original}```\n");
    fixture.inspect().unwrap();
    assert!(
        fixture
            .calls
            .borrow()
            .iter()
            .any(|call| call.contains("/files?"))
    );
    for body in [
        original.repeat(2),
        original.replace(UPSTREAM, "main"),
        original.replace("vendor/", "../vendor/"),
        original.replace("acme/upstream", "acme/upstream?ref=main"),
        original.replace(
            "\"source\":\"\"}",
            "\"source\":\"\"},{\"destination\":\"vendor/tests/\",\"source\":\"\"}",
        ),
    ] {
        fixture.body = body;
        assert_eq!(
            fixture.inspect().unwrap_err().kind(),
            "provenance_import_invalid"
        );
    }
}

fn added_fixture(count: usize) -> ImportFixture {
    let mut fixture = ImportFixture::new(count);
    fixture.tree["tree"] = json!([]);
    let sha = ordinary_tests::blob_id(&"x".repeat(11_600));
    for file in &mut fixture.files {
        file["sha"] = json!(sha);
    }
    let paths: Vec<_> = fixture
        .files
        .iter()
        .map(|file| file["filename"].clone())
        .collect();
    fixture.body = fixture.body.replace(
        "\"adaptations\":[]",
        &format!("\"adaptations\":[],\"additions\":{}", json!(paths)),
    );
    fixture
}

#[test]
fn declared_additions_retain_skip_detection_patch_completeness_and_residual_limits() {
    let mut fixture = added_fixture(1);
    fixture.files[0]["sha"] = json!(ordinary_tests::blob_id("test.skip('contract', () => {});"));
    fixture.files[0]["patch"] = json!("@@ -0,0 +1 @@\n+test.skip('contract', () => {});");
    let (_, _, findings) = fixture.inspect().unwrap();
    assert_eq!(
        findings,
        vec![
            diff::Finding {
                path: "vendor/tests/import0.test.ts".into(),
                kind: "import-addition".into()
            },
            diff::Finding {
                path: "vendor/tests/import0.test.ts".into(),
                kind: "new-skip".into()
            },
        ]
    );
    fixture.files[0]["patch"] = Value::Null;
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "test_changes_incomplete"
    );
    fixture.files[0]["sha"] = json!(ordinary_tests::blob_id(&"x".repeat(4 * 1024 * 1024)));
    fixture.files[0]["patch"] = json!(format!("@@ -0,0 +1 @@\n+{}", "x".repeat(4 * 1024 * 1024)));
    assert_limit(fixture.inspect().unwrap_err(), "diff_bytes");
    assert_limit(added_fixture(300).inspect().unwrap_err(), "file_count");
}

#[test]
fn additions_must_be_exact_unique_new_mapped_paths_not_adaptations() {
    let original = added_fixture(1).body;
    for body in [
        original.replace(
            "\"additions\":[\"vendor/tests/import0.test.ts\"]",
            "\"additions\":[\"vendor/tests/import0.test.ts\",\"vendor/tests/import0.test.ts\"]",
        ),
        original.replace(
            "\"additions\":[\"vendor/tests/import0.test.ts\"]",
            "\"additions\":[\"outside/NOTICE.txt\"]",
        ),
        original.replace(
            "\"additions\":[\"vendor/tests/import0.test.ts\"]",
            "\"additions\":[\"vendor/../NOTICE.txt\"]",
        ),
        original.replace(
            "\"adaptations\":[]",
            "\"adaptations\":[\"vendor/tests/import0.test.ts\"]",
        ),
    ] {
        let mut fixture = added_fixture(1);
        fixture.body = body;
        assert_eq!(
            fixture.inspect().unwrap_err().kind(),
            "provenance_import_invalid"
        );
    }
    let mut fixture = added_fixture(1);
    fixture.body = fixture.body.replace("import0.test.ts", "missing.test.ts");
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "provenance_import_mismatch"
    );
    let mut fixture = added_fixture(1);
    fixture.tree["tree"] =
        json!([{"path":"tests/import0.test.ts","type":"blob","mode":"100644","sha":BLOB}]);
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "provenance_import_mismatch"
    );
    let mut fixture = added_fixture(1);
    fixture.files[0]["status"] = json!("modified");
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "provenance_import_mismatch"
    );
}

#[test]
fn systemd_escaped_mount_deletion_alongside_deleted_test_requires_declaration() {
    let mut fixture = ImportFixture::new(0);
    fixture.body.clear();
    fixture.files = vec![
        json!({
            "filename": r"units/opt-example\x2ddata.mount", "status": "removed",
            "sha": BLOB, "additions": 0, "deletions": 1,
            "patch": "@@ -1 +0,0 @@\n-[Unit]\n"
        }),
        json!({
            "filename": "units/opt-example-data.mount", "status": "removed",
            "sha": BLOB, "additions": 0, "deletions": 1,
            "patch": "@@ -1 +0,0 @@\n-[Unit]\n"
        }),
        json!({
            "filename": "tests/contract.test.ts", "status": "removed",
            "sha": ordinary_tests::blob_id("assert(value === 42);"), "additions": 0, "deletions": 1,
            "patch": "@@ -1 +0,0 @@\n-assert(value === 42);\n"
        }),
    ];
    let (_, _, findings) = fixture.inspect().unwrap();
    assert_eq!(
        findings,
        vec![
            diff::Finding {
                path: "tests/contract.test.ts".into(),
                kind: "assertion-change".into()
            },
            diff::Finding {
                path: "tests/contract.test.ts".into(),
                kind: "deleted-test".into()
            },
        ]
    );
    assert!(
        preview(
            &fixture,
            &fixture.ctx(),
            7,
            HEAD,
            nils_common::cli_contract::OutputFormat::Json,
            true
        )
        .is_ok()
    );
    assert_eq!(
        ensure(&fixture, &fixture.ctx(), 7, HEAD, "reviewer", "", None)
            .unwrap_err()
            .kind(),
        "test_changes_undeclared"
    );
}

#[test]
fn systemd_escape_decoding_to_separator_is_rejected_from_comparison() {
    let mut fixture = ImportFixture::new(0);
    fixture.body.clear();
    fixture.files = vec![json!({
        "filename": r"units/opt-example\x2fdata.mount", "status": "removed",
        "sha": BLOB, "additions": 0, "deletions": 1,
        "patch": "@@ -1 +0,0 @@\n-[Unit]\n"
    })];
    assert_eq!(
        fixture.inspect().unwrap_err().kind(),
        "test_changes_limit_exceeded"
    );
}

fn declaration_with_adaptation(path: &str) -> String {
    let declaration = json!({
        "repository": "owner/repo",
        "commit": "0123456789012345678901234567890123456789",
        "mappings": [{"destination": "vendor/", "source": ""}],
        "adaptations": [path],
    });
    format!("## Provenance import\n{declaration}\n")
}

#[test]
fn ambiguous_backslash_declarations_are_rejected_but_hex_escapes_are_exact() {
    assert!(
        validate_body_sections(&declaration_with_adaptation(
            r"vendor/opt-example\x2ddata.mount"
        ))
        .is_ok()
    );
    for path in [
        r"vendor\opt-example.mount",
        r"vendor/opt-example\x2fdata.mount",
        r"vendor/opt-example\x5cdata.mount",
        r"vendor/opt-example\x2edata.mount",
        r"vendor/opt-example\xZZdata.mount",
        r"vendor/opt-example\x2.mount",
        r"vendor/opt-example\xg1data.mount",
        r"vendor/opt-example\x20data.mount",
        r"vendor/opt-example\data.mount",
    ] {
        assert_eq!(
            validate_body_sections(&declaration_with_adaptation(path))
                .unwrap_err()
                .kind(),
            "provenance_import_invalid",
            "path {path:?} must be rejected"
        );
    }
}
