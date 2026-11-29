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

fn detail(error: ForgeError) -> String {
    let ForgeError::Validation {
        detail: Some(detail),
        ..
    } = error
    else {
        panic!("expected validation details")
    };
    detail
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
    let (_, _, findings) = comparison(&runner, &context(), 7, HEAD).unwrap();
    assert_eq!(expected_declaration(&findings), body);
    admit(
        subject(HEAD, BASE, body),
        subject(HEAD, BASE, body),
        &patch,
        "",
    )
    .unwrap();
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
    assert!(detail.contains("read from the provider"), "{detail}");

    let fixed = "## Test changes\n\nNone.";
    admit(
        subject(HEAD, BASE, fixed),
        subject(HEAD, BASE, fixed),
        &patch,
        "",
    )
    .unwrap();
}
