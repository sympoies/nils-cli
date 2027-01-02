//! The declaration error names the live PR-body line it rejected.
use super::*;
use pretty_assertions::assert_eq;

fn added_and_modified_tests() -> String {
    format!(
        "{}diff --git a/tests/new.rs b/tests/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/tests/new.rs\n@@ -0,0 +1,2 @@\n+#[test]\n+fn added() {{}}\n",
        patch(
            "tests/old.rs",
            "#[test]\nfn kept() {}",
            "#[test]\nfn kept() {}\n#[test]\nfn extra() {}"
        )
    )
}

/// The human-readable detail string, decoded from the structured envelope
/// exactly as the text and JSON renderers expose it. Shared with the
/// declaration-file tests in the parent module.
pub(super) fn detail(error: ForgeError) -> String {
    let ForgeError::Validation {
        detail: Some(detail),
        ..
    } = error
    else {
        panic!("expected validation details")
    };
    let details: serde_json::Value = serde_json::from_str(
        detail
            .strip_prefix("\u{1e}forge-cli-json-details-v1:")
            .expect("structured details"),
    )
    .expect("structured details JSON");
    details["detail"]
        .as_str()
        .expect("inner detail")
        .to_string()
}

/// An additive modified file plus an added file are not findings, so the
/// emitted declaration is `None.` and the same body is accepted.
#[test]
fn emitted_declaration_for_added_and_modified_tests_is_accepted() {
    let patch = added_and_modified_tests();
    let body = "## Test changes\n\nNone.";
    let runner = ComparisonRunner::new(
        &patch,
        [subject(HEAD, BASE, body), subject(HEAD, BASE, body)],
    );
    let (_, _, inspected) = comparison(&runner, &context(), 7, HEAD).unwrap();
    assert_eq!(expected_declaration(&inspected.findings), body);
    admit(
        subject(HEAD, BASE, body),
        subject(HEAD, BASE, body),
        &patch,
        "",
    )
    .unwrap();
}

#[test]
fn author_preflight_and_preview_agree_for_the_same_comparison() {
    let patch = added_and_modified_tests();
    for (body, accepted) in [
        ("## Test changes\nTests were updated.", false),
        (
            "## Test changes\nThis change updates the tests for the new behavior.",
            false,
        ),
        ("## Test changes\nNone.", true),
        (
            "## Test changes\n- tests/old.rs | assertion-change | The replacement covers this behavior.",
            true,
        ),
    ] {
        let runner = ComparisonRunner::new(
            &patch,
            [subject(HEAD, BASE, body), subject(HEAD, BASE, body)],
        );
        let preflight = validate_body_sections(body);
        let review = preview(
            &runner,
            &context(),
            7,
            HEAD,
            nils_common::cli_contract::OutputFormat::Json,
            false,
        );
        assert_eq!(preflight.is_ok(), accepted, "{body}");
        assert_eq!(review.is_ok(), accepted, "{body}");
    }
}

/// Each validation reads the live body, and the error quotes what it read
/// instead of the expected declaration.
#[test]
fn a_rejected_body_names_the_offending_line_and_the_next_read_sees_the_edit() {
    let patch = added_and_modified_tests();
    let stale = "## Test changes\n\nNone.\n\nSee the linked issue.";
    let error = admit(
        subject(HEAD, BASE, stale),
        subject(HEAD, BASE, stale),
        &patch,
        "",
    )
    .unwrap_err();
    assert_eq!(error.kind(), "test_changes_undeclared");
    let detail = detail(error);
    assert!(detail.contains("See the linked issue."), "{detail}");
    assert!(detail.contains("PR body"), "{detail}");

    let fixed = "## Test changes\n\nNone.";
    admit(
        subject(HEAD, BASE, fixed),
        subject(HEAD, BASE, fixed),
        &patch,
        "",
    )
    .unwrap();
}

/// Quoted rejections are a diagnostic excerpt: a bounded number of lines,
/// each truncated, with the remainder counted, so a huge section cannot
/// flood the error.
#[test]
fn many_rejected_lines_are_quoted_up_to_a_bound_with_an_omitted_count() {
    let long = format!("junk-start {} junk-end", "x".repeat(200));
    let mut body = String::from("## Test changes\n\n");
    body.push_str(&long);
    body.push('\n');
    for index in 0..7 {
        body.push_str(&format!("junk line {index}\n"));
    }
    let detail = detail(validate_declarations(&body).unwrap_err());
    assert!(detail.contains("junk-start"), "{detail}");
    assert!(!detail.contains("junk-end"), "{detail}");
    for index in 0..4 {
        assert!(detail.contains(&format!("junk line {index}")), "{detail}");
    }
    assert!(!detail.contains("junk line 4"), "{detail}");
    assert!(
        detail.contains("3 more rejected line(s) omitted"),
        "{detail}"
    );
}

