use super::*;
use pretty_assertions::{assert_eq, assert_ne};

#[path = "declaration_tests.rs"]
mod declaration_tests;
#[path = "key_tests.rs"]
mod key_tests;
#[path = "movement_tests.rs"]
mod movement_tests;
#[path = "ordinary_tests.rs"]
mod ordinary_tests;
#[path = "provenance_tests.rs"]
mod provenance_tests;

#[test]
fn comparison_rejects_repeated_rename_source() {
    let patch = "diff --git a/src/review.rs b/docs/a.md\nrename from src/review.rs\nrename to docs/a.md\n\
                 diff --git a/src/review.rs b/docs/b.md\nrename from src/review.rs\nrename to docs/b.md\n";
    let runner = ComparisonRunner::new(patch, [subject(HEAD, BASE, ""), subject(HEAD, BASE, "")]);
    let comparison = read_subject(&runner, &context(), 1).unwrap();
    assert!(
        provenance::files(&runner, &context(), 1, &comparison, true).is_err(),
        "two renames from one source cannot prove a complete comparison"
    );
}

fn patch(path: &str, before: &str, after: &str) -> String {
    let old = before.lines().count();
    let new = after.lines().count();
    let lines = before
        .lines()
        .map(|l| format!("-{l}\n"))
        .chain(after.lines().map(|l| format!("+{l}\n")))
        .collect::<String>();
    format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,{old} +1,{new} @@\n{lines}"
    )
}

fn kinds(patch: &str) -> Vec<String> {
    diff::detect(patch)
        .unwrap()
        .iter()
        .map(|f| f.kind.clone())
        .collect()
}

#[test]
fn detects_deleted_files_cases_inline_tests_and_weakened_multiline_assertions() {
    let deleted = "diff --git a/tests/test_old.py b/tests/test_old.py\ndeleted file mode 100644\n--- a/tests/test_old.py\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-def test_old():\n-    assert value == 42\n";
    assert_eq!(kinds(deleted), vec!["assertion-change", "deleted-test"]);
    assert_eq!(
        kinds(&patch("src/lib.rs", "#[test]\nfn contract() {}", "")),
        vec!["deleted-test:contract"]
    );
    assert_eq!(
        kinds(&patch(
            "sample_test.go",
            "func TestContract(t *testing.T) {}",
            ""
        )),
        vec!["deleted-test:TestContract"]
    );
    assert_eq!(
        kinds(&patch("tests/api.test.ts", "it('contract', () => {});", "")),
        vec!["deleted-test:it('contract'"]
    );
    assert_eq!(
        kinds(&patch(
            "src/lib.rs",
            "assert_eq!(\n result,\n 42\n);",
            "assert!(result.is_some());"
        )),
        vec!["assertion-change"]
    );
    assert_eq!(
        kinds(&patch(
            "tests/test_sample.py",
            "assert result == 42",
            "assert result is not None"
        )),
        vec!["assertion-change"]
    );
}

#[test]
fn flags_supported_new_skip_markers() {
    for (path, marker) in [
        ("src/lib.rs", "#[ignore]"),
        ("scripts/test-api.sh", "skip 'unavailable'"),
        ("tests/runner.sh", "exit 77"),
        ("tests/test_api.py", "@pytest.mark.skipif(True)"),
        ("tests/test_api.py", "@pytest.mark.xfail"),
        ("tests/conftest.py", "collect_ignore = ['test_api.py']"),
        ("tests/conftest.py", "collect_ignore_glob = ['*']"),
        (
            "tests/conftest.py",
            "def pytest_ignore_collect(path): return True",
        ),
        (
            "tests/conftest.py",
            "def pytest_collection_modifyitems(items): pass",
        ),
        ("tests/test_api.py", "__test__ = False"),
        ("tests/test_api.py", "pytest.importorskip('api')"),
        ("tests/test_api.py", "raise unittest.SkipTest('pending')"),
        ("api.test.ts", "test.skip('contract', () => {});"),
        ("api_test.go", "t.Skip(\"pending\")"),
        ("ApiTest.java", "@Disabled"),
    ] {
        assert!(
            kinds(&patch(path, "", marker))
                .iter()
                .any(|kind| kind == "new-skip"),
            "{marker}"
        );
    }
}

#[test]
fn skip_markers_require_standalone_identifiers() {
    for line in [
        "sys.exit(1)",
        "raise SystemExit(2)",
        "os._exit(0)",
        "sys.dont_write_bytecode = True",
        "prefix_xit('contract')",
        "$xit('contract')",
        "éxit('contract')",
        "myit.skip('contract')",
        "mytest.skip('contract')",
        "mydescribe.skip('contract')",
        "prefix_xtest('contract')",
        "prefix_xdescribe('contract')",
    ] {
        assert_eq!(
            kinds(&patch("tests/test_sample.py", "", line)),
            Vec::<&str>::new(),
            "{line}"
        );
    }
    for line in [
        "xit('contract')",
        "it.skip('contract')",
        "xdescribe('contract')",
        "xtest('contract')",
        "test.skip('contract')",
        "describe.skip('contract')",
        "return xit ('contract')",
        "await it . skip ('contract')",
        "{ xdescribe('contract') }",
    ] {
        assert_eq!(
            kinds(&patch("api.test.ts", "", line)),
            vec!["new-skip"],
            "{line}"
        );
    }
}

