//! Notice delivery uses the existing guarded native transport without terminal fallback.
use super::native::Server;
use super::*;
use nils_test_support::cmd::{CmdOptions, CmdOutput, run_resolved};
use pretty_assertions::assert_eq;

#[path = "notice_batch.rs"]
mod notice_batch;

/// Summary every guarded-send notice passes. The `schedule.tick` kind renders
/// it as the first body line `Schedule: Synthetic summary`.
const NOTICE_SUMMARY: &str = "Synthetic summary";
/// The rendered first body line `NOTICE_SUMMARY` produces for `schedule.tick`.
const NOTICE_FIRST_LINE: &str = "Schedule: Synthetic summary";

impl Fixture {
    pub(super) fn notice(&self, extra: &[&str]) -> CmdOutput {
        self.notice_kind(
            &[
                &["--kind", "schedule.tick", "--summary", NOTICE_SUMMARY][..],
                extra,
            ]
            .concat(),
        )
    }

    fn notice_kind(&self, extra: &[&str]) -> CmdOutput {
        fs::write(self.root().join("notice-mode"), "").unwrap();
        let path = self.root().join("codex-home/sessions/rollout.jsonl");
        if !path.exists() && !self.root().join("no-notice-baseline").exists() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("{}\n", json!({"type":"session_meta","timestamp":"2026-01-01T00:00:00Z",
                "payload":{"id":"provider-one","cwd":self.root(),"source":"cli","timestamp":"2026-01-01T00:00:00Z"}}))).unwrap();
        }
        let body = self.root().join("notice-body");
        let state = self.root().join("state");
        let tmux = self.root().join("tmux");
        if !body.exists() {
            fs::write(&body, "  synthetic\r\n\n本文 <tag>\n").unwrap();
        }
        let mut args = vec![
            "--state-dir",
            state.to_str().unwrap(),
            "notice",
            "guarded",
            "--source",
            "scheduler",
            "--id",
            "Example-1",
            "--body-file",
            body.to_str().unwrap(),
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--format",
            "json",
            "--idempotency-key",
            "notice-once",
        ];
        args.extend_from_slice(extra);
        run_resolved(
            "agent-session",
            &args,
            &CmdOptions::new()
                .with_cwd(self.root())
                .with_env_remove_prefix("AGENT_SESSION_")
                .with_env("AGENT_SESSION_NOTICE_WRITERS", "1")
                .with_env(
                    "CODEX_HOME",
                    self.root().join("codex-home").to_str().unwrap(),
                ),
        )
    }
}

