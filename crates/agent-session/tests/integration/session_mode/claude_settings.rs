use super::{Fixture, claude_launch, fs, tmux_calls};
use pretty_assertions::assert_eq;

fn session_with_changed_rules() -> Fixture {
    let fixture = Fixture::new();
    let path = fixture.root.join("work/rules.json");
    let rules = r#"{"permissions":{"deny":["Read(/private/**)"]},"crossSessionInbound":"refuse"}"#;
    fs::write(&path, rules).unwrap();
    let (code, response) = fixture.start(&[
        "--agent",
        "claude",
        "--id",
        "rules",
        "--agent-arg=--settings",
        "--agent-arg=rules.json",
    ]);
    assert_eq!(code, 0, "{response}");
    assert!(
        claude_launch(&fixture, "rules").ends_with(&["--settings".into(), "rules.json".into()])
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), rules);

    fs::write(&path, r#"{"permissions":{"deny":["Read(/private/**)"]}}"#).unwrap();
    fixture
}

#[test]
fn restart_checks_settings_before_teardown() {
    let fixture = session_with_changed_rules();
    let record = fixture.state().join("sessions/rules/session.json");
    let before = fs::read(&record).unwrap();
    let calls = tmux_calls(&fixture.log).len();
    let (_, result) = fixture.cli(&[
        "restart",
        "rules",
        "--force",
        "--stop-timeout",
        "1",
        "--ready-timeout",
        "1",
        "--format",
        "json",
    ]);
    assert_eq!(result["error"]["code"], "invalid-claude-settings");
    assert_eq!(fs::read(&record).unwrap(), before);
    assert!(tmux_calls(&fixture.log)[calls..].iter().all(|a| !matches!(
        a[0].as_str(),
        "send-keys" | "kill-session" | "if-shell" | "new-session"
    )));
}

#[test]
fn resume_checks_settings_before_replacing_record() {
    let fixture = session_with_changed_rules();
    let record = fixture.state().join("sessions/rules/session.json");
    let before = fs::read(&record).unwrap();
    // Model a later exit without changing the stored session.
    fs::remove_file(format!("{}.launched", fixture.log.display())).unwrap();
    let (_, result) = fixture.cli(&["resume", "rules", "--format", "json"]);
    assert_eq!(result["error"]["code"], "invalid-claude-settings");
    assert_eq!(fs::read(&record).unwrap(), before);
    assert_eq!(fixture.launches(), 1);
}

#[test]
fn run_checks_provider_before_printing() {
    let fixture = Fixture::new();
    fs::write(&fixture.provider, r#"#!/bin/sh
[ "$1" = --setting-sources ] && [ "$2" = "" ] && [ "$3" = --settings ] && [ "$5" = doctor ] || exit 1
echo 'Claude Code doctor'
case "$4" in
  *futureValid*refuse*|*refuse*futureValid*) ;;
  *truncated*) exit 0 ;;
  *) echo 'Invalid settings'; echo 'private diagnostic' ;;
esac
echo 'For a full setup checkup that can also fix issues, run /doctor in a Claude Code session on this machine.'
"#).unwrap();
    let run = |source: &str| {
        fixture.cli(&[
            "run",
            "--agent",
            "claude",
            "--format",
            "json",
            "--prompt",
            "example",
            "--agent-arg=--settings",
            "--agent-arg",
            source,
        ])
    };
    fs::write(
        fixture.root.join("bad.json"),
        r#"{"crossSessionInbound":"refuse","permissions":"x"}"#,
    )
    .unwrap();
    for source in [
        r#"{"model":123}"#,
        r#"{"crossSessionInbound":"refuse","hooks":123}"#,
        "bad.json",
        r#"{"truncated":true}"#,
    ] {
        let (_, result) = run(source);
        assert!(result["error"]["code"] == "invalid-claude-settings");
        assert!(!result.to_string().contains("private diagnostic"));
        assert_eq!(fixture.launches(), 0);
    }
    let (code, response) = run(r#"{"futureValid":true}"#);
    assert_eq!(code, 0, "{response}");
    assert_eq!(fixture.launches(), 1);
}