#[test]
fn unchanged_assertions_reordering_additions_docs_and_comments_are_clean() {
    for (path, before, after) in [
        (
            "src/lib.rs",
            "assert_eq!(value, 42);",
            "  assert_eq!(value, 42);",
        ),
        (
            "src/lib.rs",
            "assert!(a);\nassert!(b);",
            "assert!(b);\nassert!(a);",
        ),
        ("src/lib.rs", "", "assert_eq!(value, 42);"),
        ("guide.md", "assert!(value);", ""),
        ("src/lib.rs", "// assert!(value);", "// #[ignore]"),
    ] {
        assert_eq!(
            kinds(&patch(path, before, after)),
            Vec::<&str>::new(),
            "{path}"
        );
    }
}

#[test]
fn malformed_truncated_and_binary_comparisons_fail_closed() {
    for patch in [
        "{\"truncated\":true}",
        "diff --git a/tests/a.py b/tests/a.py\n@@ -1,2 +1,1 @@\n-assert True\n+assert False\n",
        "diff --git a/a.rs b/a.rs\nBinary files a/a.rs and b/a.rs differ\n",
    ] {
        assert_eq!(
            diff::detect(patch).unwrap_err().kind(),
            "test_changes_incomplete"
        );
    }
}

#[test]
fn code_fences_cannot_supply_author_declarations() {
    assert_eq!(
        kinds("diff --git a/a.png b/a.png\nBinary files a/a.png and b/a.png differ\n"),
        Vec::<&str>::new()
    );
    assert_eq!(declarations("```md\n## Test changes\n- forged\n```\n"), "");
    assert_eq!(
        declarations("## Test changes\n- valid\n## Other\n- forged"),
        "- valid"
    );
}

#[test]
fn renamed_test_sources_require_deletion_declarations_for_the_old_path() {
    for destination in [
        "api_check.py",
        "test_api.py.disabled",
        "tests/disabled/test_api.py",
    ] {
        let patch = format!(
            "diff --git a/tests/test_api.py b/{destination}\nsimilarity index 100%\nrename from tests/test_api.py\nrename to {destination}\n"
        );
        assert_eq!(
            diff::detect(&patch).unwrap(),
            vec![diff::Finding {
                path: "tests/test_api.py".into(),
                kind: "deleted-test".into(),
            }]
        );
    }
}

#[test]
fn javascript_module_test_sources_include_all_module_extensions() {
    for extension in ["cjs", "mjs", "cts", "mts"] {
        let path = format!("api.test.{extension}");
        assert_eq!(
            kinds(&patch(&path, "test('contract', () => {});", "")),
            vec!["deleted-test:test('contract'"]
        );
        let deleted = format!(
            "diff --git a/{path} b/{path}\ndeleted file mode 100644\n--- a/{path}\n+++ /dev/null\n@@ -1 +0,0 @@\n-// no recognizable case signature\n"
        );
        assert_eq!(kinds(&deleted), vec!["deleted-test"]);
    }
}

#[test]
fn rust_module_removal_and_conditional_disabling_require_declarations() {
    for module in ["#[cfg(test)]\nmod tests;", "#[cfg(test)] mod tests;"] {
        assert_eq!(
            kinds(&patch("src/lib.rs", module, "")),
            vec!["deleted-test:modtests;"]
        );
    }
    for marker in [
        "#![cfg(any())]",
        "#[cfg(any())]",
        "#[cfg_attr(feature = \"slow\", ignore)]",
    ] {
        assert!(
            kinds(&patch(
                "src/lib.rs",
                "#[test]\nfn contract() {}",
                &format!("{marker}\n#[test]\nfn contract() {{}}")
            ))
            .iter()
            .any(|kind| kind == "new-skip"),
            "{marker}"
        );
    }
}

#[test]
fn deleted_test_file_without_case_signature_is_still_a_deleted_test() {
    assert_eq!(
        kinds(
            "diff --git a/tests/helper.rs b/tests/helper.rs\ndeleted file mode 100644\n--- a/tests/helper.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-// shared test setup\n"
        ),
        vec!["deleted-test"]
    );
}

#[test]
fn a_truncated_middle_file_cannot_be_hidden_by_a_complete_last_file() {
    let truncated =
        "diff --git a/tests/a.rs b/tests/a.rs\n@@ -1,2 +1,1 @@\n-assert!(a);\n+assert!(b);\n";
    assert_eq!(
        diff::detect(&format!(
            "{truncated}{}",
            patch("src/lib.rs", "", "fn f() {}")
        ))
        .unwrap_err()
        .kind(),
        "test_changes_incomplete"
    );
}

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const BODY: &str = "## Test changes\n- tests/sample.rs | assertion-change | Replacement retains the supported contract.";

