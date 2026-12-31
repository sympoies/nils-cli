//! Issue #5624: literal text must never reach the open Codex `/new` worktree
//! menu. The menu takes no typed text, and its Enter answers the highlighted
//! entry, so a refused send is the only safe outcome for literal input.
use super::*;
use pretty_assertions::assert_eq;

/// The sanitized menu capture from the issue report.
pub(super) const WORKTREE_MENU: &str = "› 1. Use current Git worktree  Keep using the current working directory\n  2. Create new Git worktree   Create a separate checkout of this repository in\n                              another directory\n  enter select · esc back\n";

/// The same menu in a narrow pane, where the entries wrap.
const NARROW_WORKTREE_MENU: &str = "› 1. Use current Git worktree  Keep using the current\n                              working directory\n  2. Create new Git worktree   Create a separate checkout\n                              of this repository in another\n                              directory\n  enter select · esc back\n";

fn menu_fixture(menu: &str) -> Fixture {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("menu-pane"), menu).unwrap();
    fixture
}

#[test]
fn menu_open_literal_text_send_is_refused_without_delivery() {
    let fixture = menu_fixture(WORKTREE_MENU);
    let output = fixture.send(&[]);
    let value = fixture.refused(&output, "send-dialog-open");
    assert_eq!(value["error"]["details"]["stage"], "admission");
    assert_eq!(value["error"]["details"]["dialog"], "selection-menu");
    assert_eq!(value["error"]["details"]["pasted"], false);
    assert_eq!(value["error"]["details"]["submitted"], false);
    assert_eq!(value["error"]["details"]["safe_to_retry"], true);
    fixture.no_delivery();
}

#[test]
fn menu_open_literal_text_is_refused_when_entries_wrap() {
    let fixture = menu_fixture(NARROW_WORKTREE_MENU);
    let output = fixture.send(&[]);
    let value = fixture.refused(&output, "send-dialog-open");
    assert_eq!(value["error"]["details"]["dialog"], "selection-menu");
    fixture.no_delivery();
}

#[test]
fn menu_text_quoted_above_an_ordinary_composer_is_not_a_menu() {
    let fixture = Fixture::new("codex");
    let pane = "› /new\n\n› 1. Use current Git worktree  Keep using the current working directory\n  2. Create new Git worktree   Create a separate checkout of this repository in\n                              another directory\n  enter select · esc back\n\n› Ask Codex to do anything\n\n  GPT-6.1 high · Context 100% left · /tmp/probe\n";
    fs::write(
        fixture.root().join("captured-layout"),
        json!({"input": "", "pane": pane}).to_string(),
    )
    .unwrap();
    let output = fixture.send(&[]);
    assert_eq!(output.code, 0, "{}", output.stderr_text());
    assert_eq!(
        output.stdout_json()["data"]["submission"]["outcome"],
        "submitted"
    );
}

#[test]
fn deliberate_keys_answer_the_open_menu() {
    let fixture = menu_fixture(WORKTREE_MENU);
    let output = fixture.send_text(None, &[]);
    assert_eq!(output.code, 0, "{}", output.stderr_text());
    let calls = fixture.calls();
    assert!(
        calls.iter().all(|call| call[0] != "paste-buffer"),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|call| call[0] == "send-keys" && call.last().is_some_and(|key| key == "Enter")),
        "{calls:?}"
    );
}

#[test]
fn send_that_opens_the_menu_reports_the_open_dialog() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("menu-pane"), WORKTREE_MENU).unwrap();
    fs::write(fixture.root().join("menu-after-enter"), "").unwrap();
    let output = fixture.send_text(Some("/new"), &[]);
    assert_eq!(output.code, 0, "{}", output.stderr_text());
    let submission = &output.stdout_json()["data"]["submission"];
    assert_eq!(submission["outcome"], "unverified");
    assert_eq!(submission["open_dialog"], "selection-menu");
}
