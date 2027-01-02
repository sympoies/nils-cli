//! Admission must account for every removal, including siblings of a match.
use super::*;
use pretty_assertions::assert_eq;

fn check(diff: &str, body: &str, confirmed: bool) -> Result<(), ForgeError> {
    let metadata = subject(HEAD, BASE, body);
    let report = if confirmed {
        confirmation(diff, BASE, HEAD, body)
    } else {
        String::new()
    };
    admit(metadata.clone(), metadata, diff, &report)
}

#[test]
fn automatic_matches_preserve_the_entire_body() {
    for (path, old, new) in [
        (
            "tests/test_x.py",
            "def test_old():\n    assert x == 'old'",
            "def test_new():\n    assert x == 'old'",
        ),
        (
            "tests/test_continued.py",
            "def test_old():\n    assert (\nvalue == 42\n    )",
            "def test_new():\n    assert (\nvalue == 42\n    )",
        ),
        (
            "tests/test_backslash.py",
            "def test_old():\n    assert value == \\\n42",
            "def test_new():\n    assert value == \\\n42",
        ),
        (
            "tests/test_literal.py",
            "def test_old():\n    assert value == \"\"\"data\n42\n\"\"\"",
            "def test_new():\n    assert value == \"\"\"data\n42\n\"\"\"",
        ),
        (
            "tests/test_typed.py",
            "def test_old(value: int) -> None:\n    assert value == 42",
            "def test_new(value: int) -> None:\n    assert value == 42",
        ),
        (
            "src/lib.rs",
            "#[test] fn old() { assert_eq!(x, 42); }",
            "#[test] fn new() { assert_eq!(x, 42); }",
        ),
        (
            "api.test.ts",
            "test('old', () => { expect(x).toBe(42); });",
            "test('new', () => { expect(x).toBe(42); });",
        ),
        (
            "ApiTest.java",
            "@Test void old() { assertEquals(42, x); }",
            "@Test void updated() { assertEquals(42, x); }",
        ),
        (
            "api_test.go",
            "func TestOld(t *testing.T) { assert.Equal(t, 42, x) }",
            "func TestNew(t *testing.T) { assert.Equal(t, 42, x) }",
        ),
    ] {
        assert!(check(&patch(path, old, new), "", false).is_ok());
        let weaker = new.replace("42", "0").replace("'old'", "'other'");
        let result = check(&patch(path, old, &weaker), "", false);
        assert!(result.is_err(), "{path}: weakened rename was admitted");
        let err = result.unwrap_err();
        let detail = declaration_tests::detail(err);
        assert!(
            detail.contains("deleted-test:") && detail.contains("assertion-change"),
            "{path}: {detail}"
        );
    }
}

#[test]
fn multiline_assertions_preserve_comment_markers_in_literals() {
    let mut missed = Vec::new();
    for (path, template) in [
        (
            "tests/test_api.py",
            "def test_old():\n    assert value == \"\"\"\nDATA\n\"\"\"",
        ),
        (
            "tests/api.rs",
            "#[test]\nfn old() {\n    assert_eq!(value, r#\"\nDATA\n\"#);\n}",
        ),
        (
            "tests/message.rs",
            "#[test]\nfn old() {\n    assert_eq!(value, \"\nDATA\n\");\n}",
        ),
        (
            "api.test.ts",
            "test('old', () => {\n    expect(value).toBe(`\nDATA\n`);\n});",
        ),
        (
            "ApiTest.java",
            "@Test void old() {\n    assertEquals(\"\"\"\nDATA\n\"\"\", value);\n}",
        ),
        (
            "api_test.go",
            "func TestOld(t *testing.T) {\n    assert.Equal(t, `\nDATA\n`, value)\n}",
        ),
    ] {
        for marker in ["//", "/*", "*"] {
            let old = template.replace("DATA", &format!("{marker} 42"));
            let renamed = old.replace("old", "new").replace("Old", "New");
            assert!(
                check(&patch(path, &old, &renamed), "", false).is_ok(),
                "{path}"
            );
            for (rename, text) in [(false, &old), (true, &renamed)] {
                for value in ["0", " 42"] {
                    let changed = text.replace("42", value);
                    let detail = check(&patch(path, &old, &changed), "", false)
                        .err()
                        .map(declaration_tests::detail)
                        .unwrap_or_default();
                    if !detail.contains("assertion-change")
                        || detail.contains("deleted-test:") != rename
                    {
                        missed.push((path, marker, rename, value));
                    }
                }
            }
        }
    }
    assert!(missed.is_empty(), "lost literal changes: {missed:?}");
    let comment = "#[test]\nfn old() {\n    assert_eq!(\n        /* note\n         * 42\n         */\n        value, 42);\n}";
    assert!(
        check(
            &patch("tests/api.rs", comment, &comment.replace("* 42", "* 0")),
            "",
            false
        )
        .is_ok()
    );
}

