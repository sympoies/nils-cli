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
