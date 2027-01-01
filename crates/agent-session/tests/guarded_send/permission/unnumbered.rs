//! Claude Code 2.1.354 tool permission pane with synthetic tool details.
use super::*;
use pretty_assertions::assert_eq;

const DIALOG: &str = include_str!("../../fixtures/claude-permission-2.1.354.txt");
const TITLE: &str = "──────────────────────────────── Session title ─";

fn pending(screen: &str) -> Fixture {
    let f = Fixture::new("claude");
    fence::set_version(&f, "2.1.354");
    hook(&f, "UserPromptSubmit", None);
    hook_tool(&f, "PreToolUse", Some("sample-call"), "mcp__example__read");
    hook_tool(&f, "PermissionRequest", None, "mcp__example__read");
    fence::pane(&f, screen);
    f
}

fn writes(f: &Fixture) -> Vec<String> {
    f.calls()
        .into_iter()
        .filter(|c| matches!(c[0].as_str(), "send-keys" | "paste-buffer"))
        .map(|c| c.last().unwrap().clone())
        .collect()
}

#[test]
fn unnumbered_permission_delivers_each_key_once_on_either_selection() {
    let yes = DIALOG.replace("❯ No\n   Yes", "  No\n ❯ Yes");
    let mut failures = Vec::new();
    for (selected, screen) in [("No", DIALOG), ("Yes", yes.as_str())] {
        for key in ["Enter", "Escape", "Up", "Down"] {
            let f = pending(screen);
            let out = send(&f, &["--key", &key.to_lowercase()]);
            if out.code != 0 {
                failures.push((selected, key, out.stdout_json()["error"]["code"].clone()));
                continue;
            }
            assert_eq!(writes(&f), [key]);
        }
    }
    std::assert_eq!(failures, Vec::new());
}

#[test]
fn unnumbered_permission_refuses_enter_over_a_focused_fork() {
    let yes = DIALOG.replace("❯ No\n   Yes", "  No\n ❯ Yes");
    for dialog in [DIALOG, yes.as_str()] {
        let (untitled, _) = dialog.split_once(TITLE).unwrap();
        for screen in [dialog, untitled] {
            let f = pending(&format!("{}{screen}", fence::FORK));
            let out = send(&f, &["--key", "enter"]);
            f.no_delivery();
            f.refused(&out, "permission-dialog-unobservable");
        }
    }
}

#[test]
fn unnumbered_permission_requires_the_whole_live_block() {
    const FOOTER: &str = "tab to amend · esc to cancel";
    let f = pending(DIALOG);
    for screen in [
        format!("{DIALOG}────────────\n❯ draft\n────────────\n"),
        DIALOG.replace("Yes", "Yes\n   Always"),
        DIALOG.replace("❯ No\n   Yes", "❯ Yes\n   No"),
        DIALOG.replace("   Yes", " ❯ Yes"),
        DIALOG.replace("❯ No", "  No"),
        DIALOG.replace("❯ No", "❯No"),
        DIALOG.replace(FOOTER, ""),
        DIALOG.replace(FOOTER, "tab to amend · esc to cancel now"),
        DIALOG.replace(FOOTER, "Press esc to cancel"),
        DIALOG.replace(FOOTER, "Esc to cancel"),
        DIALOG.replace("Do you want to proceed?", ""),
    ] {
        fence::pane(&f, &screen);
        f.refused(
            &send(&f, &["--key", "enter"]),
            "permission-dialog-unobservable",
        );
    }
    f.no_delivery();
}

#[test]
fn unnumbered_permission_refuses_output_after_the_footer() {
    let f = pending(DIALOG);
    for row in [
        "─ draft",
        "── draft ─",
        "─── draft",
        "───draft ─",
        "─── draft─",
        "───  draft ─",
        "─── draft  ─",
        "───  ─",
        "─── ─ ─",
        "─── draft\ttext ─",
        "─── draft ──",
        "─── draft ─ more",
        " ─── draft ─",
        "─── draft ─ ",
        "─── first ─\n─── second ─",
    ] {
        fence::pane(&f, &DIALOG.replace(TITLE, row));
        let out = send(&f, &["--key", "enter"]);
        std::assert_eq!(writes(&f), Vec::<String>::new(), "{row:?}");
        f.refused(&out, "permission-dialog-unobservable");
    }
    f.no_delivery();
}

#[test]
fn unnumbered_permission_accepts_a_short_title_rule_or_no_title() {
    for row in ["─── A long session title ─", ""] {
        let f = pending(&DIALOG.replace(TITLE, row));
        let out = send(&f, &["--key", "enter"]);
        assert_eq!(out.code, 0, "{}", out.stdout_text());
        assert_eq!(writes(&f), ["Enter"]);
    }
}

#[test]
fn unnumbered_permission_refuses_text_and_batches() {
    let f = pending(DIALOG);
    for input in [
        &["--text", "yes", "--allow-blocked"][..],
        &["--key", "down", "--key", "enter"],
    ] {
        f.refused(&send(&f, input), "permission-terminal-input-unsupported");
    }
    f.no_delivery();
}