#[test]
fn literal_openers_outside_the_diff_hunk_still_protect_assertions() {
    let path = "tests/api.rs";
    let before =
        "#[test]\nfn value() {\n    assert_eq!(actual, r##\"\na\nb\nc\nd\n// 42\n\"##);\n}";
    let change = patch(path, "// 42", "// 0").replace("-1,1 +1,1", "-8,1 +8,1");
    let inspected = diff::detect_with_images(&change, |_| {
        Ok(diff::Images::Both(
            before.into(),
            before.replace("// 42", "// 0"),
        ))
    })
    .unwrap();
    assert!(
        inspected
            .findings
            .iter()
            .any(|finding| finding.kind == "assertion-change"),
        "missing full-image assertion change"
    );
    let shell = "assert_output <<'EOF'\na\nb\nc\nd\n42\nEOF";
    let metadata = subject(HEAD, BASE, "");
    let change = patch("tests/runner.sh", "42", "0").replace("-1,1 +1,1", "-6,1 +6,1");
    let mut runner = ComparisonRunner::new(&change, [metadata.clone(), metadata]);
    runner
        .images
        .add(&mut runner.files[0], shell, &shell.replace("42", "0"));
    let (_, _, inspected) = comparison(&runner, &context(), 7, HEAD).unwrap();
    assert_eq!(inspected.findings.len(), 1, "missing full shell image");
}

#[test]
fn python_literal_lines_are_not_comments() {
    let mut missing = Vec::new();
    for (label, literal) in [
        ("hash", "\"\"\"data\n#42\n\"\"\""),
        ("indented", "\"\"\"data\n    #42\n\"\"\""),
        ("single quotes", "'''data\n#42\n'''"),
    ] {
        let old = format!("def test_old():\n    assert value == {literal}");
        let moved = old.replace("test_old", "test_new");
        let diff =
            patch("tests/test_values.py", &old, "") + &patch("tests/test_other.py", "", &moved);
        assert!(check(&diff, "", false).is_ok(), "{label}");
        for name in ["test_old", "test_new"] {
            for changed in ["#0", "# 42"] {
                let new = old.replace("#42", changed).replace("test_old", name);
                let diff = patch("tests/test_values.py", &old, &new);
                let detail = check(&diff, "", false)
                    .err()
                    .map(declaration_tests::detail)
                    .unwrap_or_default();
                if !detail.contains("assertion-change")
                    || detail.contains("deleted-test:test_old") != (name == "test_new")
                {
                    missing.push((label, name, changed));
                }
            }
        }
    }
    assert!(missing.is_empty(), "missed literal changes: {missing:?}");
    let comment = "def test_old():\n    assert (\n        #42\n        value\n    )";
    assert!(
        check(
            &patch(
                "tests/test_values.py",
                comment,
                &comment.replace("#42", "#0")
            ),
            "",
            false
        )
        .is_ok()
    );
}