#[test]
fn notice_native_preserves_exact_bytes_and_idempotency() {
    let fixture = Fixture::new("codex");
    let _capability = fixture.bind_codex();
    let server = Server::start(&fixture, "hook-lock");
    let output = fixture.notice(&[]);
    assert_eq!(
        output.code,
        0,
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    assert_eq!(
        output.stdout_json()["schema_version"],
        "cli.agent-session.notice.v1"
    );
    assert_eq!(
        server.mutations()[0]["params"]["input"][0]["text"],
        "<!-- agent-notice:v1 kind=schedule.tick source=scheduler id=Example-1 -->\n\nSchedule: Synthetic summary\n  synthetic\r\n\n本文 <tag>\n"
    );
    let ledger = fixture
        .root()
        .join("state/history/claude-notices/ledger.jsonl");
    let rows = fs::read_to_string(ledger).unwrap_or_default();
    assert!(
        rows.lines()
            .any(|line| serde_json::from_str::<Value>(line).unwrap()["state"] == "submitted"),
        "accepted operator notice needs a machine-history attestation"
    );
    fixture.refused(&fixture.notice(&[]), "send-idempotency-key-used");
    assert_eq!(server.mutations().len(), 1);
    fixture.no_delivery();
}

#[test]
fn notice_native_guards_refuse_without_input() {
    for (mode, draft, extra, code) in [
        ("busy", "", vec![], "send-session-not-idle"),
        ("idle", "human draft", vec![], "send-composer-not-empty"),
        (
            "idle",
            "",
            vec!["--expect-runtime", "wrong"],
            "send-identity-mismatch",
        ),
        (
            "idle",
            "",
            vec!["--expect-provider-session", "wrong"],
            "send-identity-mismatch",
        ),
    ] {
        let fixture = Fixture::new("codex");
        let _capability = fixture.bind_codex();
        let server = Server::start(&fixture, mode);
        fs::write(fixture.root().join("composer"), draft).unwrap();
        fixture.refused(&fixture.notice(&extra), code);
        assert!(server.mutations().is_empty());
        fixture.no_delivery();
    }
}

#[test]
fn notice_native_unknown_outcome_never_replays() {
    let fixture = Fixture::new("codex");
    let _capability = fixture.bind_codex();
    let server = Server::start(&fixture, "disconnect");
    let value = fixture.refused(&fixture.notice(&[]), "notice-native-unconfirmed");
    assert_eq!(value["error"]["details"]["submitted"], Value::Null);
    fixture.refused(&fixture.notice(&[]), "send-idempotency-key-used");
    assert_eq!(server.mutations().len(), 1);
    fixture.no_delivery();
}

#[test]
fn notice_terminal_delivers_the_envelope_through_guarded_input() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("notice-body"), "synthetic").unwrap();
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    let output = fixture.notice(&[]);
    assert_eq!(
        output.code,
        0,
        "{} calls={:?}",
        output.stdout_text(),
        fixture.calls()
    );
    assert_eq!(
        output.stdout_json()["schema_version"],
        "cli.agent-session.notice.v1"
    );
    let envelope = "<!-- agent-notice:v1 kind=schedule.tick source=scheduler id=Example-1 -->\n\nSchedule: Synthetic summary\nsynthetic";
    let submissions: Vec<String> = fs::read_to_string(fixture.root().join("submissions"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(submissions, [envelope]);
    assert!(
        !fixture
            .root()
            .join("state/history/claude-notices/ledger.jsonl")
            .exists(),
        "terminal-only input must not mint a machine-history attestation"
    );
    let calls = fixture.calls();
    assert!(calls.iter().any(|call| call[0] == "paste-buffer"));
    assert_eq!(
        calls
            .iter()
            .filter(|call| call[0] == "send-keys" && call.last().is_some_and(|key| key == "Enter"))
            .count(),
        1
    );
    fixture.refused(&fixture.notice(&[]), "send-idempotency-key-used");
}

#[test]
fn mailbox_wake_refuses_before_typing_into_the_open_menu() {
    // Issue #5624: wakes arrive as guarded sends. The existing composer
    // observation must keep refusing them before any paste while the Codex
    // `/new` worktree menu is open.
    let fixture = Fixture::new("codex");
    fs::write(
        fixture.root().join("menu-pane"),
        crate::worktree_menu::WORKTREE_MENU,
    )
    .unwrap();
    let output = fixture.notice(&[]);
    let value = fixture.refused(&output, "send-composer-unobservable");
    assert_eq!(
        value["error"]["details"]["observation"],
        "composer-not-located"
    );
    fixture.no_delivery();
}

#[test]
fn claude_terminal_notices_refuse_before_transport_or_claim() {
    // These are modeled envelopes, not proof of native collapsed-paste ownership.
    for body in [
        "x".into(),
        "synthetic one-line notice".into(),
        "x".repeat(100),
        "本文".into(),
        (0..36).map(|i| format!("row {i}\n")).collect(),
        "A \nB".into(),
        "A \r\nB".into(),
        "A ".into(),
        "A \rB".into(),
    ] {
        let fixture = Fixture::new("claude");
        fs::write(fixture.root().join("notice-body"), body).unwrap();
        fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
        fs::write(
            fixture.root().join("paste-replacement"),
            "[Pasted text #1 +2 lines]",
        )
        .unwrap();
        let output = fixture.notice(&[]);
        let value = fixture.refused(&output, "notice-transport-unsupported");
        assert_eq!(value["schema_version"], "cli.agent-session.notice.v1");
        for (field, expected) in [
            ("guard", json!("transport")),
            ("stage", json!("admission")),
            ("atomic", json!(false)),
            ("pasted", json!(false)),
            ("submitted", json!(false)),
        ] {
            assert_eq!(value["error"]["details"][field], expected);
        }
        fixture.no_delivery();
        assert!(fixture.calls().iter().all(|call| call[0] != "load-buffer"));
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            ""
        );
        for entry in fs::read_dir(fixture.root().join("state/sessions/guarded")).unwrap() {
            let name = entry.unwrap().file_name();
            let name = name.to_str().unwrap();
            assert!(
                !name.starts_with("send-input-") && !name.starts_with("send-key-"),
                "{name}"
            );
        }
    }
}

