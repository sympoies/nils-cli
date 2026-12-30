//! Claude Code 2.1.354, captured at 110x36 in a private tmux with a synthetic plan.
use super::*;
use pretty_assertions::assert_eq;

const PLAN: &str = include_str!("../../fixtures/claude-plan-2.1.354.txt");
// Entering /plan from bypassPermissions changes the first option. At 80
// columns Claude wraps the option and elides part of the plan path.
const BYPASS: &str = include_str!("../../fixtures/claude-plan-2.1.354-bypass-110.txt");
const NARROW: &str = include_str!("../../fixtures/claude-plan-2.1.354-bypass-80.txt");
const RECEIPT: &str = "state/sessions/guarded/permission-terminal-admission.json";

fn pending() -> Fixture {
    let f = Fixture::new("claude");
    fence::set_version(&f, "2.1.354");
    hook(&f, "UserPromptSubmit", None);
    hook_tool(&f, "PreToolUse", Some("plan-call"), "ExitPlanMode");
    hook_tool(&f, "PermissionRequest", None, "ExitPlanMode");
    fence::pane(&f, PLAN);
    f
}

fn send(f: &Fixture, input: &[&str]) -> CmdOutput {
    let state = f.root().join("state");
    let tmux = f.root().join("tmux");
    let mut args = vec![
        "--state-dir",
        state.to_str().unwrap(),
        "send",
        "guarded",
        "--tmux-bin",
        tmux.to_str().unwrap(),
        "--format",
        "json",
    ];
    args.extend_from_slice(input);
    run_fixture(f.root(), &args)
}

#[test]
fn claude_plan_escape_dismisses_once() {
    let f = pending();
    let out = send(&f, &["--key", "escape"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout_text(), out.stderr_text());
    let calls = f.calls();
    let writes: Vec<_> = calls
        .iter()
        .filter(|c| matches!(c[0].as_str(), "send-keys" | "paste-buffer"))
        .map(|c| c.last().unwrap().as_str())
        .collect();
    assert_eq!(writes, ["Escape"]);
    let receipt: Value =
        serde_json::from_slice(&fs::read(f.root().join(RECEIPT)).unwrap()).unwrap();
    assert_eq!(receipt["key"], "escape");
    assert_eq!(receipt.as_object().unwrap().len(), 5);
}

#[test]
fn claude_plan_refuses_selection_text_and_batches() {
    let f = pending();
    for input in [
        &["--key", "enter"][..],
        &["--key", "up"],
        &["--key", "down"],
        &["--text", "\r"],
        &["--text", "\n"],
        &["--text", "\r\n"],
        &["--text", "1", "--allow-blocked"],
        &["--key", "1", "--allow-blocked"],
        &["--key", "escape", "--key", "escape"],
        &["--key", "escape", "--key", "enter"],
    ] {
        f.refused(&send(&f, input), "permission-terminal-input-unsupported");
    }
    f.no_delivery();
    assert!(!f.root().join(RECEIPT).exists());
}

#[test]
fn claude_plan_needs_live_frame() {
    let f = pending();
    for screen in [
        format!("{PLAN}────────────\n❯ draft\n────────────\n"),
        "Example output\nWould you like to proceed?\n".to_owned(),
        NARROW.replace("      session", "      unexpected"),
        BYPASS.replace("no further prompts", "other output"),
        PLAN.replace("esc to cancel", "cancel"),
        PLAN.replace("❯ 1.", "  1."),
        PLAN.replace("2. Yes, manually approve edits", "2. Other"),
    ] {
        fence::pane(&f, &screen);
        f.refused(
            &send(&f, &["--key", "escape"]),
            "permission-dialog-unobservable",
        );
    }
    f.no_delivery();
    assert!(!f.root().join(RECEIPT).exists());
}

#[test]
fn claude_plan_list_explains_manual_approval_without_authorizing_send() {
    let f = pending();
    let out = permission(&f, &["list", "guarded", "--format", "json"]);
    let value = f.refused(&out, "permission-provider-version-unsupported");
    let message = value["error"]["message"].as_str().unwrap();
    assert_eq!(value["error"]["details"]["recovery"]["kind"], "operator");
    assert!(
        message.contains("permission list cannot approve"),
        "{message}"
    );
    assert!(
        message.contains("agent-session attach guarded"),
        "{message}"
    );
    assert!(
        message.contains("agent-session send guarded --key escape"),
        "{message}"
    );
    let plain = permission(&f, &["list", "guarded"]);
    assert_eq!(plain.code, 1);
    assert!(plain.stderr_text().contains(message));
    fence::pane(&f, "❯ draft\n");
    f.refused(
        &send(&f, &["--key", "escape"]),
        "permission-dialog-unobservable",
    );
    f.no_delivery();
    assert!(!f.root().join(RECEIPT).exists());
}

#[test]
fn claude_plan_inventory_skips_observation_during_ingress() {
    use std::os::fd::AsRawFd;
    let f = pending();
    let ingress = fs::File::open(
        f.root()
            .join("state/sessions/guarded/.activity-ingress.lock"),
    )
    .unwrap();
    // SAFETY: keep the owned descriptor live until both probes finish.
    assert_eq!(
        unsafe { libc::flock(ingress.as_raw_fd(), libc::LOCK_SH) },
        0
    );
    let out = permission(&f, &["list", "guarded", "--format", "json"]);
    let value = f.refused(&out, "permission-provider-version-unsupported");
    assert!(!value["error"]["message"].as_str().unwrap().contains("plan"));
    f.refused(
        &send(&f, &["--key", "escape"]),
        "send-provider-event-pending",
    );
    assert!(!f.calls().iter().any(|c| c[0] == "capture-pane"));
    f.no_delivery();
}

fn check_bypass_plan(screen: &str) {
    let f = pending();
    fence::pane(&f, screen);
    let out = send(&f, &["--key", "escape"]);
    assert_eq!(out.code, 0, "{}", out.stdout_text());
    let writes: Vec<_> = f
        .calls()
        .into_iter()
        .filter(|c| c[0] == "send-keys")
        .collect();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].last().unwrap(), "Escape");

    let f = pending();
    fence::pane(&f, screen);
    for input in [["--key", "enter"], ["--text", "1"]] {
        f.refused(&send(&f, &input), "permission-terminal-input-unsupported");
    }
    let list = permission(&f, &["list", "guarded", "--format", "json"]);
    let body = f.refused(&list, "permission-provider-version-unsupported");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("agent-session attach guarded")
    );
    f.no_delivery();
}

#[test]
fn claude_plan_bypass_dismisses_without_selecting_a_mode() {
    check_bypass_plan(BYPASS);
}

#[test]
fn claude_plan_bypass_wrapped_option_dismisses_without_selecting_a_mode() {
    check_bypass_plan(NARROW);
}

#[test]
fn claude_plan_refuses_escape_over_a_fork() {
    for plan in [PLAN, BYPASS, NARROW] {
        let f = pending();
        fence::pane(&f, &format!("{}{plan}", fence::FORK));
        let output = send(&f, &["--key", "escape"]);
        f.no_delivery();
        f.refused(&output, "permission-dialog-unobservable");
    }
}