#[test]
fn renamed_python_test_must_keep_its_parameter_rows() {
    let old = "@pytest.mark.parametrize(\n    'x', [1, 2]\n)\ndef test_old(x):\n    assert x > 0";
    let renamed = old.replace("test_old", "test_new");
    assert!(check(&patch("tests/test_rows.py", old, &renamed), "", false).is_ok());
    let unfinished = "def test_old():\n    assert (";
    let partial = patch(
        "tests/test_rows.py",
        unfinished,
        &unfinished.replace("old", "new"),
    );
    assert!(check(&partial, "", false).is_err());
    let diff = patch("tests/test_rows.py", old, &renamed.replace("[1, 2]", "[1]"));
    let result = check(&diff, "", false);
    assert!(result.is_err(), "dropping a parameter row was admitted");
    let err = result.unwrap_err();
    assert!(declaration_tests::detail(err).contains("deleted-test:test_old"));
    let class = "@pytest.mark.parametrize(\n    'x', [1, 2]\n)\nclass TestValues:\n    def test_old(self, x):\n        assert x > 0";
    let mut missing = Vec::new();
    for (source, key) in [
        (class.to_owned(), "TestValues::test_old"),
        (
            class
                .replace("    'x'", "    # inputs\n    'x'")
                .replace("TestValues", "TestComment"),
            "TestComment::test_old",
        ),
        (
            class
                .replace("    def", "    class TestNested:\n        def")
                .replace("        assert", "            assert"),
            "TestValues::TestNested::test_old",
        ),
    ] {
        let renamed = source.replace("test_old", "test_new");
        assert!(check(&patch("tests/test_rows.py", &source, &renamed), "", false).is_ok());
        let changed = renamed.replace("[1, 2]", "[1]");
        let detail = check(&patch("tests/test_rows.py", &source, &changed), "", false)
            .err()
            .map(declaration_tests::detail)
            .unwrap_or_default();
        if !detail.contains(&format!("deleted-test:{key}")) {
            missing.push(key);
        }
    }
    assert!(
        missing.is_empty(),
        "missed class parameter changes: {missing:?}"
    );
}

#[test]
fn automatic_matches_require_a_known_execution_context() {
    let mut missed = vec![];
    for (path, original, destination) in [
        (
            "tests/test_api.py",
            "def test_old():\n    assert ok",
            "def wrapper():\n    def test_new():\n        assert ok",
        ),
        (
            "tests/test_api.py",
            "@custom\ndef test_old():\n    assert ok",
            "@custom\ndef test_new():\n    assert ok",
        ),
        (
            "tests/api.rs",
            "#[test] fn old() {}",
            "impl Wrapper {\n#[test] fn new() {}\n}",
        ),
        (
            "tests/api.rs",
            "#[custom]\n#[test] fn old() {}",
            "#[custom]\n#[test] fn new() {}",
        ),
        (
            "tests/api.rs",
            "#[test] fn old() {}",
            "#[custom]\nmod wrapped {\n#[test] fn new() {}\n}",
        ),
    ] {
        let diff = patch(path, original, destination);
        let detail = check(&diff, "", false)
            .err()
            .map(declaration_tests::detail)
            .unwrap_or_default();
        if !detail.contains("deleted-test:") {
            missed.push(destination);
        }
    }
    assert!(missed.is_empty(), "unverified contexts: {missed:?}");
}

