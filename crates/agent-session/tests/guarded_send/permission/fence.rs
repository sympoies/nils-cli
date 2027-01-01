//! External Claude version boundaries use only synthetic provider binaries.
use super::*;
use pretty_assertions::assert_eq;

pub(super) const FORK: &str = "──────── @task ─\n❯ fork draft\n────────────────\n";
const TITLE: &str = "─── session title ─────────\n";
const DIALOG: &str = "Bash command\n  fixture-operation\n\nDo you want to proceed?\n❯ 1. Yes\n  2. Yes, and don't ask again\n  3. No\nEsc to cancel · Tab to amend\n";

/// Claude Code 2.1.354 spells the footer lower case and leads with the amend
/// hint, so the cancel phrase is no longer the leading text of the row.
const FOOTER_2_1_354: &str = "tab to amend · esc to cancel";

/// Captured from a Claude Code 2.1.354 MCP permission dialog on an 80-column
/// pane (session title replaced with a synthetic label).
const REPORT_FOOTER_2_1_354: &str =
    "tab to amend · ctrl+x r to report unwanted prompt · esc to cancel";
const REPORT_ONLY_FOOTER_2_1_354: &str = "ctrl+x r to report unwanted prompt · esc to cancel";

fn pending_with_footer(version: &str, footer: &str, titled: bool) -> Fixture {
    let mut screen = format!(
        "Bash command\n  fixture-operation\n\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n\n{footer}\n"
    );
    if titled {
        screen.push_str("──────────── session title ────────────\n");
    }
    let f = pending(version);
    pane(&f, &screen);
    f
}

fn pending(version: &str) -> Fixture {
    let f = Fixture::new("claude");
    set_version(&f, version);
    hook(&f, "UserPromptSubmit", None);
    hook(&f, "PreToolUse", Some("call-one"));
    hook(&f, "PermissionRequest", None);
    pane(&f, DIALOG);
    f
}