struct ComparisonRunner {
    subjects: std::cell::RefCell<std::collections::VecDeque<serde_json::Value>>,
    files: Vec<serde_json::Value>,
    images: ordinary_tests::Images,
}

fn context() -> ProviderContext {
    ProviderContext {
        provider: crate::provider::Provider::GitHub,
        host: "github.com".into(),
        source: crate::provider::DetectionSource::Flag,
        repo: Some("acme/widgets".into()),
    }
}

impl ComparisonRunner {
    fn new(patch: &str, subjects: [serde_json::Value; 2]) -> Self {
        let mut files = ordinary_tests::files(patch);
        let mut images = ordinary_tests::Images::default();
        for file in &mut files {
            if file["status"] != "modified" {
                continue;
            }
            let Some(patch) = file["patch"].as_str() else {
                continue;
            };
            let side = |prefix| {
                patch
                    .lines()
                    .filter_map(|line| line.strip_prefix(prefix).or_else(|| line.strip_prefix(' ')))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let (before, after) = (side('-'), side('+'));
            images.add(file, &before, &after);
        }
        Self {
            subjects: std::cell::RefCell::new(subjects.into()),
            files,
            images,
        }
    }
}

fn subject(head: &str, base: &str, body: &str) -> serde_json::Value {
    serde_json::json!({"head": head, "base": base, "author": "contributor", "body": body})
}

impl BackendRunner for ComparisonRunner {
    fn run(&self, call: &BackendCall) -> Result<crate::backend::BackendSuccess, ForgeError> {
        let argv = call.plan_argv();
        // No batched image read: every image takes the per-file read.
        if argv.iter().any(|arg| arg == "graphql") {
            return Err(error("test_changes_incomplete", "no image batch", None));
        }
        let endpoint = argv.iter().find(|s| s.starts_with("repos/")).unwrap();
        let stdout = if endpoint.contains("/files?") {
            ordinary_tests::page(&self.files, endpoint, &argv).to_string()
        } else if let Some(response) = self.images.response(endpoint) {
            response.to_string()
        } else if endpoint.contains("/contents/") || endpoint.contains("/git/blobs/") {
            return Err(error("test_changes_incomplete", "missing fixture", None));
        } else {
            let mut subject = self
                .subjects
                .borrow_mut()
                .pop_front()
                .expect("unexpected metadata read");
            subject["changed_files"] = serde_json::json!(self.files.len());
            subject.to_string()
        };
        Ok(crate::backend::BackendSuccess {
            stdout,
            stderr: String::new(),
        })
    }
}

fn admit(
    first: serde_json::Value,
    second: serde_json::Value,
    patch: &str,
    report: &str,
) -> Result<(), ForgeError> {
    let runner = ComparisonRunner::new(patch, [first, second]);
    ensure(
        &runner,
        &context(),
        7,
        HEAD,
        "independent-reviewer",
        report,
        None,
    )
    .map(drop)
}

fn assertion_patch() -> String {
    patch(
        "tests/sample.rs",
        "assert_eq!(value, 42);",
        "assert!(value > 0);",
    )
}

fn confirmation(patch: &str, base: &str, head: &str, body: &str) -> String {
    let runner = ComparisonRunner::new(
        patch,
        [subject(HEAD, BASE, body), subject(HEAD, BASE, body)],
    );
    let (_, patch, _) = comparison(&runner, &context(), 7, HEAD).unwrap();
    format!(
        "Test changes confirmed: {} (forge-cli {})",
        sha256_digest(format!("{base}\n{head}\n{patch}\n{}", declarations(body)).as_bytes()),
        env!("CARGO_PKG_VERSION")
    )
}

#[test]
fn confirmation_from_another_detector_version_reports_version_skew() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let report = "Test changes confirmed: sha256:older-digest (forge-cli 1.44.0)";
    let error = admit(metadata.clone(), metadata, &patch, report).unwrap_err();
    assert!(error.kind() == "test_changes_version_mismatch");
    let diagnostic = format!("{error:?}");
    assert!(diagnostic.contains("1.44.0"));
    assert!(diagnostic.contains(env!("CARGO_PKG_VERSION")));
    assert!(diagnostic.contains("preview"));
}

#[test]
fn malformed_confirmation_line_is_unconfirmed_not_version_skew() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let report = "Test changes confirmed: not-a-digest (forge-cli 1.44.0)";
    let error = admit(metadata.clone(), metadata, &patch, report).unwrap_err();
    assert_eq!(error.kind(), "test_changes_unconfirmed");
}

