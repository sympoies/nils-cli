//! Import and reconcile store nothing for a session without a role, so they
//! count its transcripts. The transcripts are synthetic.

use std::fs;

use nils_test_support::cmd::run_resolved;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::archive_commands::Host;

const NEW: &str = "2.1.354";
/// Of a transcript from this version, no row is stored.
const OLD: &str = "2.1.200";

/// A Claude transcript with one turn for each date. `rows` names its rows, so
/// two transcripts with the same name hold the same rows.
fn transcript(host: &Host, conversation: &str, rows: &str, version: &str, dates: &[&str]) {
    let mut lines = String::new();
    for (index, date) in dates.iter().enumerate() {
        for (kind, second) in [("user", 0), ("assistant", 1)] {
            let mut row = json!({"type": kind, "uuid": format!("{rows}-{index}-{kind}"),
                "sessionId": conversation, "version": version,
                "timestamp": format!("{date}T10:00:0{second}.000Z"),
                "message": {"content": [
                    {"type": "text", "text": format!("private {kind} {rows} {index}")}]}});
            if kind == "user" {
                row["promptId"] = format!("prompt-{rows}-{index}").into();
                row["turnPromptId"] = row["promptId"].clone();
            }
            lines.push_str(&format!("{row}\n"));
        }
    }
    let dir = host.path("home/.claude/projects/work");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{conversation}.jsonl")), lines).unwrap();
}

fn count(harness: &str, month: &str, transcripts: usize, prompts: usize, old: usize) -> Value {
    json!({"harness": harness, "month": month, "transcripts": transcripts,
        "prompts": prompts, "old_version_prompts": old})
}

fn total(transcripts: usize, prompts: usize, old: usize, counts: &[Value]) -> Value {
    json!({"transcripts": transcripts, "prompts": prompts, "old_version_prompts": old,
        "counts": counts})
}

/// A live session and a deleted one for each kind of role: on the list, not on
/// the list, and none.
fn three_kinds() -> Host {
    let host = Host::new();
    for (kind, role) in [
        ("listed", Some("builder")),
        ("other", Some("other")),
        ("none", None),
    ] {
        let (live, gone) = (format!("live-{kind}"), format!("gone-{kind}"));
        host.record(&live, "claude", role, &live);
        transcript(&host, &live, &live, NEW, &["2026-12-02", "2027-01-03"]);
        host.deleted(&gone, role, &gone, None);
        transcript(&host, &gone, &gone, NEW, &["2026-12-04"]);
    }
    host
}

#[test]
fn only_sessions_without_a_role_are_counted() {
    let host = three_kinds();
    host.record("codex-none", "codex", None, "prov-codex-1");
    host.codex("prov-codex-1");
    let expected = total(
        3,
        6,
        0,
        &[
            count("claude", "2026-12", 2, 2, 0),
            count("claude", "2027-01", 1, 1, 0),
            count("codex", "2026-12", 1, 3, 0),
        ],
    );
    let reports = [
        host.import(&["--dry-run"]),
        host.import(&[]),
        host.reconcile(&[]),
    ];
    for report in reports {
        assert_eq!(report["without_role"], expected);
        assert_eq!(report["unowned_transcripts"], 0);
        assert!(!report.to_string().contains("private"), "{report}");
        assert!(!report.to_string().contains("codex question"), "{report}");
    }
    let texts = host.texts();
    assert_eq!(texts.len(), 6);
    let listed =
        |(role, _, text): &(String, String, String)| role == "builder" && text.contains("-listed");
    assert!(texts.iter().all(listed), "{texts:?}");
}

#[test]
fn the_text_output_has_the_same_counts() {
    let host = three_kinds();
    let import = ["archive", "import", "--since", "2026-12-01", "--dry-run"];
    for args in [&import[..], &["archive", "reconcile"]] {
        let text = run_resolved("agent-session", args, &host.options()).stdout_text();
        for expected in [
            "sessions without a role, not stored: transcripts 2, prompts 3, \
             prompts of old versions 0",
            "without a role claude 2026-12: transcripts 2, prompts 2, prompts of old versions 0",
            "without a role claude 2027-01: transcripts 1, prompts 1, prompts of old versions 0",
        ] {
            assert!(text.lines().any(|line| line == expected), "{text}");
        }
        assert!(!text.contains("private"), "{text}");
    }
}

/// The reader drops every row of an old version, and the transcript must not
/// disappear with them.
#[test]
fn a_transcript_of_an_old_version_is_counted() {
    let host = Host::new();
    host.record("old", "claude", None, "old");
    transcript(
        &host,
        "old",
        "old",
        OLD,
        &["2026-11-30", "2026-12-01", "2026-12-02"],
    );
    let december = count("claude", "2026-12", 1, 0, 2);
    let expected = total(1, 0, 2, std::slice::from_ref(&december));
    assert_eq!(host.import(&["--dry-run"])["without_role"], expected);

    // Reconcile has no first date.
    let expected = total(1, 0, 3, &[count("claude", "2026-11", 1, 0, 1), december]);
    assert_eq!(host.reconcile(&[])["without_role"], expected);
}

#[test]
fn only_turns_since_the_first_date_are_counted() {
    let host = Host::new();
    for (id, dates) in [
        ("both", &["2026-11-30", "2026-12-01"][..]),
        ("before", &["2026-11-30"]),
    ] {
        host.record(id, "claude", None, id);
        transcript(&host, id, id, NEW, dates);
    }
    assert_eq!(
        host.import(&["--dry-run"])["without_role"],
        total(1, 1, 0, &[count("claude", "2026-12", 1, 1, 0)])
    );
}

#[test]
fn a_prompt_in_two_transcripts_is_counted_once() {
    let host = Host::new();
    for id in ["parent", "fork"] {
        host.record(id, "claude", None, id);
        transcript(&host, id, "same", NEW, &["2026-12-01"]);
    }
    assert_eq!(
        host.reconcile(&[])["without_role"],
        total(2, 1, 0, &[count("claude", "2026-12", 2, 1, 0)])
    );
}

/// `--changed` reads only what is new, so a second run has nothing to count.
#[test]
fn a_run_counts_only_the_transcripts_that_it_reads() {
    let host = Host::new();
    host.record("none", "claude", None, "none");
    transcript(&host, "none", "none", NEW, &["2026-12-01"]);
    let one = total(1, 1, 0, &[count("claude", "2026-12", 1, 1, 0)]);
    assert_eq!(host.reconcile(&["--changed"])["without_role"], one);
    let second = host.reconcile(&["--changed"]);
    assert_eq!(second["without_role"], total(0, 0, 0, &[]));
    assert_eq!(second["unchanged"], 1);
    assert_eq!(host.reconcile(&[])["without_role"], one);
}

#[test]
fn an_old_transcript_without_a_session_is_counted_as_unowned() {
    let host = Host::new();
    transcript(&host, "lost", "lost", OLD, &["2026-11-30", "2026-12-01"]);
    let report = host.import(&["--dry-run"]);
    assert_eq!(report["unowned_transcripts"], 1);
    assert_eq!(
        report["counts"],
        json!([{"role": null, "harness": "claude", "month": "2026-12",
            "written": 0, "skipped": 0, "unowned": 1}])
    );
    assert_eq!(report["without_role"], total(0, 0, 0, &[]));
}
