//! Private producer receipts for Codex terminal (tmux) notice sends.
use super::launch::{BoundRow, Lookup, PairedEvent, peek_codex_paired_event};
use crate::provider_prompt::native_notice::{self, Baseline};
use crate::send::claude_notice::sha256;
use crate::{CliContext, SessionRecord};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const DIR: &str = "terminal-notices";
const SCHEMA: &str = "agent-session.codex-terminal-notice.v1";
const MAX_SESSION_DIRS: usize = 10_000;
const MAX_RECEIPT_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema_version: String,
    provider_session_id: String,
    row_offset: u64,
    row_payload_sha256: String,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paired_event: Option<(u64, String)>,
    paired_pending: bool,
}

fn file_name(provider_session_id: &str) -> Option<String> {
    let plain = !provider_session_id.is_empty()
        && provider_session_id.len() <= 128
        && !provider_session_id.starts_with('.')
        && provider_session_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    plain.then(|| format!("{provider_session_id}.jsonl"))
}

pub(crate) fn save(context: &CliContext, record: &SessionRecord, bound: &BoundRow) {
    let Some(provider) = record
        .provider_resume
        .as_ref()
        .filter(|p| p.provider == "codex")
    else {
        return;
    };
    let Some(name) = file_name(&provider.session_id) else {
        return;
    };
    let dir = crate::session_dir(context, &record.id).join(DIR);
    if crate::ensure_private_dir(&dir).is_err() {
        return;
    }
    let entry = Record {
        schema_version: SCHEMA.into(),
        provider_session_id: provider.session_id.clone(),
        row_offset: bound.offset,
        row_payload_sha256: bound.row_sha256.clone(),
        text: bound.text.clone(),
        paired_event: bound.paired_event.clone(),
        paired_pending: bound.paired_pending,
    };
    let Ok(line) = serde_json::to_string(&entry) else {
        return;
    };
    let path = dir.join(name);
    #[cfg(unix)]
    let open = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
    };
    #[cfg(not(unix))]
    let open = OpenOptions::new().create(true).append(true).open(&path);
    if let Ok(mut file) = open {
        let _ = writeln!(file, "{line}");
    }
}

/// Confirm the exact Codex rollout row written after a terminal notice paste and persist its receipt.
pub(crate) fn confirm_and_save(
    context: &CliContext,
    record: &SessionRecord,
    baseline: &mut Baseline,
    text: &str,
    deadline: Instant,
) {
    let mut pending_row: Option<BoundRow> = None;
    loop {
        if let Some(bound) = scan_after_baseline(baseline, text) {
            if !bound.paired_pending {
                save(context, record, &bound);
                return;
            }
            pending_row = Some(bound);
        }
        if Instant::now() >= deadline {
            if let Some(bound) = pending_row {
                save(context, record, &bound);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn scan_after_baseline(baseline: &mut Baseline, expected_text: &str) -> Option<BoundRow> {
    let metadata = baseline.file.metadata().ok()?;
    if metadata.len() <= baseline.stamp.eof {
        return None;
    }
    baseline
        .file
        .seek(SeekFrom::Start(baseline.stamp.eof))
        .ok()?;
    let mut reader = BufReader::new(std::io::Read::by_ref(&mut baseline.file).take(1024 * 1024));
    let mut line = Vec::new();
    let mut offset = baseline.stamp.eof;
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).ok()?;
        if read == 0 || !line.ends_with(b"\n") {
            return None;
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&line)
            && super::launch::matches_row(&value, expected_text)
        {
            let row_sha256 = sha256(native_notice::payload(&line));
            let next_offset = offset + line.len() as u64;
            let (paired_event, paired_pending) =
                match peek_codex_paired_event(&mut reader, next_offset, expected_text) {
                    PairedEvent::Found(at, hash) => (Some((at, hash)), false),
                    PairedEvent::Pending | PairedEvent::ReadError => (None, true),
                    PairedEvent::Absent => (None, false),
                };
            return Some(BoundRow {
                offset,
                text: expected_text.to_owned(),
                row_sha256,
                paired_event,
                paired_pending,
            });
        }
        offset += line.len() as u64;
    }
}

/// A confirmation can finish before the provider appends its event. Revalidate
/// the saved response before allowing the immediately following line to pair.
fn resume_pair(path: &Path, row: &mut BoundRow) -> std::io::Result<()> {
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::Start(row.offset))?;
    let mut reader = BufReader::new(file.take(MAX_RECEIPT_FILE_BYTES));
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line)?;
    if !line.ends_with(b"\n") || sha256(native_notice::payload(&line)) != row.row_sha256 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    match peek_codex_paired_event(&mut reader, row.offset + line.len() as u64, &row.text) {
        PairedEvent::Found(at, hash) => row.paired_event = Some((at, hash)),
        PairedEvent::Absent => {}
        PairedEvent::Pending if reader.get_ref().limit() > 0 => return Ok(()),
        PairedEvent::Pending | PairedEvent::ReadError => {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
    }
    row.paired_pending = false;
    Ok(())
}

/// Load all persisted Codex terminal notice bindings for a conversation.
pub(crate) fn bindings(
    state: &Path,
    provider: &str,
    provider_session_id: &str,
    transcript: &Path,
    deadline: Instant,
) -> Lookup<Vec<BoundRow>> {
    if provider != "codex" {
        return Lookup::Missing;
    }
    let Some(name) = file_name(provider_session_id) else {
        return Lookup::Missing;
    };
    let entries = match fs::read_dir(state.join("sessions")) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Lookup::Missing,
        Err(_) => return Lookup::Incomplete,
    };
    let mut rows = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= MAX_SESSION_DIRS || Instant::now() >= deadline {
            return Lookup::Incomplete;
        }
        let Ok(entry) = entry else {
            return Lookup::Incomplete;
        };
        let path = entry.path().join(DIR).join(&name);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Lookup::Incomplete,
        };
        // One extra byte distinguishes a full final record from a truncated prefix.
        let mut reader = BufReader::new(file.take(MAX_RECEIPT_FILE_BYTES + 1));
        let mut line = String::new();
        loop {
            line.clear();
            if Instant::now() >= deadline {
                return Lookup::Incomplete;
            }
            let Ok(read) = reader.read_line(&mut line) else {
                return Lookup::Incomplete;
            };
            if reader.get_ref().limit() == 0 && reader.buffer().is_empty() {
                return Lookup::Incomplete;
            }
            if read == 0 {
                break;
            }
            if !line.ends_with('\n') {
                return Lookup::Incomplete;
            }
            let Ok(rec) = serde_json::from_str::<Record>(&line) else {
                return Lookup::Incomplete;
            };
            if rec.schema_version == SCHEMA && rec.provider_session_id == provider_session_id {
                let mut row = BoundRow {
                    offset: rec.row_offset,
                    text: rec.text,
                    row_sha256: rec.row_payload_sha256,
                    paired_event: rec.paired_event,
                    paired_pending: rec.paired_pending,
                };
                if row.paired_pending && resume_pair(transcript, &mut row).is_err() {
                    return Lookup::Incomplete;
                }
                rows.push(row);
            }
        }
    }
    if rows.is_empty() {
        Lookup::Missing
    } else {
        Lookup::Found(rows)
    }
}