#[test]
fn markdown_list_item_confirmations_are_accepted() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let confirmed = confirmation(&patch, BASE, HEAD, BODY);
    for report in [
        format!("- {confirmed}"),
        format!("* {confirmed}"),
        format!("  - {confirmed}"),
        format!("## Review Report\n\n- Lens verdict: pass\n- {confirmed}\n"),
    ] {
        admit(metadata.clone(), metadata.clone(), &patch, &report)
            .unwrap_or_else(|error| panic!("{report}: {error:?}"));
    }
}

#[test]
fn wrong_digest_and_detector_skew_inside_list_items_do_not_confirm() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let wrong = format!(
        "- Test changes confirmed: sha256:{} (forge-cli {})",
        "0".repeat(64),
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        admit(metadata.clone(), metadata.clone(), &patch, &wrong)
            .unwrap_err()
            .kind(),
        "test_changes_unconfirmed"
    );
    let skewed = confirmation(&patch, BASE, HEAD, BODY).replace(
        &format!("(forge-cli {})", env!("CARGO_PKG_VERSION")),
        "(forge-cli 1.46.0)",
    );
    assert_eq!(
        admit(metadata.clone(), metadata, &patch, &format!("- {skewed}"))
            .unwrap_err()
            .kind(),
        "test_changes_version_mismatch"
    );
}

#[test]
fn near_miss_confirmations_report_their_placement_and_line() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let confirmed = confirmation(&patch, BASE, HEAD, BODY);
    let (marker, version) = confirmed
        .split_once(" (forge-cli ")
        .map(|(marker, rest)| (marker.to_string(), format!(" (forge-cli {rest}")))
        .expect("confirmation carries its version");
    // The three observed near-miss shapes: the current digest is present but
    // embedded in other text on the line, so the strict line parse skips it.
    let shapes = [
        format!("- Evidence reviewed: {marker} (three declared reasons checked; see rows)"),
        format!("- Evidence reviewed: {marker}{version}; the three declared reasons are covered"),
        format!("- Test changes: three rows reviewed; no assertion weakened. {marker}{version}"),
    ];
    for (index, shape) in shapes.iter().enumerate() {
        let report = format!("# Review report\n\n- Lens verdict: pass\n{shape}\n");
        let error = admit(metadata.clone(), metadata.clone(), &patch, &report).unwrap_err();
        assert_eq!(error.kind(), "test_changes_unconfirmed");
        let diagnostic = format!("{error:?}");
        assert!(
            diagnostic.contains("on its own line"),
            "shape {index}: placement hint missing: {diagnostic}"
        );
        assert!(
            diagnostic.contains("inside other text on line 4"),
            "shape {index}: near-miss diagnostic missing: {diagnostic}"
        );
    }
}

#[test]
fn single_list_marker_boundary_rejects_other_prefix_forms() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let confirmed = confirmation(&patch, BASE, HEAD, BODY);
    let test_only_body = format!(
        "{BODY}\n\n## Test-only evidence\n\
         - Base command `cargo test base` pass\n\
         - Added coverage command `cargo test added` pass\n\
         - Mutation command `cargo test mutation` pass"
    );
    let test_only = subject(HEAD, BASE, &test_only_body);
    // The test-only digest also binds the evidence section, so derive the
    // confirmation through the same production comparison and digest path
    // that ensure() admits against.
    let test_only_confirmed = {
        let runner = ComparisonRunner::new(&patch, [test_only.clone(), test_only.clone()]);
        let (reviewed, comparison_patch, _) = comparison(&runner, &context(), 7, HEAD).unwrap();
        format!(
            "Test changes confirmed: {} (forge-cli {})",
            digest(&reviewed, &comparison_patch),
            env!("CARGO_PKG_VERSION")
        )
    };
    let reproduced = test_only_confirmed
        .strip_prefix("Test changes confirmed: ")
        .and_then(|rest| rest.split_once(" (forge-cli "))
        .map(|(digest, _)| digest)
        .expect("confirmation carries its digest");
    let control = format!("{test_only_confirmed}\nTest-only evidence reproduced: {reproduced}\n");
    admit(test_only.clone(), test_only.clone(), &patch, &control)
        .unwrap_or_else(|error| panic!("control report rejected: {error:?}"));
    for prefix in [
        "-- ", "+ ", "> ", "> - ", "1. ", "-", "- - ", "* - ", "- * ",
    ] {
        assert_eq!(
            admit(
                metadata.clone(),
                metadata.clone(),
                &patch,
                &format!("{prefix}{confirmed}")
            )
            .unwrap_err()
            .kind(),
            "test_changes_unconfirmed",
            "confirmation with prefix {prefix:?}"
        );
        let report =
            format!("{test_only_confirmed}\n{prefix}Test-only evidence reproduced: {reproduced}\n");
        assert_eq!(
            admit(test_only.clone(), test_only.clone(), &patch, &report)
                .unwrap_err()
                .kind(),
            "test_changes_unconfirmed",
            "reproduction with prefix {prefix:?}"
        );
    }
}

