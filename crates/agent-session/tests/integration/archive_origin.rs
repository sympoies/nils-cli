//! Delivery and provider ingress run in separate processes against private state.
use super::archive_commands::{AGY, Host, hex, human_id};
use super::archive_reconcile::serve;
use super::conversation_archive::WAIT_FOR_ARCHIVE;
use nils_test_support::cmd::run_resolved;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;

pub(super) fn host(agent: &str) -> Host {
    let host = Host::new();
    host.record("target", agent, Some("builder"), "provider");
    host.live(&["target"]);
    host
}

pub(super) fn prompt(host: &Host, turn: &str, text: &str) {
    host.hook(
        "target",
        &json!({"hook_event_name":"UserPromptSubmit", "session_id":"provider",
            "prompt_id": turn, "prompt":text}),
        true,
        &[WAIT_FOR_ARCHIVE],
    );
}

pub(super) fn send_as(host: &Host, sender: &str) {
    let sent = run_resolved(
        "agent-session",
        &["send", "target", "--text", "same input", "--sender", sender],
        &host.options(),
    );
    assert_eq!(sent.code, 0, "{}", sent.stderr_text());
}

fn codex_hook(host: &Host, turn: &str) {
    let options = host
        .options()
        .with_env("AGENT_SESSION_ID", "target")
        .with_env("AGENT_SESSION_RUNTIME_ID", "target-launch")
        .with_envs(&[WAIT_FOR_ARCHIVE]);
    let payload = json!({"hook_event_name":"UserPromptSubmit", "session_id":"provider",
        "turn_id":turn,"prompt":"same input"});
    let hook = run_resolved(
        "agent-session",
        &[
            "activity",
            "hook",
            "--agent",
            "codex",
            "--event",
            "ConversationArchive",
        ],
        &options.with_stdin_str(&payload.to_string()),
    );
    assert_eq!(hook.code, 0, "{}", hook.stderr_text());
}

fn codex_notify(host: &Host, turn: &str) {
    let options = host
        .options()
        .with_env("AGENT_SESSION_ID", "target")
        .with_env("AGENT_SESSION_RUNTIME_ID", "target-launch")
        .with_envs(&[WAIT_FOR_ARCHIVE]);
    let notify = json!({"type":"agent-turn-complete","thread-id":"provider","turn-id":turn,
        "input-messages":["same input"],"last-assistant-message":"reply"});
    let sent = run_resolved(
        "agent-session",
        &[
            "activity",
            "notify",
            "--agent",
            "codex",
            &notify.to_string(),
        ],
        &options,
    );
    assert_eq!(sent.code, 0, "{}", sent.stderr_text());
}

fn prompt_origins(host: &Host) -> Vec<Value> {
    let rows = host.rows().into_iter().map(|(_, row)| row).collect();
    agent_memory::read::select_records(rows)
        .into_iter()
        .filter(|row| row["cls"] == "human")
        .map(|row| json!([row["turn_id"], row["who"], row["source"]["kind"]]))
        .collect()
}

#[test]
fn codex_replay_after_miss_leaves_the_send_for_the_next_turn() {
    let host = host("codex");
    codex_hook(&host, "one");
    send_as(&host, "helper");
    codex_notify(&host, "one");
    codex_hook(&host, "two");
    assert_eq!(
        prompt_origins(&host),
        vec![
            json!(["one", null, "terminal"]),
            json!(["two", "helper", "send"])
        ]
    );
}

#[test]
fn codex_replay_after_expiry_leaves_the_send_for_the_next_turn() {
    let host = host("codex");
    send_as(&host, "first");
    codex_hook(&host, "one");

    let path = host.path(&format!("state/input-origin/{}.json", hex("target")));
    let mut entries: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    entries[0]["timestamp"] = json!(jiff::Timestamp::now().as_second() - 301);
    fs::write(path, entries.to_string()).unwrap();

    send_as(&host, "second");
    codex_notify(&host, "one");
    codex_hook(&host, "two");
    assert_eq!(
        prompt_origins(&host),
        vec![
            json!(["one", "first", "send"]),
            json!(["two", "second", "send"])
        ]
    );
}

#[test]
fn sender_survives_codex_notify_replay_without_taking_the_next_send() {
    let host = host("codex");
    for sender in ["first", "second"] {
        send_as(&host, sender);
    }
    for turn in ["one", "two"] {
        codex_hook(&host, turn);
        codex_notify(&host, turn);
    }
    let rows = host.rows();
    assert_eq!(rows.len(), 4);
    for (pair, sender) in rows.as_chunks::<2>().0.iter().zip(["first", "second"]) {
        let row = &pair[0].1;
        assert_eq!(row["who"], sender);
        assert_eq!(row["source"], json!({"kind":"send","msg_id":null}));
        assert_eq!(
            row["id"],
            human_id(
                "codex",
                "provider",
                row["turn_id"].as_str().unwrap(),
                "same input"
            )
        );
        assert_eq!(pair[1].1["who"], Value::Null);
        assert_eq!(pair[1].1["cls"], "final");
    }
}

