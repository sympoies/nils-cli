//! The Codex rollout contract is checked on the file used for each operation.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};

use serde::{Deserialize, Deserializer, de::IgnoredAny};
use serde_json::Value;

use super::{Refusal, cli_refusal, sha256};
use crate::CliError;

const LEGACY: &str = "legacy";

pub(super) fn classify(mode: &Value) -> Result<&'static str, CliError> {
    match mode.as_str() {
        Some(LEGACY) => Ok(LEGACY),
        _ => Err(cli_refusal(Refusal::HistoryUnsupported)),
    }
}

// Keep explicit null distinct from omission in both the rollout and the plan.
pub(super) fn present_mode<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(input).map(Some)
}

#[derive(Deserialize)]
struct Header {
    r#type: String,
    payload: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    id: String,
    cwd: String,
    // Codex rollouts predating 0.180.0 can omit the mode. Explicit null is invalid.
    #[serde(default, deserialize_with = "present_mode")]
    history_mode: Option<Value>,
    history_base: Option<IgnoredAny>,
}

pub(super) struct Rollout {
    pub mode: &'static str,
    pub checkout: String,
}

pub(super) fn validate(file: &mut File, thread: &str) -> Result<Rollout, CliError> {
    const LIMIT: u64 = 64 * 1024;
    let unsupported = || cli_refusal(Refusal::HistoryUnsupported);
    let mut line = Vec::new();
    BufReader::new((&mut *file).take(LIMIT + 1))
        .read_until(b'\n', &mut line)
        .map_err(|_| unsupported())?;
    if line.len() as u64 > LIMIT {
        return Err(unsupported());
    }
    let header: Header = serde_json::from_slice(&line).map_err(|_| unsupported())?;
    let meta = header.payload;
    if header.r#type != "session_meta" || meta.history_base.is_some() {
        return Err(unsupported());
    }
    let mode = meta.history_mode.as_ref().map_or(Ok(LEGACY), classify)?;
    if meta.id != thread {
        return Err(cli_refusal(Refusal::SessionMismatch));
    }
    file.rewind().map_err(|_| unsupported())?;
    Ok(Rollout {
        mode,
        checkout: sha256(meta.cwd.as_bytes()),
    })
}