#[test]
fn confirmation_from_previous_detector_requires_reconfirmation() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let current = confirmation(&patch, BASE, HEAD, BODY);
    for version in ["1.46.0", "1.47.0"] {
        let other = current.replace(
            &format!("(forge-cli {})", env!("CARGO_PKG_VERSION")),
            &format!("(forge-cli {version})"),
        );
        assert_ne!(current, other);
        assert_eq!(
            admit(metadata.clone(), metadata.clone(), &patch, &other)
                .unwrap_err()
                .kind(),
            "test_changes_version_mismatch"
        );
    }
}

#[test]
fn confirmation_binds_the_patch_head_and_base() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let confirmed = confirmation(&patch, BASE, HEAD, BODY);
    admit(metadata.clone(), metadata.clone(), &patch, &confirmed).unwrap();
    for (patch, base, head) in [
        (patch.replace("value > 0", "value >= 0"), BASE, HEAD),
        (
            patch.clone(),
            "cccccccccccccccccccccccccccccccccccccccc",
            HEAD,
        ),
        (
            patch.clone(),
            BASE,
            "dddddddddddddddddddddddddddddddddddddddd",
        ),
    ] {
        let stale = confirmation(&patch, base, head, BODY);
        assert_eq!(
            admit(
                metadata.clone(),
                metadata.clone(),
                &assertion_patch(),
                &stale
            )
            .unwrap_err()
            .kind(),
            "test_changes_unconfirmed"
        );
    }
}

#[test]
fn admission_rejects_head_mismatch_and_every_metadata_reread_drift() {
    let patch = assertion_patch();
    let metadata = subject(HEAD, BASE, BODY);
    let report = confirmation(&patch, BASE, HEAD, BODY);
    let wrong_head = subject(BASE, BASE, BODY);
    assert_eq!(
        admit(wrong_head.clone(), wrong_head, &patch, &report)
            .unwrap_err()
            .kind(),
        "test_changes_incomplete"
    );
    for field in ["head", "base", "author", "body"] {
        let mut changed = metadata.clone();
        changed[field] = serde_json::json!("changed");
        assert_eq!(
            admit(metadata.clone(), changed, &patch, &report)
                .unwrap_err()
                .kind(),
            "test_changes_incomplete",
            "{field}"
        );
    }
}

#[test]
fn declarations_must_match_kind_and_minimum_reason_length() {
    let patch = assertion_patch();
    for body in [
        BODY.replace("assertion-change", "deleted-test"),
        BODY.replace("Replacement retains the supported contract.", "too short"),
    ] {
        let metadata = subject(HEAD, BASE, &body);
        assert_eq!(
            admit(
                metadata.clone(),
                metadata,
                &patch,
                &confirmation(&patch, BASE, HEAD, &body)
            )
            .unwrap_err()
            .kind(),
            "test_changes_undeclared"
        );
    }
}

#[test]
fn standalone_none_is_an_empty_declaration_but_never_covers_findings() {
    for body in [
        "## Test changes\nNone.\n",
        "## Test changes\n\n  None.  \n\n",
        "## Test changes\n\n",
    ] {
        validate_declarations(body).unwrap();
        let metadata = subject(HEAD, BASE, body);
        admit(metadata.clone(), metadata.clone(), "", "").unwrap();
        assert_eq!(
            admit(metadata.clone(), metadata, &assertion_patch(), "")
                .unwrap_err()
                .kind(),
            "test_changes_undeclared"
        );
    }
    for declaration in [
        "None",
        "none.",
        "None.\nNone.",
        "None.\nprose",
        "None.\n- tests/sample.rs | assertion-change | Replacement retains the supported contract.",
    ] {
        assert!(
            validate_declarations(&format!("## Test changes\n{declaration}\n")).is_err(),
            "{declaration}"
        );
    }
}

fn assert_limit(error: ForgeError, limit: &str) {
    assert_eq!(error.kind(), "test_changes_limit_exceeded");
    let ForgeError::Validation {
        detail: Some(detail),
        ..
    } = error
    else {
        panic!("expected validation details")
    };
    assert!(detail.contains("\"retryable\":false"), "{detail}");
    assert!(detail.contains(limit), "{detail}");
    assert!(detail.contains("split"), "{detail}");
}

#[test]
fn deterministic_diff_limits_are_non_retryable_and_name_recovery() {
    let file =
        "diff --git a/asset.png b/asset.png\nBinary files a/asset.png and b/asset.png differ\n";
    diff::detect(&file.repeat(299)).unwrap();
    assert_limit(diff::detect(&file.repeat(300)).unwrap_err(), "file_count");
    let mut large = "diff --git a/a.rs b/a.rs\n".to_string();
    large.push_str(&" ".repeat(4 * 1024 * 1024 - large.len()));
    diff::detect(&large).unwrap();
    large.push(' ');
    assert_limit(diff::detect(&large).unwrap_err(), "diff_bytes");
    for path in [
        "\"a/tests/space name.rs\"",
        "a/tests/a.rs\t",
        "a/tests/é.rs",
        "a/tests/a|b.rs",
    ] {
        assert_limit(
            diff::detect(&format!(
                "diff --git a/tests/a.rs b/tests/a.rs\n--- {path}\n"
            ))
            .unwrap_err(),
            "path_bytes",
        );
    }
}