#[test]
fn python_moves_require_a_destination_that_pytest_collects() {
    let body = "def test_old():\n    assert ok";
    let method = "    def test_old(self):\n        assert ok";
    let mut missed = vec![];
    let helper = format!("class Helper:\n{method}");
    let renamed = patch("tests/test_old.py", &helper, &helper.replace("old", "new"));
    assert!(check(&renamed, "", false).is_ok(), "same class pattern");
    for (source, path, target, collected) in [
        (body, "tests/test_new.py", body.to_owned(), true),
        (body, "tests/helpers.py", body.to_owned(), false),
        (body, "tests/fixtures/test_new.py", body.to_owned(), true),
        (
            body,
            "tests/test_new.py",
            format!("pytestmark = pytest.mark.skip\n{body}"),
            false,
        ),
        (
            body,
            "tests/test_new.py",
            format!("pytestmark = [\n    pytest.mark.skip,\n]\n{body}"),
            false,
        ),
        (
            body,
            "tests/test_new.py",
            format!("if missing:\n    pytest.skip('x', allow_module_level=True)\n{body}"),
            false,
        ),
        (
            body,
            "tests/test_new.py",
            format!("def test_other():\n    pytest.skip('x')\n{body}"),
            true,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class TestNew:\n{method}"),
            true,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class Helper:\n{method}"),
            false,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class HelperTestCase:\n{method}"),
            false,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class Helper(TestCaseMixin):\n{method}"),
            false,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class Helper(Mixin, unittest.TestCase):\n{method}"),
            true,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class Helper(\n    unittest.TestCase,\n):\n{method}"),
            true,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class Helper(make(Mixin, TestCase, 1)):\n{method}"),
            false,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class TestNew:\n    __test__ = False\n{method}"),
            false,
        ),
        (
            method,
            "tests/test_new.py",
            format!("class TestNew:\n    def __init__(self):\n        pass\n{method}"),
            false,
        ),
    ] {
        let source = if source == method {
            format!("class TestOld:\n{method}")
        } else {
            source.to_owned()
        };
        let diff = patch("tests/test_old.py", &source, "") + &patch(path, "", &target);
        let detail = check(&diff, "", false)
            .err()
            .map(declaration_tests::detail)
            .unwrap_or_default();
        if detail.contains("deleted-test:") == collected {
            missed.push((path, target));
        }
    }
    // Pytest can collect a class through a base that the file does not show.
    let renamed = method.replace("old", "new");
    for header in [
        "class Api(BaseTestCase):",
        "class Api(\n    BaseTestCase,\n):",
        "class Api(APITestCase):",
    ] {
        let source = format!("{header}\n{method}");
        for (path, target, kept) in [
            ("tests/helpers.py", source.clone(), false),
            ("tests/test_new.py", source.clone(), false),
            (
                "tests/test_new.py",
                format!("class Helper:\n{method}"),
                false,
            ),
            (
                "tests/test_new.py",
                format!("class TestNew:\n{method}"),
                true,
            ),
            ("tests/test_old.py", format!("{header}\n{renamed}"), true),
            ("tests/test_old.py", format!("class Api:\n{renamed}"), false),
            (
                "tests/test_old.py",
                format!("{header}\n    def __init__(self):\n        pass\n{renamed}"),
                false,
            ),
        ] {
            let diff = if path == "tests/test_old.py" {
                patch(path, &source, &target)
            } else {
                patch("tests/test_old.py", &source, "") + &patch(path, "", &target)
            };
            let detail = check(&diff, "", false)
                .err()
                .map(declaration_tests::detail)
                .unwrap_or_default();
            if detail.contains("deleted-test:") == kept {
                missed.push((path, format!("{header} -> {target}")));
            }
        }
    }
    assert!(missed.is_empty(), "wrong destinations: {missed:#?}");
}

