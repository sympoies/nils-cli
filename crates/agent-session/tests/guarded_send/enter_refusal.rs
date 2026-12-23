//! A provider hook can take the ingress lock between the paste and an Enter.
use super::attempt::status;
use super::*;
use pretty_assertions::assert_eq;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

const GUARDS: &[&str] = &[
    "--require-empty-composer",
    "--expect-runtime",
    "runtime-one",
    "--idempotency-key",
];

/// Send while a modeled hook advertises ingress from the moment `ready` holds.
fn send_with_hook_when(
    fixture: &Fixture,
    key: &str,
    guards: &[&str],
    ready: fn(&Fixture) -> bool,
) -> CmdOutput {
    let ingress = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(
            fixture
                .root()
                .join("state/sessions/guarded/.activity-ingress.lock"),
        )
        .unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !ready(fixture) {
                assert!(Instant::now() < deadline, "the send never got that far");
                std::thread::sleep(Duration::from_millis(1));
            }
            // SAFETY: `ingress` owns this descriptor and outlives the scope.
            assert_eq!(
                unsafe { libc::flock(ingress.as_raw_fd(), libc::LOCK_SH) },
                0
            );
        });
        fixture.send(&[GUARDS, &[key], guards].concat())
    })
}

fn pasted(fixture: &Fixture) -> bool {
    // The model can be writing the last row, so skip an incomplete one.
    fs::read_to_string(fixture.root().join("calls"))
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Vec<String>>(line).ok())
        .any(|call| call[0] == "paste-buffer")
}

#[test]
fn hook_event_before_the_first_enter_reports_the_prompt_as_not_sent() {
    let fixture = Fixture::new("claude");
    let output = send_with_hook_when(&fixture, "refused", &[], pasted);
    let value = fixture.refused(&output, "send-provider-event-pending");
    assert!(
        fixture
            .calls()
            .iter()
            .all(|call| call.last().unwrap() != "Enter")
    );
    let details = &value["error"]["details"];
    assert_eq!(details["pasted"], true, "{value}");
    assert_eq!(details["cleared"], true, "{value}");
    assert_eq!(details["remaining_input"], "empty", "{value}");
    assert_eq!(details["not_sent"], true, "{value}");
    let attempt = status(&fixture, "refused");
    assert_eq!(attempt["outcome"], "not_submitted");
    assert_eq!(attempt["composer"], "absent");

    // The proof lets the caller deliver the same prompt once under a new key.
    let retry = fixture.send(&[GUARDS, &["fresh"]].concat());
    assert_eq!(retry.code, 0, "{}", retry.stdout_text());
    assert_eq!(
        fs::read_to_string(fixture.root().join("submissions"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn hook_event_before_a_retry_enter_leaves_the_outcome_unknown() {
    let fixture = Fixture::new("claude");
    // The provider ignores the first Enter, so the prompt stays in the composer.
    fixture.wrap_tmux(
        "#!/bin/sh\nfor last in \"$@\"; do :; done\nif [ \"$1 $last\" = 'send-keys Enter' ]; then\n  echo sent >> \"${0%/*}/ignored-enters\"\n  exit 0\nfi\nexec \"${0%/*}/tmux-model\" \"$@\"\n",
    );
    let output = send_with_hook_when(&fixture, "uncertain", &[], |fixture| {
        fixture.root().join("ignored-enters").exists()
    });
    let value = fixture.refused(&output, "send-provider-event-pending");
    let enters = fs::read_to_string(fixture.root().join("ignored-enters")).unwrap();
    assert_eq!(enters.lines().count(), 1);
    assert_eq!(value["error"]["details"]["cleared"], true, "{value}");
    assert!(
        value["error"]["details"].get("not_sent").is_none(),
        "{value}"
    );
    assert_eq!(status(&fixture, "uncertain")["outcome"], "unknown");
}

#[test]
fn hook_event_before_the_idle_check_reports_the_prompt_as_not_sent() {
    let fixture = Fixture::new("claude");
    // `--require-idle` sees the hook event before the last check for Enter does.
    let output = send_with_hook_when(&fixture, "idle", &["--require-idle"], pasted);
    let value = fixture.refused(&output, "send-provider-event-pending");
    let details = &value["error"]["details"];
    assert_eq!(details["guard"], "idle", "{value}");
    assert_eq!(details["not_sent"], true, "{value}");
    assert_eq!(status(&fixture, "idle")["outcome"], "not_submitted");
    assert!(!fixture.root().join("submissions").exists());
}

fn assert_unproven(fixture: &Fixture, output: &CmdOutput, key: &str) {
    let value = fixture.refused(output, "send-provider-event-pending");
    let details = &value["error"]["details"];
    assert!(details.get("not_sent").is_none(), "{value}");
    assert_eq!(status(fixture, key)["outcome"], "unknown");
    assert_eq!(details["paste_removed"], false, "{value}");
}

/// Somebody presses Enter after the given composer capture that follows the
/// paste. The hook of that prompt then refuses the send, whose cleanup finds an
/// empty composer.
fn send_with_terminal_enter(
    fixture: &Fixture,
    key: &str,
    guards: &[&str],
    capture: &str,
) -> CmdOutput {
    fixture.wrap_tmux(
        &r#"#!/bin/sh
root=${0%/*}
"$root/tmux-model" "$@"
code=$?
if [ "$1" = capture-pane ] && grep -q paste-buffer "$root/calls"; then
    echo capture >> "$root/captures"
    if [ "$(wc -l < "$root/captures")" -eq CAPTURE ]; then
        "$root/tmux-model" send-keys -t %42 Enter
        sleep 0.3
    fi
fi
exit "$code"
"#
        .replace("CAPTURE", capture),
    );
    let output = send_with_hook_when(fixture, key, guards, |fixture| {
        fixture.root().join("submissions").exists()
    });
    assert!(fixture.root().join("submissions").exists());
    output
}

#[test]
fn enter_from_the_terminal_leaves_the_outcome_unknown() {
    let fixture = Fixture::new("claude");
    // The third capture belongs to the last composer check.
    let output = send_with_terminal_enter(&fixture, "terminal", &[], "3");
    assert_unproven(&fixture, &output, "terminal");
}

#[test]
fn enter_from_the_terminal_before_the_idle_check_is_not_reported_as_not_sent() {
    let fixture = Fixture::new("claude");
    let output = send_with_terminal_enter(&fixture, "terminal-idle", &["--require-idle"], "1");
    let value = fixture.refused(&output, "send-provider-event-pending");
    let details = &value["error"]["details"];
    assert_eq!(details["guard"], "idle", "{value}");
    assert_eq!(details["paste_removed"], false, "{value}");
    assert!(details.get("not_sent").is_none(), "{value}");
}

#[test]
fn paste_that_cannot_be_removed_leaves_the_outcome_unknown() {
    let fixture = Fixture::new("claude");
    fs::write(fixture.root().join("backspace-ignored"), "").unwrap();
    let output = send_with_hook_when(&fixture, "stuck", &[], pasted);
    assert_unproven(&fixture, &output, "stuck");
    assert!(!fixture.root().join("submissions").exists());
}
