use super::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

pub(super) fn blob_id(text: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", text.len()));
    hash.update(text.as_bytes());
    format!("{:x}", hash.finalize())
}

// Translate the small raw-diff fixtures into the PR-files API representation.
pub(super) fn files(patch: &str) -> Vec<Value> {
    patch
        .split("diff --git a/")
        .skip(1)
        .map(|section| {
            let (header, rest) = section.split_once('\n').unwrap();
            let (old, new) = header.split_once(" b/").unwrap();
            let hunks = rest
                .find("@@ ")
                .map(|start| rest[start..].trim_end_matches('\n'));
            let status = if rest.starts_with("deleted file mode") {
                "removed"
            } else if old != new {
                "renamed"
            } else {
                "modified"
            };
            let mut file = json!({"filename": new, "status": status, "sha": HEAD,
            "additions": hunks.unwrap_or("").lines().filter(|line| line.starts_with('+')).count(),
            "deletions": hunks.unwrap_or("").lines().filter(|line| line.starts_with('-')).count(),
            "patch": hunks});
            if status == "removed" {
                let source = hunks
                    .unwrap_or("")
                    .lines()
                    .filter_map(|line| line.strip_prefix('-'))
                    .collect::<Vec<_>>()
                    .join("\n");
                file["sha"] = json!(blob_id(&source));
            }
            if status == "renamed" {
                file["previous_filename"] = json!(old);
            }
            file
        })
        .collect()
}

pub(super) fn page(files: &[Value], endpoint: &str, argv: &[String]) -> Value {
    let page: usize = endpoint.rsplit("page=").next().unwrap().parse().unwrap();
    let start = (page - 1) * 100;
    let mut batch = files[start..(start + 100).min(files.len())].to_vec();
    keep_patches(&mut batch, argv);
    json!(batch)
}

/// Emulate gh's `--jq` patch filters: drop every patch, or keep only the
/// listed `$keep` slots of the page.
pub(super) fn keep_patches(batch: &mut [Value], argv: &[String]) {
    let Some(filter) = argv.iter().find(|arg| arg.contains("del(.patch)")) else {
        return;
    };
    let keep: Vec<usize> = filter
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(list, _)| list.split(',').map(|slot| slot.parse().unwrap()).collect())
        .unwrap_or_default();
    for (slot, file) in batch.iter_mut().enumerate() {
        if !keep.contains(&slot) {
            file.as_object_mut().unwrap().remove("patch");
        }
    }
}

/// Pinned content and blob responses for the small synthetic comparisons.
#[derive(Default)]
pub(super) struct Images(std::collections::BTreeMap<String, Value>);

impl Images {
    pub(super) fn add(&mut self, file: &mut Value, before: &str, after: &str) {
        use base64::{Engine, engine::general_purpose::STANDARD};
        for (commit, source) in [(MERGE_BASE, before), (HEAD, after)] {
            let path = if commit == MERGE_BASE {
                file["previous_filename"].as_str()
            } else {
                None
            }
            .unwrap_or_else(|| file["filename"].as_str().unwrap());
            let sha = blob_id(source);
            self.0.insert(
                format!("repos/acme/widgets/contents/{path}?ref={commit}"),
                json!({"type":"file", "sha":sha, "size":source.len()}),
            );
            self.0.insert(
                format!("repos/acme/widgets/git/blobs/{sha}"),
                json!({"sha":sha, "size":source.len(), "encoding":"base64", "content":STANDARD.encode(source)}),
            );
            if commit == HEAD {
                file["sha"] = json!(sha);
            }
        }
    }

    pub(super) fn response(&self, endpoint: &str) -> Option<Value> {
        if endpoint == format!("repos/acme/widgets/compare/{BASE}...{HEAD}") && !self.0.is_empty() {
            return Some(json!({"sha": MERGE_BASE}));
        }
        self.0.get(endpoint).cloned()
    }
}

const MERGE_BASE: &str = "ffffffffffffffffffffffffffffffffffffffff";

#[test]
fn ordinary_binary_assets_are_metadata_only_and_inline_tests_remain_inspected() {
    let patch = format!(
        "diff --git a/evidence/asset.png b/evidence/asset.png\nBinary files a/evidence/asset.png and b/evidence/asset.png differ\n{}",
        patch("src/lib.rs", "#[test]\nfn contract() {}", "")
    );
    let metadata = subject(HEAD, BASE, "");
    assert_eq!(
        admit(metadata.clone(), metadata, &patch, "")
            .unwrap_err()
            .kind(),
        "test_changes_undeclared"
    );
}

