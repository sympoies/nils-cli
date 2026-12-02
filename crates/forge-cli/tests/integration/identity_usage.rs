//! `forge-cli identity usage`: grouping, window and output shape over a fixture audit trail.
use nils_test_support::bin::resolve;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;
use std::process::{Command, Output};

fn record(ts: &str, principal: Option<&str>, site: Option<&str>, outcome: &str) -> String {
    json!({"schema_version":"forge.identity.audit.v1","timestamp":ts,"principal":principal,"caller_site":site,"command":if ts.ends_with("00:10:00Z") { "pr merge" } else { "issue view" },"outcome":outcome}).to_string()
}

fn fixture() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("state/forge-cli");
    fs::create_dir_all(&dir).unwrap();
    let lines = [
        record(
            "2026-01-01T23:00:00Z",
            Some("one"),
            Some("sync"),
            "authorized",
        ),
        record(
            "2026-01-02T00:00:00Z",
            Some("one"),
            Some("sync"),
            "authorized",
        ),
        record(
            "2026-01-02T00:00:01Z",
            Some("one"),
            Some("sync"),
            "execution_succeeded",
        ),
        record(
            "2026-01-02T00:10:00Z",
            Some("one"),
            Some("sync"),
            "authorized",
        ),
        r#"{"timestamp":"2026-01-02T00:20:00Z","principal":"one","outcome":"authorized"}"#
            .to_owned(),
        record(
            "2026-01-02T00:30:00Z",
            Some("two"),
            Some("triage"),
            "authorized",
        ),
        record(
            "2026-01-02T00:40:00Z",
            Some("two"),
            Some("triage"),
            "identity_denied",
        ),
        record(
            "2026-01-03T00:00:00Z",
            Some("two"),
            Some("triage"),
            "authorized",
        ),
    ];
    fs::write(dir.join("identity-audit.jsonl"), lines.join("\n") + "\n").unwrap();
    home
}

fn run(home: &tempfile::TempDir, format: &str, window: &[&str]) -> Output {
    Command::new(resolve("forge-cli"))
        .args(["--format", format, "identity", "usage"])
        .args(window)
        .env("HOME", home.path())
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env_remove("FORGE_CALLER_SITE")
        .output()
        .unwrap()
}

const WINDOW: [&str; 4] = [
    "--since",
    "2026-01-02T00:00:00Z",
    "--until",
    "2026-01-03T00:00:00Z",
];

#[test]
fn json_groups_by_principal_and_label_within_the_window() {
    let home = fixture();
    let before = fs::read(home.path().join("state/forge-cli/identity-audit.jsonl")).unwrap();
    let out = run(&home, "json", &WINDOW);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["schema_version"], "cli.forge-cli.identity.usage.v1");
    assert_eq!(
        body["data"],
        json!({
            "since": "2026-01-02T00:00:00Z",
            "until": "2026-01-03T00:00:00Z",
            "calls": 4,
            "refused": 1,
            "unparsed_records": 0,
            "groups": [
                {"principal":"one","caller_site":null,"command":null,"calls":1,"refused":0},
                {"principal":"one","caller_site":"sync","command":"issue view","calls":1,"refused":0},
                {"principal":"one","caller_site":"sync","command":"pr merge","calls":1,"refused":0},
                {"principal":"two","caller_site":"triage","command":"issue view","calls":1,"refused":1},
            ]
        })
    );
    // The summary is read-only: it never appends an audit record.
    assert_eq!(
        fs::read(home.path().join("state/forge-cli/identity-audit.jsonl")).unwrap(),
        before
    );
}

#[test]
fn text_marks_unset_labels_and_prints_totals() {
    let home = fixture();
    let out = run(&home, "text", &WINDOW);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "window 2026-01-02T00:00:00Z .. 2026-01-03T00:00:00Z\n\
         principal\tcaller_site\tcommand\tcalls\trefused\n\
         one\t(unset)\t(unknown)\t1\t0\n\
         one\tsync\tissue view\t1\t0\n\
         one\tsync\tpr merge\t1\t0\n\
         two\ttriage\tissue view\t1\t1\n\
         total\t\t\t4\t1\n"
    );
}

#[test]
fn invalid_window_is_a_typed_validation_error() {
    let home = fixture();
    for window in [
        vec!["--since", "yesterday"],
        vec![
            "--since",
            "2026-01-03T00:00:00Z",
            "--until",
            "2026-01-02T00:00:00Z",
        ],
    ] {
        let out = run(&home, "json", &window);
        assert_ne!(out.status.code(), Some(0));
        let body: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(body["error"]["code"], "usage_window_invalid");
    }
}

#[test]
fn without_a_trail_the_summary_is_empty() {
    let home = tempfile::tempdir().unwrap();
    let out = run(&home, "json", &WINDOW);
    assert_eq!(out.status.code(), Some(0));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["data"]["groups"], json!([]));
}