#[test]
fn unnumbered_permission_accepts_bare_newline_with_bare_footer() {
    let f = pending(&DIALOG.replace("tab to amend · ", ""));
    let out = send(&f, &["--text", "\n"]);
    assert_eq!(out.code, 0, "{}", out.stdout_text());
    assert_eq!(writes(&f), ["Enter"]);
}

#[test]
fn unnumbered_permission_rechecks_before_the_next_key() {
    let f = pending(DIALOG);
    let out = send(&f, &["--key", "down"]);
    assert_eq!(out.code, 0, "{}", out.stdout_text());
    fence::pane(&f, "❯ draft\n");
    f.refused(
        &send(&f, &["--key", "enter"]),
        "permission-dialog-unobservable",
    );
    assert_eq!(writes(&f), ["Down"]);
}

#[test]
fn unnumbered_permission_report_footer_admits_all_four_keys() {
    const OLD_FOOTER: &str = "tab to amend · esc to cancel";
    const REPORT_FOOTER: &str = "tab to amend · ctrl+x r to report unwanted prompt · esc to cancel";
    let with_report = DIALOG.replace(OLD_FOOTER, REPORT_FOOTER);
    let yes = with_report.replace("❯ No\n   Yes", "  No\n ❯ Yes");
    let mut failures = Vec::new();
    for (selected, screen) in [("No", with_report.as_str()), ("Yes", yes.as_str())] {
        for key in ["Enter", "Escape", "Up", "Down"] {
            let f = pending(screen);
            let out = send(&f, &["--key", &key.to_lowercase()]);
            if out.code != 0 {
                failures.push((selected, key, out.stdout_json()["error"]["code"].clone()));
                continue;
            }
            assert_eq!(writes(&f), [key]);
        }
    }
    assert_eq!(failures, Vec::new());
}

#[test]
fn unnumbered_permission_report_footer_without_amend_admits_key() {
    const OLD_FOOTER: &str = "tab to amend · esc to cancel";
    let f = pending(&DIALOG.replace(
        OLD_FOOTER,
        "ctrl+x r to report unwanted prompt · esc to cancel",
    ));
    let out = send(&f, &["--key", "enter"]);
    assert_eq!(out.code, 0, "{}", out.stdout_text());
    assert_eq!(writes(&f), ["Enter"]);
}

#[test]
fn unnumbered_permission_refuses_invalid_report_footers_and_scrollback() {
    const OLD_FOOTER: &str = "tab to amend · esc to cancel";
    const REPORT_FOOTER: &str = "tab to amend · ctrl+x r to report unwanted prompt · esc to cancel";
    let with_report = DIALOG.replace(OLD_FOOTER, REPORT_FOOTER);
    let f = pending(&with_report);
    for screen in [
        DIALOG.replace(
            OLD_FOOTER,
            "tab to amend · ctrl+x z to inspect · esc to cancel",
        ),
        DIALOG.replace(OLD_FOOTER, "ctrl+x z to inspect · esc to cancel"),
        DIALOG.replace(
            OLD_FOOTER,
            "ctrl+x r to report unwanted prompt · tab to amend · esc to cancel",
        ),
        DIALOG.replace(OLD_FOOTER, "tab to amend · tab to amend · esc to cancel"),
        DIALOG.replace(
            OLD_FOOTER,
            "note: tab to amend · ctrl+x r to report unwanted prompt · esc to cancel",
        ),
        DIALOG.replace(
            OLD_FOOTER,
            "tab to amend · ctrl+x r to report unwanted prompt · esc to cancel now",
        ),
        DIALOG.replace(
            OLD_FOOTER,
            "tab to amend · ctrl+x r to report\nunwanted prompt · esc to cancel",
        ),
        DIALOG.replace(
            OLD_FOOTER,
            "tab to amend ·\nctrl+x r to report unwanted prompt ·\nesc to cancel",
        ),
        DIALOG.replace(
            OLD_FOOTER,
            "tab to amend · ctrl+x r to report unwanted prompt\n· esc to cancel",
        ),
        DIALOG.replace(
            OLD_FOOTER,
            "ctrl+x r to report unwanted prompt\n· esc to cancel",
        ),
        DIALOG.replace(OLD_FOOTER, "tab to amend\nesc to cancel"),
        DIALOG.replace(OLD_FOOTER, "tab to amend ·\nunknown hint ·\nesc to cancel"),
        format!("{with_report}────────────\n❯ draft\n────────────\n"),
    ] {
        fence::pane(&f, &screen);
        f.refused(
            &send(&f, &["--key", "enter"]),
            "permission-dialog-unobservable",
        );
    }
    f.no_delivery();

    fence::pane(&f, &with_report);
    for input in [
        &["--text", "yes", "--allow-blocked"][..],
        &["--key", "down", "--key", "enter"],
    ] {
        f.refused(&send(&f, input), "permission-terminal-input-unsupported");
    }
    f.no_delivery();
}