#[test]
fn ordinary_oversized_test_patches_name_the_paths_without_source_text() {
    for count in [1, 2] {
        let size = 4 * 1024 * 1024 / count;
        let patch = (0..count)
            .map(|index| patch(&format!("tests/large{index}.rs"), &"x".repeat(size), ""))
            .collect::<String>();
        let metadata = subject(HEAD, BASE, "");
        let error = admit(metadata.clone(), metadata, &patch, "").unwrap_err();
        assert_eq!(error.kind(), "test_changes_limit_exceeded");
        assert!(
            error
                .to_string()
                .contains(&format!("tests/large{}.rs", count - 1)),
            "{error}"
        );
        assert!(!error.to_string().contains(&"x".repeat(100)), "{error}");
        assert_limit(error, "diff_bytes");
    }
}

const INLINE_TESTS: &str = "#[test]\nfn keeps_first() {}\n\n#[test]\nfn drops_second() {}\n\n#[tokio::test]\nasync fn drops_third() {}";

fn inline_deletion_patch() -> String {
    patch("src/lib.rs", INLINE_TESTS, "#[test]\nfn keeps_first() {}")
}

#[test]
fn inline_test_deletions_are_reported_one_row_per_deleted_test() {
    let kinds: Vec<String> = diff::detect(&inline_deletion_patch())
        .unwrap()
        .iter()
        .map(|finding| finding.kind.to_string())
        .collect();
    assert_eq!(
        kinds,
        vec!["deleted-test:drops_second", "deleted-test:drops_third"]
    );
}

#[test]
fn an_undeclared_inline_test_deletion_fails_even_when_a_sibling_is_declared() {
    let patch = inline_deletion_patch();
    let row = |name: &str| {
        format!("- src/lib.rs | deleted-test:{name} | Replacement keeps the removed contract.")
    };
    let both = format!(
        "## Test changes\n{}\n{}",
        row("drops_second"),
        row("drops_third")
    );
    let metadata = subject(HEAD, BASE, &both);
    admit(
        metadata.clone(),
        metadata,
        &patch,
        &confirmation(&patch, BASE, HEAD, &both),
    )
    .unwrap();
    let one = format!("## Test changes\n{}", row("drops_second"));
    let metadata = subject(HEAD, BASE, &one);
    assert_eq!(
        admit(
            metadata.clone(),
            metadata,
            &patch,
            &confirmation(&patch, BASE, HEAD, &one)
        )
        .unwrap_err()
        .kind(),
        "test_changes_undeclared"
    );
}

fn deleted_kinds(path: &str, before: &str, after: &str) -> Vec<String> {
    diff::detect(&patch(path, before, after))
        .unwrap()
        .iter()
        .map(|finding| finding.kind.to_string())
        .collect()
}

#[test]
fn one_line_test_forms_are_named_by_their_own_function() {
    let tokio = "#[tokio::test] async fn keeps() {}\n#[tokio::test] async fn drops_one() {}\n#[tokio::test] async fn drops_two() {}";
    assert_eq!(
        deleted_kinds("src/lib.rs", tokio, "#[tokio::test] async fn keeps() {}"),
        vec!["deleted-test:drops_one", "deleted-test:drops_two"]
    );
    let plain = "#[test] fn a1() {}\n#[test] fn a2() {}\n#[test] fn a3() {}";
    assert_eq!(
        deleted_kinds("src/lib.rs", plain, "#[test] fn a1() {}"),
        vec!["deleted-test:a2", "deleted-test:a3"]
    );
}

#[test]
fn javascript_cases_are_named_by_their_full_title() {
    let before = "it('a: x', () => {});\nit('a: y', () => {});\nit('a: z', () => {});";
    assert_eq!(
        deleted_kinds("tests/api.test.ts", before, "it('a: x', () => {});"),
        vec!["deleted-test:it('a:y'", "deleted-test:it('a:z'"]
    );
}

#[test]
fn incomplete_go_images_refuse_comparison() {
    let diff = patch(
        "api_test.go",
        "func TestOld(t *testing.T) {}",
        "func TestNew(t *testing.T) {}",
    );
    let metadata = subject(HEAD, BASE, "");
    let make_runner = || ComparisonRunner::new(&diff, [metadata.clone(), metadata.clone()]);
    let mut runner = make_runner();
    runner
        .images
        .0
        .retain(|path, _| !path.contains("/git/blobs/"));
    assert!(
        comparison(&runner, &context(), 7, HEAD).is_err(),
        "missing Go images must refuse the comparison"
    );
    let (_, binding, inspected) = comparison(&make_runner(), &context(), 7, HEAD).unwrap();
    assert!(serde_json::from_str::<Value>(&binding).unwrap()["merge_base"].is_null());
    let findings = inspected.findings;
    assert_eq!(inspected.after["api_test.go"].cases[0].key, "TestNew");
    assert!(findings.is_empty(), "{findings:?}");
    let changed = diff.replace(
        "TestNew(t *testing.T) {}",
        "TestNew(t *testing.T) { t.Skip() }",
    );
    let runner = ComparisonRunner::new(&changed, [metadata.clone(), metadata]);
    let (_, _, inspected) = comparison(&runner, &context(), 7, HEAD).unwrap();
    assert_eq!(inspected.findings[0].kind, "deleted-test:TestOld");
    assert_eq!(inspected.findings[1].kind, "new-skip");
}