#[test]
fn matching_across_files_does_not_absorb_siblings_or_disabled_cases() {
    let original = "#[test]\nfn before() {\n    assert!(ok);\n}";
    let moved = original.replace("before", "after");
    let source = |text: &str| patch("src/a.rs", text, "");
    let destination = |text: &str| patch("src/b.rs", "", text);
    let change = source(original) + &destination(&moved);
    assert!(check(&change, "", false).is_ok());
    let separate_loss =
        source(&format!("{original}\nfn helper() {{ assert!(ready); }}")) + &destination(&moved);
    assert!(
        declaration_tests::detail(check(&separate_loss, "", false).unwrap_err())
            .contains("assertion-change")
    );
    let mixed = source(&format!("{original}\n#[test] fn missing() {{}}")) + &destination(&moved);
    let body =
        "## Test changes\n- src/a.rs | deleted-test:missing | The obsolete case was retired.";
    check(&mixed, body, true).unwrap();
    for after in [
        moved.replace("assert!(ok);", ""),
        format!("fn wrapper() {{\n{moved}\n}}"),
        format!("#[ignore]\n{moved}"),
        moved.replace("#[test]", "#[test] #[ignore]"),
        format!("#[cfg(any())]\nmod disabled {{\n{moved}\n}}"),
        format!("{moved}\n{}", moved.replace("after", "duplicate")),
        moved.trim_end_matches('}').to_owned(),
    ] {
        let detail = declaration_tests::detail(
            check(&(source(original) + &destination(&after)), "", false).unwrap_err(),
        );
        assert!(detail.contains("deleted-test:before"), "{detail}");
    }
}

const ROW: &str =
    "- tests/api.rs | consolidated-tests:table | covers `one`, `two`; Cases moved into the table.";
const TABLE: &str = "#[test]\nfn table() {\n    for value in [1, 2] { check(value); }\n}";
const REMOVED: &str = "#[test] fn one() {}\n#[test] fn two() {}";

fn confirmed(diff: &str, body: &str) -> Result<(), ForgeError> {
    // Bind the confirmation independently, even when preview rejects the target.
    let metadata = subject(HEAD, BASE, body);
    let runner = ComparisonRunner::new(diff, [metadata.clone(), metadata.clone()]);
    let reviewed = read_subject(&runner, &context(), 7).unwrap();
    let (binding, _) = provenance::ordinary_comparison(&runner, &context(), 7, &reviewed).unwrap();
    let report = format!(
        "Test changes confirmed: {} (forge-cli {})",
        digest(&reviewed, &binding),
        env!("CARGO_PKG_VERSION")
    );
    admit(metadata.clone(), metadata, diff, &report)
}

fn refused_tables(targets: &[String]) {
    let mut missed = vec![];
    for target in targets {
        let body = format!("## Test changes\n{ROW}");
        let added = patch("tests/api.rs", "", target);
        let replaced = patch("tests/api.rs", REMOVED, target);
        assert!(diff::detect(&added).unwrap().is_empty());
        let zero = check(&added, &body, false);
        let declared = confirmed(&replaced, &body);
        for (path, result) in [("zero", zero), ("confirmed", declared)] {
            if let Err(err) = result {
                assert!(declaration_tests::detail(err).contains("consolidated-tests:table"));
            } else {
                missed.push((path, target.lines().next().unwrap()));
            }
        }
    }
    assert!(missed.is_empty(), "admitted invalid targets: {missed:?}");
}

#[test]
fn rust_table_registration_requires_module_scope() {
    let table = TABLE.replace("check(value);", "assert!(value > 0);");
    let body = format!("## Test changes\n{ROW}");
    assert!(confirmed(&patch("tests/api.rs", REMOVED, &table), &body).is_ok());
    refused_tables(&[
        format!("drop_tests!(\nconst _GUARD: () = ();\n{table}\n);"),
        format!("drop_tests![\nconst _GUARD: () = ();\n{table}\n];"),
        format!("drop_tests!({{}} [(); 2];\n{table}\n);"),
        format!("fn wrapper() {{\n{table}\n}}"),
        format!("const _: () = {{\n{table}\n}};"),
        format!("const C: fn() = || {{\n{table}\n}};"),
    ]);
    let nested = format!("mod suite {{\n{table}\n}}");
    assert!(
        confirmed(
            &patch("tests/api.rs", REMOVED, &nested),
            &body.replace(":table", ":suite::table")
        )
        .is_ok()
    );
}