pub(super) fn set_version(f: &Fixture, version: &str) {
    let provider = fixture_version(f, version);
    let path = f.root().join("state/sessions/guarded/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["agent_bin"] = json!(provider);
    fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
}

pub(super) fn pane(f: &Fixture, screen: &str) {
    fs::write(
        f.root().join("captured-layout"),
        json!({"input":"", "pane":screen, "prefix_end":[2, 1]}).to_string(),
    )
    .unwrap();
}

fn approve(f: &Fixture) -> CmdOutput {
    f.send_text(
        None,
        &[
            "--expect-runtime",
            "runtime-one",
            "--expect-provider-session",
            "provider-one",
        ],
    )
}

fn admitted(f: &Fixture) {
    let out = approve(f);
    assert_eq!(out.code, 0, "{} {}", out.stdout_text(), out.stderr_text());
    assert_eq!(
        f.calls()
            .iter()
            .filter(|c| c[0] == "send-keys" && c.last().unwrap() == "Enter")
            .count(),
        1
    );
    let receipt: Value = serde_json::from_slice(
        &fs::read(
            f.root()
                .join("state/sessions/guarded/permission-terminal-admission.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["reason"], "permission-provider-version-unsupported");
    assert_eq!(receipt["runtime_id"], "runtime-one");
    assert_eq!(receipt.as_object().unwrap().len(), 5);
    assert_eq!(
        receipt["schema_version"],
        "agent-session.permission-terminal-admission.v1"
    );
    assert_eq!(receipt["key"], "enter");
    assert!(receipt["checked_at"].is_string());
}

#[test]
fn claude_permission_below_fence_admits_guarded_dialog_key() {
    admitted(&pending("2.1.316"));
}

#[test]
fn claude_permission_above_fence_admits_guarded_dialog_key() {
    admitted(&pending("2.1.318"));
}

#[test]
fn claude_permission_titled_pane_admits_guarded_dialog_key() {
    let f = pending("2.1.325");
    pane(&f, &format!("{DIALOG}─── session title ─────────\n"));
    admitted(&f);
}

#[test]
fn claude_permission_current_footer_admits_guarded_dialog_key() {
    for titled in [false, true] {
        admitted(&pending_with_footer("2.1.354", FOOTER_2_1_354, titled));
    }
}

#[test]
fn claude_permission_bare_footer_on_a_yes_and_row_admits_guarded_dialog_key() {
    // Claude Code 2.1.354 drops the amend hint while a `Yes, and ...` row is
    // selected, so the same dialog ends with the bare cancel phrase.
    for title in ["", "─── session title ───\n"] {
        let f = pending("2.1.354");
        pane(
            &f,
            &format!(
                "Bash command\n  fixture-operation\n\nDo you want to proceed?\n  1. Yes\n❯ 2. Yes, and don’t ask again for: fixture-operation\n  3. No\n\nesc to cancel\n{title}"
            ),
        );
        admitted(&f);
    }
}

#[test]
fn claude_permission_countdown_dialog_admits_guarded_dialog_key() {
    // Claude Code 2.1.354 can draw a warning and a countdown above the question.
    let f = pending("2.1.354");
    pane(
        &f,
        "Bash command\n  fixture-operation\n\nThis command removes fixture files\nClaude Code will automatically block this request in 0:45 (fixture text)\n\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n\ntab to amend · esc to cancel\n──── session title ─\n",
    );
    admitted(&f);
}

#[test]
fn claude_permission_current_footer_refuses_a_row_that_only_mentions_it() {
    // The admission reads the footer row, so a sentence that merely contains
    // the phrase is not a dialog footer.
    for footer in [
        "the prompt says esc to cancel to leave",
        "note: tab to amend · esc to cancel now",
        "esc to cancel now",
        "note: tab to amend · esc to cancel",
    ] {
        let f = pending_with_footer("2.1.354", footer, false);
        f.refused(&approve(&f), "permission-dialog-unobservable");
        f.no_delivery();
    }
}

fn pending_file_dialog(question: &str, title: &str) -> Fixture {
    let f = pending("2.1.354");
    pane(
        &f,
        &format!(
            "Edit file\n  fixture.txt\n  1 -old\n  1 +new\n\n{question}\n❯ 1. Yes\n  2. Yes, and switch to accept edits (auto-approve file edits and common file commands) for this\n     session (shift+tab)\n  3. No\n\ntab to amend · esc to cancel\n{title}"
        ),
    );
    f
}

/// Claude Code 2.1.354 names the action and the file in these questions.
fn file_dialog_admitted(question: &str) {
    for title in ["", "─── session title ───\n"] {
        admitted(&pending_file_dialog(question, title));
    }
}

#[test]
fn claude_permission_file_create_dialog_admits_guarded_dialog_key() {
    file_dialog_admitted("Do you want to create my new fixture.txt?");
}

#[test]
fn claude_permission_file_edit_dialog_admits_guarded_dialog_key() {
    file_dialog_admitted("Do you want to make this edit to fixture.txt?");
}

#[test]
fn claude_permission_file_overwrite_dialog_admits_guarded_dialog_key() {
    file_dialog_admitted("Do you want to overwrite fixture.txt?");
}

#[test]
fn claude_permission_file_dialog_refuses_a_row_that_only_contains_the_question() {
    for question in [
        "note: Do you want to overwrite fixture.txt?",
        "Do you want to overwrite fixture.txt? Answer below",
        "Do you want to overwrite fixture.txt? Are you sure?",
        "Do you want to create ?",
    ] {
        let f = pending_file_dialog(question, "");
        f.refused(&approve(&f), "permission-dialog-unobservable");
        f.no_delivery();
    }
}

#[test]
fn claude_permission_in_fence_keeps_hook_only_even_with_visible_dialog() {
    let f = pending("2.1.317");
    f.refused(&approve(&f), "claude-permission-hook-required");
    f.no_delivery();
}

#[test]
fn claude_permission_unreadable_version_is_retryable_then_rechecks_binary() {
    let f = pending("unreadable");
    let body = f.refused(&approve(&f), "permission-provider-version-unavailable");
    assert_eq!(body["error"]["details"]["retryable"], true);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("attached terminal")
    );
    f.no_delivery();
    set_version(&f, "2.1.318");
    admitted(&f);
}

#[test]
fn claude_permission_outside_fence_refuses_composer_and_unreadable_dialog() {
    for screen in [
        "",
        "Do you want to proceed?\n❯ composer draft\n",
        "historical dialog\nDo you want to proceed?\n❯ 1. Yes\n  3. No\nEsc to cancel\n────────────────────────────\n❯ draft\n────────────────────────────",
        "Do you want to proceed?\n❯ 1. Yes\n─── unexpected rule ───\n3. No\nEsc to cancel\n─── session title ───",
        "Do you want to proceed?\n❯ 1. Yes\n3. No\nEsc to cancel\n❯ draft\n─── session title ───",
        "Do you want to proceed?\n❯ 1. Yes\n3. No\nEsc to cancel\n────────────────────────────",
    ] {
        let f = pending("2.1.318");
        pane(&f, screen);
        f.refused(&approve(&f), "permission-dialog-unobservable");
        f.no_delivery();
    }
    for flag in ["capture-fails", "capture-oversize"] {
        let f = pending("2.1.318");
        fs::write(f.root().join(flag), "").unwrap();
        f.refused(&approve(&f), "permission-dialog-unobservable");
        f.no_delivery();
    }
}

#[test]
fn claude_permission_outside_fence_refuses_text_even_with_allow_blocked() {
    let f = pending("2.1.318");
    f.refused(
        &f.send_text(Some("yes"), &["--allow-blocked"]),
        "permission-terminal-input-unsupported",
    );
    f.no_delivery();
    f.refused(
        &f.send_text(None, &["--key", "enter", "--expect-runtime", "runtime-one"]),
        "permission-terminal-input-unsupported",
    );
    f.no_delivery();
}

#[test]
fn permission_key_refuses_a_dialog_over_a_focused_fork() {
    let f = pending("2.1.354");
    pane(&f, &format!("{FORK}{DIALOG}"));
    let output = f.send_text(None, &[]);
    f.no_delivery();
    f.refused(&output, "permission-dialog-unobservable");
}

#[test]
fn titled_permission_refuses_direct_enter_over_a_fork() {
    let f = pending("2.1.354");
    pane(&f, &format!("{FORK}{DIALOG}{TITLE}"));
    let output = f.send_text(None, &[]);
    f.no_delivery();
    f.refused(&output, "permission-dialog-unobservable");
}

#[test]
fn titled_permission_refuses_guarded_enter_over_a_fork() {
    let f = pending("2.1.354");
    let dialog = DIALOG.replace("Esc to cancel · Tab to amend", FOOTER_2_1_354);
    pane(&f, &format!("{FORK}{dialog}{TITLE}"));
    let output = approve(&f);
    f.no_delivery();
    f.refused(&output, "conversation-switch-unfollowed");
}

#[test]
fn permission_refuses_an_ambiguous_fork_frame() {
    for prefix in [
        "──────── @task ─\n",
        " @task ─\n❯ draft\n────────────────\n",
        "──────── @task ─\n❯ draft\n────────────────\n❯ /model\n────────────────\n",
        "──────── @task ─\n❯ draft\n────────────────\n────────────────\n❯ 1. Yes\n  2. No\n────────────────\n",
    ] {
        let f = pending("2.1.354");
        pane(&f, &format!("{prefix}{DIALOG}"));
        let output = f.send_text(None, &[]);
        f.no_delivery();
        f.refused(&output, "permission-dialog-unobservable");
    }
}

#[test]
fn claude_command_rules_do_not_hide_a_fork_from_guarded_enter() {
    for dialog in [
        "Settings Status Config Usage Stats\n───────▲────────\nEsc to cancel",
        "Select model\n  ❯ 1. Model\nEnter to set as default · Esc to cancel",
        "Effort\n  ───────▲────────\nEnter to confirm · Esc to cancel",
    ] {
        let f = Fixture::new("claude");
        pane(&f, &format!("{FORK}────────────────\n{dialog}\n"));
        let output = f.send_text(None, &["--require-idle"]);
        f.no_delivery();
        f.refused(&output, "conversation-switch-unfollowed");
    }
}

#[test]
fn titled_main_composer_below_an_old_fork_admits_permission() {
    let f = pending("2.1.354");
    pane(
        &f,
        &format!("{FORK}─── main title ─\n❯ \n────────────────\n{DIALOG}{TITLE}"),
    );
    admitted(&f);
}

#[test]
fn claude_permission_report_footer_admits_all_four_keys() {
    // Captured 80-column two-choice Claude Code 2.1.354 MCP permission pane
    // (session title replaced with a synthetic label).
    let captured = format!(
        " Do you want to proceed?\n ❯ 1. Yes\n   2. No\n {REPORT_FOOTER_2_1_354}\n─────────────────────────────────────────────────────── Session title ─\n"
    );
    let mut failures = Vec::new();
    for key in ["Enter", "Escape", "Up", "Down"] {
        let f = pending("2.1.354");
        pane(&f, &captured);
        let out = send(&f, &["--key", &key.to_lowercase()]);
        if out.code != 0 {
            failures.push((key, out.stdout_json()["error"]["code"].clone()));
            continue;
        }
        let sent: Vec<String> = f
            .calls()
            .into_iter()
            .filter(|c| matches!(c[0].as_str(), "send-keys" | "paste-buffer"))
            .map(|c| c.last().unwrap().clone())
            .collect();
        assert_eq!(sent, [key]);
    }
    assert_eq!(failures, Vec::new());
}

#[test]
fn claude_permission_report_footer_without_amend_and_wrapped_admits_key() {
    // Captured 80-column three-choice pane with "Yes, and ..." selected:
    // the amend hint is hidden while the report hint remains.
    let captured_no_amend = format!(
        " Do you want to proceed?\n   1. Yes\n ❯ 2. Yes, and don't ask again for sample — Check sample commands in ~\n   3. No\n {REPORT_ONLY_FOOTER_2_1_354}\n─────────────────────────────────────────────────────── Session title ─\n"
    );
    let f = pending("2.1.354");
    pane(&f, &captured_no_amend);
    admitted(&f);

    // Constructed wrapped footers for narrow panes.
    for footer in [
        "tab to amend · ctrl+x r to report\nunwanted prompt · esc to cancel",
        "tab to amend ·\nctrl+x r to report unwanted prompt ·\nesc to cancel",
        "tab to amend · ctrl+x r to report unwanted prompt\n· esc to cancel",
        "ctrl+x r to report unwanted prompt\n· esc to cancel",
    ] {
        for titled in [false, true] {
            admitted(&pending_with_footer("2.1.354", footer, titled));
        }
    }
}

#[test]
fn claude_permission_report_footer_refuses_invalid_variants_scrollback_and_batches() {
    for footer in [
        "tab to amend · ctrl+x z to inspect · esc to cancel",
        "ctrl+x z to inspect · esc to cancel",
        "ctrl+x r to report unwanted prompt · tab to amend · esc to cancel",
        "esc to cancel · tab to amend",
        "tab to amend · tab to amend · esc to cancel",
        "note: tab to amend · ctrl+x r to report unwanted prompt · esc to cancel",
        "tab to amend · ctrl+x r to report unwanted prompt · esc to cancel now",
        "tab to amend\nesc to cancel",
        "unknown hint ·\nesc to cancel",
        "note: tab to amend ·\nesc to cancel",
    ] {
        let f = pending_with_footer("2.1.354", footer, false);
        f.refused(&approve(&f), "permission-dialog-unobservable");
        f.no_delivery();
    }

    // Dialog with report footer in scrollback above a live composer.
    let f = pending("2.1.354");
    pane(
        &f,
        &format!(
            "historical dialog\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n{REPORT_FOOTER_2_1_354}\n────────────────────────────\n❯ draft\n────────────────────────────\n"
        ),
    );
    f.refused(&approve(&f), "permission-dialog-unobservable");
    f.no_delivery();

    // Text and batched keys remain refused on the new footer.
    let f = pending_with_footer("2.1.354", REPORT_FOOTER_2_1_354, true);
    for input in [
        &["--text", "yes", "--allow-blocked"][..],
        &["--key", "down", "--key", "enter"],
    ] {
        f.refused(&send(&f, input), "permission-terminal-input-unsupported");
    }
    f.no_delivery();
}