#[test]
fn whole_file_evidence_rejects_a_truncated_final_line() {
    let path = "api_test.go";
    let partial = "func TestOne(t *testing.T) {";
    let complete = format!("{partial} t.Skip() }}");
    for status in ["added", "removed"] {
        let diff = if status == "added" {
            patch(path, "", partial)
        } else {
            patch(path, partial, "")
        };
        let metadata = subject(HEAD, BASE, "");
        let mut runner = ComparisonRunner::new(&diff, [metadata.clone(), metadata]);
        let file = &mut runner.files[0];
        file["status"] = json!(status);
        runner.images.add(file, &complete, &complete);
        assert!(
            comparison(&runner, &context(), 7, HEAD).is_err(),
            "{status} accepted a partial image"
        );
    }
}

#[test]
fn whole_file_evidence_preserves_the_blob_bytes() {
    let path = "api_test.go";
    for status in ["added", "removed"] {
        for ending in ["\r\n", "\n", ""] {
            let source = format!("func TestOne(t *testing.T) {{ t.Skip() }}{ending}");
            for omitted in [true, false] {
                let metadata = subject(HEAD, BASE, "");
                let mut runner =
                    ComparisonRunner::new(&patch(path, "", "one"), [metadata.clone(), metadata]);
                let file = &mut runner.files[0];
                file["status"] = json!(status);
                let added = status == "added";
                file["additions"] = json!(usize::from(added));
                file["deletions"] = json!(usize::from(!added));
                file["patch"] = if omitted {
                    Value::Null
                } else {
                    let hunk = if added {
                        "@@ -0,0 +1 @@\n+"
                    } else {
                        "@@ -1 +0,0 @@\n-"
                    };
                    json!(format!("{hunk}{}", source.trim_end_matches('\n')))
                };
                runner.images.add(file, &source, &source);
                let (_, _, inspected) = comparison(&runner, &context(), 7, HEAD).unwrap();
                let side = if added {
                    &inspected.after
                } else {
                    &inspected.before
                };
                assert_eq!(side[path].source, source, "{status} omitted={omitted}");
                if added {
                    assert_eq!(inspected.findings[0].kind, "new-skip");
                }
            }
        }
    }
}

#[test]
fn unchanged_rename_pins_both_paths_and_preserves_scoped_occurrences() {
    let patch =
        "diff --git a/tests/a.rs b/tests/b.rs\nrename from tests/a.rs\nrename to tests/b.rs\n";
    let source = "mod suite {\n    #[test]\n    fn same() { assert_eq!(v, \"}\"); }\n    #[test]\n    fn same() {}\n}";
    let metadata = subject(HEAD, BASE, "");
    let mut disabled = ComparisonRunner::new(
        &patch.replace("tests/b.rs", "tests/a.rs.disabled"),
        [metadata.clone(), metadata.clone()],
    );
    disabled.files[0]["patch"] = json!("");
    disabled.images.add(&mut disabled.files[0], source, source);
    let (_, _, disabled) = comparison(&disabled, &context(), 7, HEAD).unwrap();
    assert_eq!(disabled.before["tests/a.rs"].cases[0].key, "suite::same");
    assert_eq!(disabled.after["tests/a.rs.disabled"].source, source);
    assert_eq!(
        disabled.findings,
        [diff::Finding {
            path: "tests/a.rs".into(),
            kind: "deleted-test".into()
        }]
    );
    let mut runner = ComparisonRunner::new(patch, [metadata.clone(), metadata]);
    runner.files[0]["patch"] = json!("");
    runner.images.add(&mut runner.files[0], source, source);
    let (_, _, inspected) = comparison(&runner, &context(), 7, HEAD).unwrap();
    let image = &inspected.before["tests/a.rs"];
    assert_eq!(image, &inspected.after["tests/b.rs"]);
    assert_eq!(image.source, source);
    assert_eq!(
        image
            .cases
            .iter()
            .map(|case| (case.key.as_str(), case.occurrence, case.line))
            .collect::<Vec<_>>(),
        [("suite::same", 1, 3), ("suite::same", 2, 5)]
    );
    assert_eq!(
        inspected.findings,
        [diff::Finding {
            path: "tests/a.rs".into(),
            kind: "deleted-test".into()
        }]
    );
}