#[test]
fn claude_refused_notice_key_allows_one_supported_send() {
    let fixture = Fixture::new("claude");
    fixture.refused(&fixture.notice(&[]), "notice-transport-unsupported");
    fixture.no_delivery();
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    let guards = [
        "--require-idle",
        "--require-empty-composer",
        "--idempotency-key",
        "notice-once",
    ];
    let output = fixture.send(&guards);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    fixture.idle();
    // The supported send has now consumed this key; neither route may reuse it.
    fixture.refused(&fixture.notice(&[]), "send-idempotency-key-used");
    fixture.refused(&fixture.send(&guards), "send-idempotency-key-used");
    assert_eq!(
        fs::read_to_string(fixture.root().join("submissions"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn notice_terminal_refusal_leaves_existing_composer_untouched() {
    for provider in ["claude", "codex"] {
        let fixture = Fixture::new(provider);
        fs::write(fixture.root().join("composer"), "existing draft").unwrap();
        fixture.refused(&fixture.notice(&[]), "send-composer-not-empty");
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            "existing draft"
        );
        fixture.no_delivery();
    }
}

#[test]
fn claude_notice_preserves_earlier_identity_idle_and_observation_refusals() {
    for (extra, phase, draft, code) in [
        (
            vec!["--expect-runtime", "wrong"],
            "waiting",
            "",
            "send-identity-mismatch",
        ),
        (
            vec!["--expect-provider-session", "wrong"],
            "waiting",
            "",
            "send-identity-mismatch",
        ),
        (vec![], "working", "", "send-session-not-idle"),
        (vec![], "unknown", "", "send-idle-unobservable"),
        (
            vec![],
            "waiting",
            "[Pasted text #1 +2 lines]",
            "send-composer-unobservable",
        ),
    ] {
        let fixture = Fixture::new("claude");
        let activity = fixture.root().join("state/sessions/guarded/activity.json");
        let mut state: Value = serde_json::from_slice(&fs::read(&activity).unwrap()).unwrap();
        state["state"]["phase"] = json!(phase);
        fs::write(activity, serde_json::to_vec(&state).unwrap()).unwrap();
        fs::write(fixture.root().join("composer"), draft).unwrap();
        fixture.refused(&fixture.notice(&extra), code);
        fixture.no_delivery();
        assert_eq!(
            fs::read_to_string(fixture.root().join("composer")).unwrap(),
            draft
        );
    }
}

#[test]
fn notice_terminal_hard_newline_edit_is_not_submitted_as_a_soft_wrap() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("notice-body"), "A B").unwrap();
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    fs::write(
        fixture.root().join("paste-replacement"),
        "<!-- agent-notice:v1 kind=schedule.tick source=scheduler id=Example-1 -->\n\nSchedule: Synthetic summary\nA\nB",
    )
    .unwrap();
    let output = fixture.notice(&[]);
    fixture.refused(&output, "send-composer-mismatch");
    assert!(fixture.calls().iter().all(|call| {
        !(call[0] == "send-keys" && call.last().is_some_and(|key| key == "Enter"))
    }));
    assert!(!fixture.root().join("submissions").exists());
    fixture.refused(&fixture.notice(&[]), "send-idempotency-key-used");
}

#[test]
fn queued_codex_terminal_notice_waits_for_idle_and_submits_once() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("notice-body"), "synthetic").unwrap();
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    let activity = fixture.root().join("state/sessions/guarded/activity.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&activity).unwrap()).unwrap();
    state["state"]["phase"] = Value::String("working".into());
    fs::write(&activity, serde_json::to_vec(&state).unwrap()).unwrap();
    let idle_activity = activity.clone();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(600));
        let mut state: Value = serde_json::from_slice(&fs::read(&idle_activity).unwrap()).unwrap();
        state["state"]["phase"] = Value::String("waiting".into());
        fs::write(&idle_activity, serde_json::to_vec(&state).unwrap()).unwrap();
    });

    let output = fixture.notice(&["--queue"]);
    release.join().unwrap();
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    let submissions: Vec<String> = fs::read_to_string(fixture.root().join("submissions"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        submissions,
        [
            "<!-- agent-notice:v1 kind=schedule.tick source=scheduler id=Example-1 -->\n\nSchedule: Synthetic summary\nsynthetic"
        ]
    );
    fixture.idle();
    fixture.refused(&fixture.notice(&["--queue"]), "send-idempotency-key-used");
    assert_eq!(
        fs::read_to_string(fixture.root().join("submissions"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn queued_claude_notice_stops_on_transport_refusal_without_claim() {
    let fixture = Fixture::new("claude");
    let value = fixture.refused(
        &fixture.notice(&["--queue"]),
        "notice-transport-unsupported",
    );
    assert_eq!(value["error"]["details"]["stage"], "admission");
    fixture.no_delivery();
    assert!(fixture.calls().iter().all(|call| call[0] != "load-buffer"));
    let output = fixture.send(&[
        "--require-idle",
        "--require-empty-composer",
        "--idempotency-key",
        "notice-once",
    ]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
}

#[test]
fn notice_summary_contract_reaches_native_transport_with_exact_bytes() {
    // Contract pinned to merged design f1cacbf8, not a moving producer registry.
    let corpus: Value = serde_json::from_str(include_str!(
        "../../docs/specs/fixtures/history-row-classes-v1.json"
    ))
    .unwrap();
    crate::cases::for_each_case(corpus["summary_encoding"].as_array().unwrap(), |case| {
        if case.get("expected_body").is_none() {
            return;
        }
        let fixture = Fixture::new("codex");
        let _capability = fixture.bind_codex();
        let server = Server::start(&fixture, "idle");
        fs::write(
            fixture.root().join("notice-body"),
            case["body"].as_str().unwrap(),
        )
        .unwrap();
        // The fixture supplies its kind and summary; replace both defaults.
        let output = fixture.notice_kind(&[
            "--kind",
            case["kind"].as_str().unwrap(),
            "--summary",
            case["summary"].as_str().unwrap(),
        ]);
        assert_eq!(
            output.code,
            0,
            "{}: {} {}",
            case["name"],
            output.stdout_text(),
            output.stderr_text()
        );
        let expected = format!(
            "<!-- agent-notice:v1 kind={} source=scheduler id=Example-1 -->\n\n{}",
            case["kind"].as_str().unwrap(),
            case["expected_body"].as_str().unwrap()
        );
        assert_eq!(
            server.mutations()[0]["params"]["input"][0]["text"],
            expected,
            "{}",
            case["name"]
        );
    });
}

#[path = "codex_notice.rs"]
mod codex_notice;

#[test]
fn codex_operator_notice_requires_baseline_before_consuming_its_key() {
    let fixture = Fixture::new("codex");
    let _capability = fixture.bind_codex();
    let server = Server::start(&fixture, "idle");
    let marker = fixture.root().join("no-notice-baseline");
    fs::write(&marker, "").unwrap();
    let refusal = fixture.refused(&fixture.notice(&[]), "notice-native-baseline-unavailable");
    assert_eq!(refusal["error"]["details"]["guard"], "baseline");
    assert_eq!(refusal["error"]["details"]["stage"], "admission");
    assert_eq!(refusal["error"]["details"]["submitted"], false);
    assert!(server.mutations().is_empty());
    assert!(
        !fixture
            .root()
            .join("state/history/claude-notices/ledger.jsonl")
            .exists()
    );
    fs::remove_file(marker).unwrap();
    let output = fixture.notice(&[]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    fixture.refused(&fixture.notice(&[]), "send-idempotency-key-used");
    assert_eq!(server.mutations().len(), 1);
    fixture.no_delivery();
}

#[test]
fn codex_operator_notice_missing_or_ambiguous_row_proof_never_replays() {
    for mode in ["notice-missing", "notice-duplicate"] {
        let fixture = Fixture::new("codex");
        let _capability = fixture.bind_codex();
        let server = Server::start(&fixture, mode);
        fixture.refused(&fixture.notice(&[]), "notice-native-unconfirmed");
        fixture.refused(&fixture.notice(&[]), "send-idempotency-key-used");
        assert_eq!(server.mutations().len(), 1);
        let ledger = fs::read_to_string(
            fixture
                .root()
                .join("state/history/claude-notices/ledger.jsonl"),
        )
        .unwrap();
        assert!(
            ledger
                .lines()
                .all(|line| serde_json::from_str::<Value>(line).unwrap()["state"] != "submitted")
        );
        fixture.no_delivery();
    }
}

fn batch_items() -> Value {
    json!([
        {"id": "B-1", "kind": "schedule.tick", "source": "scheduler", "body": "first", "created_at": 1_760_000_000},
        {"id": "B-2", "kind": "monitoring.recovered", "source": "monitor", "body": "second\n", "created_at": 1_760_000_060},
        {"id": "B-3", "kind": "digest.daily", "source": "scheduler", "body": "third", "created_at": 1_760_000_120}
    ])
}

fn single(kind: &str, source: &str, id: &str, body: &str) -> String {
    format!("<!-- agent-notice:v1 kind={kind} source={source} id={id} -->\n\n{body}")
}

impl Fixture {
    fn batch(&self, items: &Value, extra: &[&str]) -> CmdOutput {
        fs::write(self.root().join("notice-mode"), "").unwrap();
        let state = self.root().join("state");
        let tmux = self.root().join("tmux");
        let mut args = vec![
            "--state-dir",
            state.to_str().unwrap(),
            "notice-batch",
            "guarded",
            "--items-stdin",
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--format",
            "json",
        ];
        args.extend_from_slice(extra);
        run_resolved(
            "agent-session",
            &args,
            &CmdOptions::new()
                .with_cwd(self.root())
                .with_env_remove_prefix("AGENT_SESSION_")
                .with_env("AGENT_SESSION_NOTICE_WRITERS", "1")
                .with_stdin_str(&items.to_string()),
        )
    }

    fn submissions(&self) -> Vec<String> {
        fs::read_to_string(self.root().join("submissions"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn set_phase(&self, phase: &str) {
        let activity = self.root().join("state/sessions/guarded/activity.json");
        let mut state: Value = serde_json::from_slice(&fs::read(&activity).unwrap()).unwrap();
        state["state"]["phase"] = json!(phase);
        fs::write(activity, serde_json::to_vec(&state).unwrap()).unwrap();
    }
}

#[test]
fn batch_of_three_notices_is_one_guarded_submission() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    let output = fixture.batch(&batch_items(), &["--idempotency-key", "batch-once"]);
    assert_eq!(
        output.code,
        0,
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    let value = output.stdout_json();
    assert_eq!(value["schema_version"], "cli.agent-session.notice-batch.v1");
    assert_eq!(value["data"]["id"], "guarded");
    assert_eq!(value["data"]["sent_text"], true);
    assert_eq!(value["data"]["submission"]["outcome"], "submitted");
    assert_eq!(
        value["data"]["items"],
        json!([
            {"id": "B-1", "state": "submitted"},
            {"id": "B-2", "state": "submitted"},
            {"id": "B-3", "state": "submitted"}
        ])
    );
    // One prompt submission and one Enter, however many items it carries.
    let submissions = fixture.submissions();
    assert_eq!(submissions.len(), 1);
    assert!(
        submissions[0]
            .starts_with("<!-- agent-notice:v1 kind=notice.batch source=agent-session -->\n\n")
    );
    let mut cursor = 0;
    for (kind, source, id, body) in [
        ("schedule.tick", "scheduler", "B-1", "first"),
        ("monitoring.recovered", "monitor", "B-2", "second\n"),
        ("digest.daily", "scheduler", "B-3", "third"),
    ] {
        // Each item keeps its own header and body, in order.
        let text = single(kind, source, id, body);
        cursor += submissions[0][cursor..]
            .find(&text)
            .unwrap_or_else(|| panic!("{id} missing or out of order"))
            + text.len();
    }
    assert_eq!(
        fixture
            .calls()
            .iter()
            .filter(|call| call[0] == "send-keys" && call.last().is_some_and(|key| key == "Enter"))
            .count(),
        1
    );
}

#[test]
fn busy_session_refuses_the_whole_batch_and_records_nothing() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    fixture.set_phase("working");
    let output = fixture.batch(&batch_items(), &["--idempotency-key", "batch-busy"]);
    fixture.refused(&output, "send-session-not-idle");
    assert!(fixture.submissions().is_empty());
    assert!(
        !fixture
            .root()
            .join("state/sessions/guarded/notice-batch-ids.txt")
            .exists()
    );
    // Nothing was recorded, so the same batch is delivered whole once the session is idle.
    fixture.idle();
    let output = fixture.batch(&batch_items(), &["--idempotency-key", "batch-idle"]);
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(fixture.submissions().len(), 1);
}

#[test]
fn resent_batches_never_duplicate_rows() {
    let fixture = Fixture::new("codex");
    fs::write(fixture.root().join("start-turn-on-enter"), "").unwrap();
    let key = ["--idempotency-key", "batch-resend"];
    assert_eq!(fixture.batch(&batch_items(), &key).code, 0);
    fixture.idle();
    // The same batch and key again: every item is recorded, so it settles without a wake.
    let again = fixture.batch(&batch_items(), &key);
    assert_eq!(again.code, 0, "{}", again.stdout_text());
    let value = again.stdout_json();
    assert_eq!(value["data"]["sent_text"], true);
    assert_eq!(value["data"]["submission"]["outcome"], "submitted");
    assert_eq!(
        value["data"]["items"],
        json!([
            {"id": "B-1", "state": "already-recorded"},
            {"id": "B-2", "state": "already-recorded"},
            {"id": "B-3", "state": "already-recorded"}
        ])
    );
    assert_eq!(fixture.submissions().len(), 1);
    // A repeated id inside one batch is one row; a recorded id is skipped on a new key.
    let mut mixed = batch_items().as_array().unwrap().clone();
    mixed.push(json!({"id": "B-4", "kind": "schedule.tick", "source": "scheduler", "body": "fourth", "created_at": 1_760_000_180}));
    mixed.push(mixed[3].clone());
    let output = fixture.batch(
        &Value::Array(mixed),
        &["--idempotency-key", "batch-resend-2"],
    );
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    let submissions = fixture.submissions();
    assert_eq!(submissions.len(), 2);
    assert!(submissions[1].contains(&single("schedule.tick", "scheduler", "B-4", "fourth")));
    assert_eq!(submissions[1].matches("fourth").count(), 1);
    assert!(!submissions[1].contains("first"));
    // A key already claimed by a delivered batch never submits different items.
    fixture.idle();
    let fresh = json!([{"id": "B-5", "kind": "schedule.tick", "source": "scheduler", "body": "fifth", "created_at": 1_760_000_240}]);
    fixture.refused(
        &fixture.batch(&fresh, &["--idempotency-key", "batch-resend-2"]),
        "send-idempotency-key-used",
    );
    assert_eq!(fixture.submissions().len(), 2);
}

#[test]
fn batch_items_are_validated_before_any_state_is_touched() {
    let fixture = Fixture::new("codex");
    for (items, code) in [
        (json!([]), "empty-notice-batch"),
        (
            json!([{"id": "B-1", "kind": "Bad Kind", "source": "s", "body": "b", "created_at": 1}]),
            "invalid-notice-field",
        ),
        (
            json!([{"id": "B-1", "kind": "k", "source": "s", "body": "", "created_at": 1}]),
            "empty-notice-body",
        ),
        (json!({"id": "B-1"}), "invalid-notice-batch-items"),
    ] {
        let output = fixture.batch(&items, &["--idempotency-key", "batch-invalid"]);
        assert_eq!(output.code, 64, "{code}: {}", output.stderr_text());
        assert_eq!(output.stdout_json()["error"]["code"], code);
    }
    assert!(fixture.submissions().is_empty());
    assert!(
        fs::read_dir(fixture.root().join("state/sessions/guarded"))
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("send-key-"))
    );
}