#[test]
fn console_input_carries_only_the_optional_telegram_id() {
    let host = host("claude");
    let (_daemon, health) = serve(&host, Some("0"));
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let url = health.replace("/healthz", "/sessions/target/send");
    for (turn, body) in [
        ("one", json!({"text":"check","telegram_message_id":"12345"})),
        ("two", json!({"text":"check"})),
    ] {
        let response = client
            .post(&url)
            .bearer_auth("fixture-token")
            .json(&body)
            .send()
            .unwrap();
        assert!(
            response.status().is_success(),
            "{}",
            response.text().unwrap()
        );
        prompt(&host, turn, "check");
    }
    let rows = host.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].1["source"],
        json!({"kind":"telegram","msg_id":"12345"})
    );
    assert_eq!(rows[1].1["source"], json!({"kind":"console","msg_id":null}));
    assert!(rows.iter().all(|(_, row)| row["who"].is_null()));
    for value in [
        json!("0"),
        json!("123a"),
        json!("12345678901234567890"),
        json!(123),
    ] {
        let response = client
            .post(&url)
            .bearer_auth("fixture-token")
            .json(&json!({"text":"check","telegram_message_id":value}))
            .send()
            .unwrap();
        assert_eq!(response.status().as_u16(), 400);
    }
}

#[test]
fn only_the_first_exact_current_prompt_gets_the_sender() {
    let host = host("claude");
    let dir = host.path("state/input-origin");
    fs::create_dir_all(&dir).unwrap();
    let now = jiff::Timestamp::now().as_second();
    let entry = |launch: &str, sender: &str, time: i64| {
        json!({
            "kind":"send","injection_id":sender,"incarnation":launch,"timestamp":time,
            "hash":hex("sample"),"source":"send","who":sender
        })
    };
    fs::write(
        dir.join(format!("{}.json", hex("target"))),
        json!([
            entry("target-launch", "expired", now - 301),
            entry("other-launch", "foreign", now),
            entry("target-launch", "current", now)
        ])
        .to_string(),
    )
    .unwrap();
    for (turn, text) in [
        ("typed", "direct"),
        ("changed", "sample "),
        ("matched", "sample"),
        ("again", "sample"),
    ] {
        prompt(&host, turn, text);
    }
    let rows = host.rows();
    assert_eq!(rows.len(), 4);
    for (_, row) in rows {
        if row["turn_id"] == "matched" {
            assert_eq!(row["who"], "current");
            assert_eq!(row["source"]["kind"], "send");
        } else {
            assert_eq!(row["who"], Value::Null);
            assert_eq!(row["source"], json!({"kind":"terminal","msg_id":null}));
        }
    }
}

#[test]
fn sender_labels_are_bounded_and_errors_do_not_repeat_the_value() {
    let host = host("claude");
    for sender in ["bad label", "sk-synthetic", &"a".repeat(65)] {
        let sent = run_resolved(
            "agent-session",
            &[
                "send", "target", "--text", "sample", "--sender", sender, "--format", "json",
            ],
            &host.options(),
        );
        assert_ne!(sent.code, 0);
        assert!(sent.stdout_text().contains("invalid-sender"));
        assert!(!sent.stdout_text().contains(sender));
        assert!(!sent.stderr_text().contains(sender));
    }
    assert!(!host.path("state/input-origin").exists());
}

#[test]
fn advertised_telegram_input_is_validated_on_every_prompt_route() {
    let host = host("claude");
    let (_daemon, health) = serve(&host, Some("0"));
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
    let sessions = health.replace("/healthz", "/sessions");
    let list: Value = client
        .get(&sessions)
        .bearer_auth("fixture-token")
        .send()
        .unwrap()
        .json()
        .unwrap();
    let mut observed = Vec::new();
    for route in ["send", "prompt", "prompt/v2"] {
        let url = format!("{sessions}/target/{route}");
        let mut body = json!({"text":"sample", "telegram_message_id":"invalid"});
        if route != "send" {
            body["expected_session_incarnation"] = "target-launch".into();
            body["text"] = "".into();
        }
        let response = client
            .post(url)
            .bearer_auth("fixture-token")
            .json(&body)
            .send()
            .unwrap();
        let status = response.status().as_u16();
        let reply: Value = response.json().unwrap();
        observed.push((route, status, reply["error"]["code"].clone()));
    }
    assert_eq!(
        observed,
        ["send", "prompt", "prompt/v2"]
            .map(|route| (route, 400, json!("invalid-telegram-message-id")))
            .to_vec()
    );
    assert_eq!(list["data"]["capabilities"]["telegram_message_id"], true);
    assert_eq!(list["data"]["capabilities"]["require_unblocked"], true);
}

#[test]
fn agy_reconciliation_never_claims_a_recent_matching_input() {
    let host = Host::new();
    host.record("target", "agy", Some("builder"), AGY);
    host.agy(AGY);
    let dir = host.path("state/input-origin");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.json", hex("target")));
    let entries = json!([{
        "kind":"send","injection_id":"sample","incarnation":"target-launch",
        "timestamp":jiff::Timestamp::now().as_second(),"hash":hex("agy question"),
        "source":"send","who":"helper"
    }])
    .to_string();
    fs::write(&path, &entries).unwrap();
    host.reconcile(&["--session", "target"]);
    let prompts: Vec<_> = host
        .rows()
        .into_iter()
        .filter(|(_, row)| row["cls"] == "human")
        .collect();
    assert_eq!(prompts.len(), 2);
    for (_, row) in prompts {
        assert_eq!(row["source"], json!({"kind":"terminal","msg_id":null}));
        assert_eq!(row["who"], Value::Null);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), entries);
}