/// Control characters from the live body must not reach the terminal or the
/// JSON payload raw, so they are escaped to visible form.
#[test]
fn control_characters_in_quoted_lines_are_escaped() {
    let body = "## Test changes\n\nbad\x1b[31mcolor\x07bell\x00nul tail\n";
    let detail = detail(validate_declarations(body).unwrap_err());
    assert!(detail.contains("\\u{1b}[31m"), "{detail:?}");
    assert!(detail.contains("\\u{7}bell"), "{detail:?}");
    assert!(detail.contains("\\0nul"), "{detail:?}");
    assert!(
        detail.chars().all(|c| c == '\n' || !c.is_control()),
        "{detail:?}"
    );
}

/// Bidi and zero-width characters are invisible and can reorder or hide
/// quoted text, so they are escaped like control characters (#4310).
#[test]
fn bidi_and_zero_width_characters_in_quoted_lines_are_escaped() {
    let body = "## Test changes\n\nbad\u{202e}order\u{200b}tail\u{feff}\n";
    let detail = detail(validate_declarations(body).unwrap_err());
    assert!(detail.contains("\\u{202e}order"), "{detail:?}");
    assert!(detail.contains("\\u{200b}tail"), "{detail:?}");
    assert!(detail.contains("\\u{feff}"), "{detail:?}");
    assert!(
        !detail.contains('\u{202e}')
            && !detail.contains('\u{200b}')
            && !detail.contains('\u{feff}'),
        "{detail:?}"
    );
}

/// Truncation never splits an escape sequence: 100 `x` plus the 8-character
/// `\u{202e}` plus 10 `y` fill 118 of the 120-character budget, so the next
/// escape `\u{200b}` (reaching 126) is backed off whole instead of being
/// emitted as a broken fragment (#4310).
#[test]
fn truncation_backs_off_to_the_last_complete_escape() {
    let body = format!(
        "## Test changes\n\n{}\u{202e}{}\u{200b}tail\n",
        "x".repeat(100),
        "y".repeat(10)
    );
    let detail = detail(validate_declarations(body.as_str()).unwrap_err());
    let quoted = detail
        .lines()
        .find(|line| line.starts_with("  "))
        .expect("quoted rejected line");
    assert_eq!(
        quoted,
        format!("  {}\\u{{202e}}{}...", "x".repeat(100), "y".repeat(10))
    );
    let content = quoted.strip_suffix("...").expect("truncation marker");
    assert!(content.chars().count() <= MAX_QUOTED_REJECTED_LINE_CHARS);
}

/// The accepted-forms text must name every form the validator accepts:
/// the empty section, the standalone `None.`, declared rows and allow rows.
#[test]
fn accepted_forms_text_lists_every_accepted_form() {
    let detail = detail(validate_declarations("## Test changes\n\nnot a row\n").unwrap_err());
    assert!(detail.contains("empty section"), "{detail}");
    assert!(detail.contains("None."), "{detail}");
    assert!(
        detail.contains("`- allow <path> | <kind> | <reason>`"),
        "{detail}"
    );
    assert!(detail.contains("12 characters"), "{detail}");
}

