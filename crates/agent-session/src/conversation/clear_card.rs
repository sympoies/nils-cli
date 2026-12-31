//! The first prompt of `clear --initial-prompt-file` is machine input. Its receipt, kept
//! per provider conversation, lets history show the one row with the exact digest as a
//! notice; the same text without the receipt stays an ordinary user row.
use crate::send::claude_notice::{runtime::private_read, sha256};
use serde::{Deserialize, Serialize};
use std::path::Path;

const DIR: &str = "clear-cards";
const SCHEMA: &str = "agent-session.clear-card.v1";
const MAX_RECEIPT_BYTES: usize = 4096;
const MAX_SESSION_DIRS: usize = 10_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    schema_version: String,
    clear_id: String,
    provider: String,
    provider_session_id: String,
    pub(crate) bytes: usize,
    pub(crate) sha256: String,
}

/// A provider conversation id names its receipt file, so only plain names are accepted.
fn file_name(provider_session_id: &str) -> Option<String> {
    let plain = !provider_session_id.is_empty()
        && provider_session_id.len() <= 128
        && !provider_session_id.starts_with('.')
        && provider_session_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    plain.then(|| format!("{provider_session_id}.json"))
}

/// Written before the prompt is pasted, and removed again unless the paste is confirmed. A
/// failed write only leaves the row an ordinary user row, so it never blocks the clear or
/// its prompt.
pub(crate) fn save(
    context: &crate::CliContext,
    session_id: &str,
    provider: &str,
    clear_id: &str,
    provider_session_id: &str,
    prompt: &str,
) -> Option<std::path::PathBuf> {
    let name = file_name(provider_session_id)?;
    let dir = crate::session_dir(context, session_id).join(DIR);
    let receipt = Receipt {
        schema_version: SCHEMA.into(),
        clear_id: clear_id.into(),
        provider: provider.into(),
        provider_session_id: provider_session_id.into(),
        bytes: prompt.len(),
        sha256: sha256(prompt.as_bytes()),
    };
    let bytes = serde_json::to_vec(&receipt).ok()?;
    crate::ensure_private_dir(&dir).ok()?;
    let path = dir.join(name);
    crate::write_private_file(&path, &bytes).ok()?;
    Some(path)
}

fn read(path: &Path, provider: &str, provider_session_id: &str) -> Option<Receipt> {
    let bytes = private_read(path, MAX_RECEIPT_BYTES).ok()?;
    let receipt = serde_json::from_slice::<Receipt>(&bytes).ok()?;
    (receipt.schema_version == SCHEMA
        && receipt.provider == provider
        && receipt.provider_session_id == provider_session_id)
        .then_some(receipt)
}

/// The receipt a managed session wrote when it cleared into this provider conversation.
pub(crate) fn receipt_of_session(
    state: &Path,
    session_id: &str,
    provider: &str,
    provider_session_id: &str,
) -> Option<Receipt> {
    let name = file_name(provider_session_id)?;
    let path = state.join("sessions").join(session_id).join(DIR).join(name);
    read(&path, provider, provider_session_id)
}

/// The receipt of the one session directory that cleared into this provider conversation.
pub(crate) fn receipt(
    state: &Path,
    provider: &str,
    provider_session_id: &str,
    deadline: std::time::Instant,
) -> crate::notice::launch::Lookup<Receipt> {
    use crate::notice::launch::Lookup;
    let Some(name) = file_name(provider_session_id) else {
        return Lookup::Missing;
    };
    let entries = match std::fs::read_dir(state.join("sessions")) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Lookup::Missing,
        Err(_) => return Lookup::Incomplete,
    };
    let mut found = None;
    for (index, entry) in entries.enumerate() {
        if index >= MAX_SESSION_DIRS || std::time::Instant::now() >= deadline {
            return Lookup::Incomplete;
        }
        let Ok(entry) = entry else {
            return Lookup::Incomplete;
        };
        let path = entry.path().join(DIR).join(&name);
        if matches!(path.try_exists(), Ok(false)) {
            continue;
        }
        let Some(receipt) = read(&path, provider, provider_session_id) else {
            return Lookup::Incomplete;
        };
        if found.is_some() {
            return Lookup::Missing;
        }
        found = Some(receipt);
    }
    match found {
        Some(receipt) => Lookup::Found(receipt),
        None => Lookup::Missing,
    }
}