#[test]
fn fifty_declared_and_confirmed_file_kind_pairs_are_admitted() {
    let patch = (0..50)
        .map(|n| patch(&format!("tests/sample{n}.rs"), "assert!(value);", ""))
        .collect::<String>();
    let rows = (0..50)
        .map(|n| {
            format!(
                "- tests/sample{n}.rs | assertion-change | Replacement retains the supported contract.\n"
            )
        })
        .collect::<String>();
    let body = format!("## Test changes\n{rows}");
    let metadata = subject(HEAD, BASE, &body);
    assert_eq!(diff::detect(&patch).unwrap().len(), 50);
    admit(
        metadata.clone(),
        metadata,
        &patch,
        &confirmation(&patch, BASE, HEAD, &body),
    )
    .unwrap();
}

#[test]
fn git_quoted_headers_are_non_retryable_path_limits() {
    assert_limit(
        diff::detect("diff --git \"a/tests/space name.rs\" \"b/tests/space name.rs\"\n")
            .unwrap_err(),
        "path_bytes",
    );
}

#[test]
fn a_rename_with_only_a_quoted_destination_is_a_non_retryable_path_limit() {
    assert_limit(diff::detect("diff --git a/tests/sample.rs \"b/tests/space name.rs\"\nsimilarity index 100%\nrename from tests/sample.rs\nrename to tests/space name.rs\n").unwrap_err(), "path_bytes");
}

#[test]
fn declaration_reason_at_minimum_length_is_admitted() {
    let body = "## Test changes\n- tests/sample.rs | assertion-change | Exactly12chr\n";
    let metadata = subject(HEAD, BASE, body);
    admit(
        metadata.clone(),
        metadata,
        &assertion_patch(),
        &confirmation(&assertion_patch(), BASE, HEAD, body),
    )
    .unwrap();
}

#[test]
fn committed_declaration_file_covers_findings() {
    let body = "## Test changes\nDeclaration file: declarations.txt";
    let content =
        "- tests/sample.rs | assertion-change | Replacement retains the supported contract.";
    let make_runner = || file_runner(&assertion_patch(), body, Some(content));
    let (subject, patch, _) = comparison(&make_runner(), &context(), 7, HEAD).unwrap();
    let confirmation = format!(
        "Test changes confirmed: {} (forge-cli {})",
        sha256_digest(
            format!(
                "{}\n{}\n{}\n{}\n{}",
                subject.base,
                subject.head,
                patch,
                declarations(body),
                content
            )
            .as_bytes()
        ),
        env!("CARGO_PKG_VERSION")
    );
    assert!(
        ensure(
            &make_runner(),
            &context(),
            7,
            HEAD,
            "reviewer",
            &confirmation,
            None
        )
        .is_ok()
    );
}

fn file_runner(patch: &str, body: &str, contents: Option<&str>) -> ComparisonRunner {
    let metadata = subject(HEAD, BASE, body);
    let mut runner = ComparisonRunner::new(patch, [metadata.clone(), metadata]);
    let mut file = serde_json::json!({"filename":"declarations.txt", "status":"added", "sha":HEAD, "additions":1, "deletions":0, "patch":"@@ -0,0 +1,1 @@\n+declaration"});
    if let Some(contents) = contents {
        runner.images.add(&mut file, "", contents);
    }
    runner.files.push(file);
    runner
}

#[test]
fn file_declarations_fail_closed_and_confirmation_tracks_contents() {
    let body = "## Test changes\nDeclaration file: declarations.txt";
    let original =
        "- tests/sample.rs | assertion-change | Replacement retains the supported contract.";
    let patch = assertion_patch();
    let (subject, binding, inspected) = comparison(
        &file_runner(&patch, body, Some(original)),
        &context(),
        7,
        HEAD,
    )
    .unwrap();
    validate_subject(&subject, &inspected.findings).unwrap();
    let report = format!(
        "Test changes confirmed: {} (forge-cli {})",
        digest(&subject, &binding),
        env!("CARGO_PKG_VERSION")
    );
    let changed =
        "- tests/sample.rs | assertion-change | Another concrete explanation for this change.";
    assert_eq!(
        ensure(
            &file_runner(&patch, body, Some(changed)),
            &context(),
            7,
            HEAD,
            "reviewer",
            &report,
            None
        )
        .unwrap_err()
        .kind(),
        "test_changes_unconfirmed"
    );
    for (body, contents, kind) in [
        (body, None, "test_changes_declaration_file_unavailable"),
        (
            body,
            Some("not a declaration row"),
            "test_changes_invalid_declaration_file",
        ),
        (
            "## Test changes\nDeclaration file: ../outside",
            None,
            "test_changes_invalid_declaration_file",
        ),
        (
            "## Test changes\nDeclaration file: /outside",
            None,
            "test_changes_invalid_declaration_file",
        ),
    ] {
        assert_eq!(
            comparison(&file_runner(&patch, body, contents), &context(), 7, HEAD)
                .unwrap_err()
                .kind(),
            kind
        );
    }
}