#[test]
fn macro_tokens_cannot_receive_a_moved_test() {
    let old = TABLE
        .replace("table", "original")
        .replace("check(value);", "assert!(value > 0);");
    let moved = old.replace("original", "table");
    let mut missed = vec![];
    for (open, close) in [("(", ");"), ("[", "];"), ("{", "}"), ("([", "]);")] {
        for guard in ["", "const _GUARD: () = ();", "nested!([{}]);"] {
            let prefix = format!("drop_tests!{open}\n{guard}");
            let control = format!("{prefix}\n{close}\n{moved}");
            assert!(
                check(&patch("tests/api.rs", &old, &control), "", false).is_ok(),
                "{open} {guard}"
            );
            for (name, target) in [("original", &old), ("table", &moved)] {
                let wrapped = format!("{prefix}\n{target}\n{close}");
                let detail = check(&patch("tests/api.rs", &old, &wrapped), "", false)
                    .err()
                    .map(declaration_tests::detail)
                    .unwrap_or_default();
                if !detail.contains("deleted-test:original") {
                    missed.push((open, guard, name));
                }
            }
        }
    }
    // Adding a same-named macro argument leaves a real sibling registered.
    let with_sibling = format!("{old}\ndrop_tests!(\n{old}\n);");
    assert!(
        check(&patch("tests/api.rs", &old, &with_sibling), "", false).is_ok(),
        "a registered sibling is still present"
    );
    assert!(missed.is_empty(), "admitted moves into macros: {missed:?}");
}

#[test]
fn consolidation_covers_exact_keys_in_body_and_file() {
    let body = format!("## Test changes\n{ROW}");
    let helper = patch(
        "tests/api.rs",
        "#[test] fn one() {}",
        "#[cfg(test)] fn helper() { for v in [1, 2] { check(v); } }",
    );
    let helper_row = body.replace(":table", ":helper").replace(", `two`", "");
    let result = confirmed(&helper, &helper_row);
    assert!(result.is_err(), "a cfg-only helper was admitted as a table");
    let err = result.unwrap_err();
    assert!(declaration_tests::detail(err).contains("consolidated-tests:helper"));
    let diff = patch("tests/api.rs", REMOVED, TABLE);
    assert!(check(&diff, &body, true).is_ok());
    let file = "## Test changes\nDeclaration file: declarations.txt";
    let runner = || file_runner(&diff, file, Some(ROW));
    let (reviewed, binding, _) = comparison(&runner(), &context(), 7, HEAD).unwrap();
    let report = format!(
        "Test changes confirmed: {} (forge-cli {})",
        digest(&reviewed, &binding),
        env!("CARGO_PKG_VERSION")
    );
    ensure(
        &runner(),
        &context(),
        7,
        HEAD,
        "independent-reviewer",
        &report,
        None,
    )
    .unwrap();
    let stale = body.replace("`two`", "`two`, `gone`");
    let rows = declared_rows(&stale);
    let inspection = diff::detect_with_images(&diff, |_| Ok(diff::Images::PatchOnly)).unwrap();
    let warnings = row_warnings(&inspection, &rows);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].ends_with("deleted-test:gone"));
    let covered = consolidation::coverage(&rows, &inspection.findings);
    assert_eq!(
        covered,
        [
            "- tests/api.rs | consolidated-tests:table\n  - tests/api.rs | deleted-test:one\n  - tests/api.rs | deleted-test:two"
        ]
    );
    for (old, new, missing) in [
        (
            format!("{REMOVED}\n#[test] fn third() {{}}"),
            TABLE.into(),
            "deleted-test:third",
        ),
        (
            REMOVED.replace("one() {}", "one() { assert!(ok); }"),
            TABLE.into(),
            "assertion-change",
        ),
        (
            REMOVED.to_owned(),
            format!("{TABLE}\n#[ignore]\n#[test] fn later() {{}}"),
            "new-skip",
        ),
    ] {
        let err = check(&patch("tests/api.rs", &old, &new), &body, false).unwrap_err();
        assert_eq!(err.kind(), "test_changes_undeclared");
        assert!(declaration_tests::detail(err).contains(missing));
    }
}

