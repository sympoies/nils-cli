#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use agent_memory::key::{dedup_id, human_component};
use agent_memory::row::{Cls, Row, Source, Speaker};
use agent_memory::{ArchiveConfig, SessionContext};
use serde_json::Value;

pub const SID: &str = "11111111-1111-4111-8111-111111111111";

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/specs/fixtures/conversation-archive-v1")
}

pub fn payload(name: &str) -> Value {
    let path = fixtures().join("payloads").join(format!("{name}.json"));
    serde_json::from_str(&fs::read_to_string(path).expect("payload fixture")).expect("json")
}

pub fn ctx() -> SessionContext {
    SessionContext {
        role: Some("worker".into()),
        session_id: SID.into(),
        host: "host-a".into(),
        account: Some("acct-example".into()),
        model: None,
        effort: None,
    }
}

pub fn ts_ms(iso: &str) -> i64 {
    iso.parse::<jiff::Timestamp>()
        .expect("timestamp")
        .as_millisecond()
}

pub fn config(dir: &Path) -> ArchiveConfig {
    let mut config = ArchiveConfig::with_dir(dir);
    config.user = true;
    config.final_answer = true;
    config
}

pub fn all_on(dir: &Path) -> ArchiveConfig {
    let mut config = config(dir);
    config.mail_in = true;
    config.mail_out = true;
    config.notice = true;
    config
}

/// Every parsed row of every `.jsonl` file under `dir`, in path order.
pub fn rows_in(dir: &Path) -> Vec<Value> {
    let mut files = Vec::new();
    collect(dir, &mut files);
    files.sort();
    let mut rows = Vec::new();
    for file in files {
        for line in fs::read_to_string(file).expect("read").lines() {
            rows.push(serde_json::from_str(line).expect("row parses"));
        }
    }
    rows
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "jsonl") {
            out.push(path);
        }
    }
}

/// A row with a correct id, for writer tests that do not go through capture.
pub fn row(cls: Cls, speaker: Speaker, component: &str, text: &str, ts: &str) -> Row {
    let id = dedup_id("claude", "prov-1", component, cls);
    Row {
        v: 1,
        id,
        ts: ts.into(),
        turn_id: "turn-1".into(),
        role: "worker".into(),
        session_id: SID.into(),
        provider_session_id: Some("prov-1".into()),
        provider_msg_id: None,
        host: "host-a".into(),
        harness: "claude".into(),
        speaker,
        who: None,
        cls,
        source: Source {
            kind: "terminal".into(),
            msg_id: None,
        },
        text: text.into(),
        capture: "hook".into(),
        redactions: 0,
        model: None,
        effort: None,
        account: None,
        stop_reason: None,
        images: None,
        truncated: None,
    }
}

pub fn human(turn: &str, text: &str, ts: &str) -> Row {
    row(
        Cls::Human,
        Speaker::User,
        &human_component(turn, text),
        text,
        ts,
    )
}

pub fn final_row(turn: &str, text: &str, ts: &str) -> Row {
    let mut row = row(Cls::Final, Speaker::Agent, turn, text, ts);
    row.model = Some("example-model".into());
    row.effort = Some("high".into());
    row.account = Some("acct-example".into());
    row.stop_reason = Some("end_turn".into());
    row
}