#[test]
fn file_and_body_rows_combine_and_large_file_is_supported() {
    let before = (0..500)
        .map(|i| format!("#[test]\nfn contract_{i}() {{}}\n"))
        .collect::<String>();
    let patch = patch("src/lib.rs", &before, "");
    let reason =
        "A replacement test preserves the contract and verifies the same observable behavior. "
            .repeat(2);
    let rows = (1..500)
        .map(|i| format!("- src/lib.rs | deleted-test:contract_{i} | {reason}\n"))
        .collect::<String>();
    assert!(rows.len() > 65_536);
    let body = format!(
        "## Test changes\nDeclaration file: declarations.txt\n- src/lib.rs | deleted-test:contract_0 | {reason}"
    );
    let (subject, binding, inspected) = comparison(
        &file_runner(&patch, &body, Some(&rows)),
        &context(),
        7,
        HEAD,
    )
    .unwrap();
    assert_eq!(inspected.findings.len(), 500);
    let report = format!(
        "Test changes confirmed: {} (forge-cli {})",
        digest(&subject, &binding),
        env!("CARGO_PKG_VERSION")
    );
    ensure(
        &file_runner(&patch, &body, Some(&rows)),
        &context(),
        7,
        HEAD,
        "reviewer",
        &report,
        None,
    )
    .unwrap();
}

#[test]
fn inherited_declaration_file_does_not_cover_new_findings() {
    let body = "## Test changes\nDeclaration file: declarations.txt";
    let contents =
        "- tests/sample.rs | assertion-change | Replacement retains the supported contract.";
    let mut runner = file_runner(&assertion_patch(), body, Some(contents));
    runner.files.pop();
    assert!(
        comparison(&runner, &context(), 7, HEAD).is_err(),
        "an unchanged base file must not supply declarations"
    );
}

#[test]
fn declaration_file_requires_a_changed_matching_blob() {
    let body = "## Test changes\nDeclaration file: declarations.txt";
    let contents =
        "- tests/sample.rs | assertion-change | Replacement retains the supported contract.";
    for status in ["removed", "renamed", "changed", "modified"] {
        let mut runner = file_runner(&assertion_patch(), body, Some(contents));
        let file = runner.files.last_mut().unwrap();
        file["status"] = serde_json::json!(status);
        if status == "renamed" {
            file["previous_filename"] = serde_json::json!("old.txt");
        }
        assert!(
            comparison(&runner, &context(), 7, HEAD).is_err(),
            "{status}"
        );
    }
    let mut runner = file_runner(&assertion_patch(), body, Some(contents));
    runner.files.last_mut().unwrap()["sha"] = serde_json::json!(BASE);
    assert_eq!(
        comparison(&runner, &context(), 7, HEAD).unwrap_err().kind(),
        "test_changes_declaration_file_unavailable"
    );
}

#[test]
fn declaration_file_errors_identify_the_bad_line_and_reject_invalid_references() {
    let body = "## Test changes\nDeclaration file: declarations.txt";
    let bad = "\n# heading\n";
    let err = comparison(
        &file_runner(&assertion_patch(), body, Some(bad)),
        &context(),
        7,
        HEAD,
    )
    .unwrap_err();
    let detail = match err {
        ForgeError::Validation {
            detail: Some(detail),
            ..
        } => detail,
        _ => panic!("expected validation error"),
    };
    assert!(
        detail.contains("declarations.txt")
            && detail.contains("line 2")
            && detail.contains("# heading"),
        "{detail}"
    );
    let two_references =
        "## Test changes\nDeclaration file: declarations.txt\nDeclaration file: other.txt";
    assert_eq!(
        validate_for_check(
            &file_runner(&assertion_patch(), two_references, Some(bad)),
            &context(),
            7,
            HEAD,
            two_references
        )
        .unwrap_err()
        .kind(),
        "test_changes_invalid_declaration_file"
    );
}