#[test]
fn a_consolidation_target_must_be_unique_enabled_and_present_at_head() {
    let body = format!("## Test changes\n{ROW}");
    for (old, new) in [
        ("#![cfg(any())]", format!("#![cfg(any())]\n{TABLE}")),
        ("", String::new()),
        (TABLE, String::new()),
        ("", "#[test] fn table() {}".into()),
        ("", format!("mod other {{\n{TABLE}\n}}")),
        ("", format!("#[ignore]\n{TABLE}")),
        ("", TABLE.replace("#[test]", "#[test] #[ignore]")),
        ("", format!("{TABLE}\n{TABLE}")),
        (
            "",
            "#[test] fn table() { let msg = \"for x in [1,2] {}\"; }".into(),
        ),
    ] {
        let diff = patch("tests/api.rs", old, &new);
        let metadata = subject(HEAD, BASE, &body);
        let runner = ComparisonRunner::new(&diff, [metadata.clone(), metadata]);
        assert!(
            validate_for_check(&runner, &context(), 7, HEAD, &body).is_err(),
            "{new}"
        );
        assert!(check(&diff, &body, false).is_err(), "{new}");
    }
    let plain = TABLE.replace("table", "moved");
    let moved = patch("tests/api.rs", TABLE, "") + &patch("tests/other.rs", "", &plain);
    assert!(check(&moved, "", false).is_ok());
    refused_tables(
        &[
            "#!\n[cfg(not(test))]",
            "#\n!\n[cfg(not(test))]",
            "#! /* configuration */\n[cfg(not(test))]",
        ]
        .map(|opener| format!("{opener}\n{TABLE}")),
    );
    let scoped = body.replace(":table", ":inner::table");
    for attr in [
        "#![cfg(any())]",
        "#![cfg(not(test))]",
        "#!\n[cfg(not(test))]",
        "#![\n    cfg(any())\n]",
    ] {
        let before = format!("mod inner {{\n{attr}\n}}");
        let after = format!("mod inner {{\n{attr}\n{TABLE}\n}}\n{TABLE}");
        let diff = patch("tests/api.rs", &before, &after);
        assert!(check(&diff, &scoped, false).is_err(), "{attr}");
        assert!(check(&diff, &body, false).is_ok(), "{attr}");
    }
    let enabled = format!("#![cfg(test)]\n{TABLE}");
    assert!(check(&patch("tests/api.rs", "", &enabled), &body, false).is_ok());
    for invalid in [
        ROW.replace("covers", "removed"),
        ROW.replace("`one`", "one"),
        ROW.replace("Cases moved into the table.", "short"),
        ROW.replace(":table", ":"),
    ] {
        assert!(
            validate_declarations(&format!("## Test changes\n{invalid}")).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn unchanged_tables_in_other_files_resolve_only_at_the_reviewed_head() {
    let diff = patch("tests/api.rs", REMOVED, "");
    for (path, key, table) in [
        (
            "tests/cases.rs",
            "cases",
            "#[rstest]\n#[case(1)]\nfn cases(#[case] value: u8) { check(value); }",
        ),
        (
            "tests/cases.rs",
            "cases",
            "#[test_case(1)]\nfn cases(value: u8) { check(value); }",
        ),
        (
            "tests/cases.rs",
            "cases",
            "const VALUES: [u8; 2] = [1, 2];\n#[test] fn cases() { for v in VALUES { check(v); } }",
        ),
        (
            "tests/test_cases.py",
            "TestSuite::test_cases",
            "class TestSuite:\n    @pytest.mark.parametrize('v', [1, 2])\n    def test_cases(self, v):\n        check(v)",
        ),
        (
            "cases.test.ts",
            "it.each('case'",
            "it.each([1, 2])('case', v => { check(v); });",
        ),
    ] {
        let body = format!(
            "## Test changes\n{}",
            ROW.replace(":table", &format!(":{path}#{key}"))
        );
        let metadata = subject(HEAD, BASE, &body);
        let runner = || {
            let mut runner = ComparisonRunner::new(&diff, [metadata.clone(), metadata.clone()]);
            let mut file = serde_json::json!({"filename":path});
            runner.images.add(&mut file, "", table);
            runner
        };
        let (reviewed, binding, _) = comparison(&runner(), &context(), 7, HEAD).unwrap();
        let report = format!(
            "Test changes confirmed: {} (forge-cli {})",
            digest(&reviewed, &binding),
            env!("CARGO_PKG_VERSION")
        );
        assert!(
            ensure(
                &runner(),
                &context(),
                7,
                HEAD,
                "independent-reviewer",
                &report,
                None
            )
            .is_ok(),
            "{key}"
        );
    }
    let table = "@pytest.mark.parametrize('v', [1, 2])\ndef test_cases(v):\n    check(v)";
    let method = table.replace('\n', "\n    ").replace("(v)", "(self, v)");
    for (path, key, table) in [
        ("tests/helpers.py", "test_cases", table.to_owned()),
        (
            "tests/test_cases.py",
            "test_cases",
            format!("pytestmark = pytest.mark.skip\n{table}"),
        ),
        (
            "tests/test_cases.py",
            "Helper::test_cases",
            format!("class Helper:\n    {method}"),
        ),
        (
            "tests/runner.sh",
            "test_cases",
            "test_cases() { for v in [ab]; do run $v; done; }".into(),
        ),
    ] {
        let body = format!(
            "## Test changes\n{}",
            ROW.replace(":table", &format!(":{path}#{key}"))
        );
        let mut runner = ComparisonRunner::new(
            &diff,
            [subject(HEAD, BASE, &body), subject(HEAD, BASE, &body)],
        );
        runner
            .images
            .add(&mut serde_json::json!({"filename":path}), "", &table);
        let error = validate_for_check(&runner, &context(), 7, HEAD, &body).unwrap_err();
        assert!(declaration_tests::detail(error).contains(key), "{table}");
    }
}

#[test]
fn whole_file_moves_require_complete_enabled_destinations() {
    let original = "def test_kept():\n    assert value == 42\n    assert enabled";
    for (path, after, accepted) in [
        ("tests/test_new.py", original, true),
        (
            "tests/test_new.py",
            "def test_kept():\n    assert enabled",
            false,
        ),
        ("tests/disabled/test_new.py", original, false),
        ("api_check.py", original, false),
    ] {
        for renamed in [false, true] {
            let from = "tests/test_old.py";
            let diff = if renamed {
                patch(path, original, after).replace(&format!("a/{path}"), &format!("a/{from}"))
            } else {
                patch(from, original, "").replace("--- a/", "deleted file mode 100644\n--- a/")
                    + &patch(path, "", after)
            };
            let metadata = subject(HEAD, BASE, "");
            let mut runner = ComparisonRunner::new(&diff, [metadata.clone(), metadata]);
            if renamed {
                runner.images.add(&mut runner.files[0], original, after);
            } else {
                runner.files[1]["status"] = serde_json::json!("added");
            }
            let (_, _, inspected) = comparison(&runner, &context(), 7, HEAD).unwrap();
            assert_eq!(
                inspected.findings.is_empty(),
                accepted,
                "{path} {renamed}: {:?}",
                inspected.findings
            );
            if !accepted {
                assert!(
                    inspected
                        .findings
                        .iter()
                        .any(|f| f.path == from && f.kind == "deleted-test")
                );
            }
            if original != after {
                assert!(
                    inspected
                        .findings
                        .iter()
                        .any(|f| f.kind == "assertion-change")
                );
            }
        }
    }
}