#[test]
fn shell_declarations_follow_changed_assertions_and_test_functions() {
    for (before, after, expected) in [
        ("", "[[ $actual == expected ]] || exit 1", vec![]),
        (
            "[[ $actual == expected ]] || exit 1",
            "[[ -n $actual ]] || exit 1",
            vec!["assertion-change"],
        ),
        (r#"[ "$result" = expected ]"#, "", vec!["assertion-change"]),
        (
            "test_case() { check_result; }",
            "",
            vec!["deleted-test:test_case"],
        ),
        ("", "# skip if unavailable\necho 'skip condition'", vec![]),
        (
            r#"test "$actual" = expected"#,
            "skip 'pending'",
            vec!["assertion-change", "new-skip"],
        ),
    ] {
        let diff = patch("scripts/test-api.sh", before, after);
        assert_eq!(kinds(&diff), expected, "{before} -> {after}");
        let inspection = diff::detect_with_images(&diff, |_| Ok(diff::Images::PatchOnly)).unwrap();
        let body = expected_declaration(&inspection.findings)
            .replace("<reason>", "Replacement keeps this behavior.");
        let metadata = subject(HEAD, BASE, &body);
        assert!(row_warnings(&inspection, &declared_rows(&declarations(&body))).is_empty());
        admit(
            metadata.clone(),
            metadata,
            &diff,
            &confirmation(&diff, BASE, HEAD, &body),
        )
        .unwrap();
    }
}

/// Kinds from the complete comparison, where both file images are available.
fn compared(path: &str, before: &str, after: &str) -> Vec<String> {
    let metadata = subject(HEAD, BASE, "");
    let runner = ComparisonRunner::new(&patch(path, before, after), [metadata.clone(), metadata]);
    let (_, _, inspected) = comparison(&runner, &context(), 7, HEAD).unwrap();
    inspected.findings.into_iter().map(|f| f.kind).collect()
}

#[test]
fn shell_syntax_does_not_hide_lost_tests_or_make_additions_cost_a_row() {
    const ASSERTION: &[&str] = &["assertion-change"];
    const DELETED: &[&str] = &["deleted-test:test_case"];
    const SKIP: &[&str] = &["new-skip"];
    let nested = |levels, text: &str| {
        let (open, close) = ("\"$(python3 ".repeat(levels), ")\"".repeat(levels));
        format!("python3 {open}{text}{close}")
    };
    let deep = nested(40, "x");
    let repeated = nested(10, &"x".repeat(1000));
    let long = format!("{} test_case", "x".repeat(100));
    let mut wrong = Vec::new();
    for (label, before, after, expected) in [
        (
            "a glob is not a block comment",
            "for f in lib/*; do load \"$f\"; done\n[[ $a == 1 ]] || exit 1",
            "for f in lib/*; do load \"$f\"; done",
            ASSERTION,
        ),
        (
            "a URL is not a line comment",
            "fetch http://host/a; [[ $a == 1 ]]",
            "fetch http://host/a; [[ -n $a ]]",
            ASSERTION,
        ),
        (
            "an array length is not a comment",
            "[[ ${#items[@]} -eq 2 ]]",
            "[[ ${#items[@]} -ge 0 ]]",
            ASSERTION,
        ),
        (
            "a quoted value spans lines",
            "[[ $out == \"first\nsecond\" ]]",
            "[[ $out == \"first\nother\" ]]",
            ASSERTION,
        ),
        (
            "whitespace in a quoted value is data",
            "[ \"$a\" = 'b c' ]",
            "[ \"$a\" = 'bc' ]",
            ASSERTION,
        ),
        (
            "a command continues after a backslash",
            "assert_contains \"$out\" \\\n  'expected'",
            "assert_contains \"$out\" \\\n  ''",
            ASSERTION,
        ),
        (
            "a condition continues after an operator",
            "[[ $a == 1 &&\n  $b == 2 ]]",
            "[[ $a == 1 &&\n  -n $b ]]",
            ASSERTION,
        ),
        (
            "a here-document carries the expected value",
            "assert_output <<'EOF'\nexpected\nEOF",
            "assert_output <<'EOF'\nother\nEOF",
            ASSERTION,
        ),
        (
            "an embedded program asserts",
            "python3 - <<'PY'\nassert value == 42\nPY",
            "python3 - <<'PY'\nassert value\nPY",
            ASSERTION,
        ),
        (
            "an if condition",
            "if [[ $code -ne 0 ]]; then\n  fail code\nfi",
            "if [[ $code -gt 9 ]]; then\n  fail code\nfi",
            ASSERTION,
        ),
        (
            "a command as the if condition",
            "if ! run_guard; then\n  fail guard\nfi",
            "if false; then\n  fail guard\nfi",
            ASSERTION,
        ),
        (
            "the failing branch",
            "if [[ $code -ne 0 ]]; then\n  exit 1\nfi",
            "if [[ $code -ne 0 ]]; then\n  echo ignored\nfi",
            ASSERTION,
        ),
        (
            "the failing command",
            "run_guard || fail guard",
            "run_guard || true",
            ASSERTION,
        ),
        ("a search", "grep -qx expected out", "", ASSERTION),
        ("arithmetic", "(( count == 2 ))", "(( count ))", ASSERTION),
        (
            "exit on error",
            "set -euo pipefail",
            "set -uo pipefail",
            ASSERTION,
        ),
        (
            "the final status",
            "exit \"$failures\"",
            "exit 0",
            ASSERTION,
        ),
        (
            "a grouped condition",
            "{ [[ $a == 1 ]]; }",
            "{ [[ -n $a ]]; }",
            ASSERTION,
        ),
        (
            "a test that is no longer called",
            "test_case() {\n  run\n}\ntest_case",
            "test_case() {\n  run\n}",
            DELETED,
        ),
        (
            "a printed name that is removed",
            "test_case() { run; }\ntest_case\necho test_case",
            "test_case() { run; }\ntest_case",
            &[],
        ),
        (
            "a commented call",
            "test_case() {\n  run\n}\nrun_test test_case",
            "test_case() {\n  run\n}\n# run_test test_case",
            DELETED,
        ),
        (
            "a test dropped from a list",
            "for name in test_kept test_case; do \"$name\"; done",
            "for name in test_kept; do \"$name\"; done",
            DELETED,
        ),
        (
            "a definition with its brace on the next line",
            "function test_case\n{\n  run\n}",
            "",
            DELETED,
        ),
        (
            "the second definition on a line",
            "test_kept() { run; }; test_case() { run; }",
            "test_kept() { run; }",
            DELETED,
        ),
        (
            "a call replaced by its name as text",
            "test_case() { run; }\ntest_case",
            "test_case() { run; }\necho test_case",
            DELETED,
        ),
        (
            "a name passed to a command that does not run it",
            "test_case() { run; }\nrun_test test_case",
            "test_case() { run; }\nnote test_case",
            DELETED,
        ),
        (
            "a call after a declaration",
            "test_case() { run; }\nlocal x\ntest_case",
            "test_case() { run; }\nlocal x",
            DELETED,
        ),
        (
            "a definition replaced by a second call",
            "test_case() { run; }\ntest_case",
            "test_case\ntest_case",
            DELETED,
        ),
        ("a conditional skip", "", "have jq || skip 'no jq'", SKIP),
        ("a skip split across lines", "", "sk\\\nip 'later'", SKIP),
        ("a quoted skip split across lines", "", "\"sk\\\nip\"", SKIP),
        ("an escaped skip", "", "\\skip", SKIP),
        (
            "a condition split across lines",
            "[\\\n[ $a == 1 ]]",
            "",
            ASSERTION,
        ),
        (
            "an operator split across lines",
            "check |\\\n| stop",
            "check",
            ASSERTION,
        ),
        ("nesting past the limit", "", &deep, SKIP),
        ("a command name past the limit", "", &long, SKIP),
        ("repeated program text past the limit", "", &repeated, SKIP),
        (
            "a skip inside a one-line if",
            "",
            "if missing; then exit 77; fi",
            SKIP,
        ),
        (
            "a new call and assertion",
            "test_case() {\n  run\n}\ntest_case",
            "test_case() {\n  run\n  [[ $a == 1 ]]\n}\ntest_new() { run; }\ntest_case\ntest_new",
            &[],
        ),
        (
            "text written by a here-document",
            "cat >stub <<'EOF'\nif busy; then exit 1; fi\nskip\nEOF",
            "cat >stub <<'EOF'\nif busy; then exit 2; fi\nskip\nskip\nEOF",
            &[],
        ),
        (
            "comments and layout",
            "# it's old\n[[ $a == 1 ]] \\\n  || exit 1 # don't",
            "# it isn't\n[[ $a == 1 ]]   || exit 1 # can't",
            &[],
        ),
        (
            "helper code",
            "run() {\n  case $1 in\n    a) echo $((1 << 2)) ;;\n  esac\n}",
            "run() {\n  case $1 in\n    b) echo $((1 << 3)) ;;\n  esac\n}",
            &[],
        ),
    ] {
        let found = compared("tests/runner.sh", before, after);
        if found != expected {
            wrong.push(format!("{label}: {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn optional_rows_describe_additions_and_helpers_without_covering_removals() {
    let diff = added_and_modified_tests()
        + &patch("tests/helper.py", "VALUE = 1", "VALUE = 2")
        + "diff --git a/tests/gone.rs b/tests/gone.rs\ndeleted file mode 100644\n--- a/tests/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-#[test] fn gone() {}\n";
    let body = "## Test changes\n- tests/new.rs | test-addition | Exercise new input.\n- tests/old.rs | test-addition | Exercise extra input.\n- tests/helper.py | fixture-change | Update the expected value.\n- tests/gone.rs | test-addition | This row is stale.";
    let inspection = diff::detect_with_images(&diff, |_| Ok(diff::Images::PatchOnly)).unwrap();
    assert_eq!(
        expected_declaration(&inspection.findings),
        "## Test changes\n\n- tests/gone.rs | deleted-test | <reason>"
    );
    let metadata = subject(HEAD, BASE, body);
    assert!(
        admit(
            metadata.clone(),
            metadata,
            &diff,
            &confirmation(&diff, BASE, HEAD, body)
        )
        .is_err()
    );
    let warnings = row_warnings(&inspection, &declared_rows(&declarations(body)));
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].lines().skip(1).collect::<Vec<_>>(),
        vec!["- tests/gone.rs | test-addition"]
    );
}