/// A modified declaration file must not revive rows written for an earlier
/// PR: only a file added in this PR is this PR's declaration, even when its
/// rows would cover this PR's findings (#4404 F5).
#[test]
fn editing_an_old_declaration_file_does_not_revive_earlier_rows() {
    let body = "## Test changes\nDeclaration file: declarations.txt";
    let contents =
        "- tests/sample.rs | assertion-change | Replacement retains the supported contract.";
    let mut runner = file_runner(&assertion_patch(), body, Some(contents));
    runner.files.last_mut().unwrap()["status"] = serde_json::json!("modified");
    let result = comparison(&runner, &context(), 7, HEAD);
    assert_eq!(
        result.as_ref().err().map(|error| error.kind()),
        Some("test_changes_invalid_declaration_file"),
        "a modified declaration file must not supply this PR's declarations"
    );
    let detail = declaration_tests::detail(result.unwrap_err());
    assert!(detail.contains("declarations.txt"), "{detail}");
    assert!(detail.contains("revive"), "{detail}");
}

/// Each declaration-file refusal names its cause, so removing a check fails
/// this test: a backslash path is refused at path validation rather than by
/// the later file-list lookup (same kind, different detail), two references
/// are refused even when the first names a valid file, and a long malformed
/// row is quoted truncated (#4404 F4).
#[test]
fn declaration_file_refusals_name_the_cause_and_bound_the_quoted_row() {
    let row = "- tests/sample.rs | assertion-change | Replacement retains the supported contract.";
    let err = comparison(
        &file_runner(
            &assertion_patch(),
            "## Test changes\nDeclaration file: dir\\file",
            Some(row),
        ),
        &context(),
        7,
        HEAD,
    )
    .unwrap_err();
    assert_eq!(err.kind(), "test_changes_invalid_declaration_file");
    let detail = declaration_tests::detail(err);
    assert!(
        detail.contains("repository-relative") && !detail.contains("Path:"),
        "{detail}"
    );

    let err = comparison(
        &file_runner(
            &assertion_patch(),
            "## Test changes\nDeclaration file: declarations.txt\nDeclaration file: other.txt",
            Some(row),
        ),
        &context(),
        7,
        HEAD,
    )
    .unwrap_err();
    assert_eq!(err.kind(), "test_changes_invalid_declaration_file");
    assert!(
        declaration_tests::detail(err).contains("repository-relative"),
        "two references must be refused at path validation"
    );

    let long = format!("junk-start {} junk-end", "x".repeat(200));
    let err = comparison(
        &file_runner(
            &assertion_patch(),
            "## Test changes\nDeclaration file: declarations.txt",
            Some(&long),
        ),
        &context(),
        7,
        HEAD,
    )
    .unwrap_err();
    assert_eq!(err.kind(), "test_changes_invalid_declaration_file");
    let detail = declaration_tests::detail(err);
    assert!(
        detail.contains("junk-start") && detail.contains("..."),
        "{detail}"
    );
    assert!(!detail.contains("junk-end"), "{detail}");
}

/// Invisible characters in a rejected declaration-file row are escaped in
/// the quoted excerpt, so the row cannot look valid while the gate refused
/// it; the escaping lives in the shared quoted_line helper (#4404 F6).
#[test]
fn invisible_characters_in_a_quoted_declaration_row_are_escaped() {
    let row = "\u{feff}- tests/sample.rs \u{200b}| assertion-change\u{202e} | Replacement retains the supported contract.";
    let err = comparison(
        &file_runner(
            &assertion_patch(),
            "## Test changes\nDeclaration file: declarations.txt",
            Some(row),
        ),
        &context(),
        7,
        HEAD,
    )
    .unwrap_err();
    assert_eq!(err.kind(), "test_changes_invalid_declaration_file");
    let detail = declaration_tests::detail(err);
    assert!(
        detail.contains("\\u{feff}")
            && detail.contains("\\u{200b}")
            && detail.contains("\\u{202e}"),
        "{detail:?}"
    );
    assert!(
        !detail.contains('\u{feff}')
            && !detail.contains('\u{200b}')
            && !detail.contains('\u{202e}'),
        "{detail:?}"
    );
}

#[test]
fn declaration_file_preserves_provider_failures() {
    struct Failing<'a> {
        inner: &'a ComparisonRunner,
        kind: &'static str,
    }
    impl BackendRunner for Failing<'_> {
        fn run(&self, call: &BackendCall) -> Result<crate::backend::BackendSuccess, ForgeError> {
            if call
                .plan_argv()
                .iter()
                .any(|arg| arg.contains("/contents/declarations.txt?"))
            {
                return Err(ForgeError::unavailable(
                    "test",
                    self.kind,
                    "provider failure",
                    None,
                ));
            }
            self.inner.run(call)
        }
    }
    let body = "## Test changes\nDeclaration file: declarations.txt";
    for kind in [
        "backend_rate_limited",
        "backend_output_limit",
        "backend_timeout",
        "backend_error",
    ] {
        let runner = file_runner(
            &assertion_patch(),
            body,
            Some("- x | y | A long enough reason"),
        );
        assert_eq!(
            comparison(
                &Failing {
                    inner: &runner,
                    kind
                },
                &context(),
                7,
                HEAD
            )
            .unwrap_err()
            .kind(),
            kind
        );
    }
}
