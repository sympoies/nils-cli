use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::SessionRecord;

#[derive(Clone, Debug, Eq, PartialEq)]
struct PathStamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl PathStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::symlink_metadata(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                len: metadata.len(),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
                changed: (metadata.ctime(), metadata.ctime_nsec()),
            })
        }
        #[cfg(not(unix))]
        {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs() as i64, d.subsec_nanos() as i64))
                .unwrap_or((0, 0));
            Some(Self {
                device: 0,
                inode: 0,
                len: metadata.len(),
                modified,
                changed: (0, 0),
            })
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NoticeEvidenceStamp {
    ledger_dir: Option<PathStamp>,
    ledger: Option<PathStamp>,
    launch: Option<PathStamp>,
    terminal: Option<PathStamp>,
    clear_card: Option<PathStamp>,
}

impl NoticeEvidenceStamp {
    pub(crate) fn read(state: &Path, record: &SessionRecord) -> Self {
        let session_dir = state.join("sessions").join(&record.id);
        let provider_session_id = record
            .provider_resume
            .as_ref()
            .map(|p| p.session_id.as_str());
        Self {
            ledger_dir: PathStamp::read(&state.join("history/claude-notices")),
            ledger: PathStamp::read(&state.join("history/claude-notices/ledger.jsonl")),
            launch: PathStamp::read(&session_dir.join("launch-notice.json")),
            terminal: provider_session_id.and_then(|id| {
                PathStamp::read(
                    &session_dir
                        .join("terminal-notices")
                        .join(format!("{id}.jsonl")),
                )
            }),
            clear_card: provider_session_id.and_then(|id| {
                PathStamp::read(&session_dir.join("clear-cards").join(format!("{id}.json")))
            }),
        }
    }
}

pub(super) fn mask_bound_launch(
    buffer: &mut [u8],
    start: u64,
    binding: &crate::notice::launch::BoundRow,
) {
    if let Some(relative) = binding
        .offset
        .checked_sub(start)
        .and_then(|n| usize::try_from(n).ok())
        && relative < buffer.len()
        && let Some(end) = buffer[relative..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|n| relative + n + 1)
        && let Ok(value) = serde_json::from_slice::<Value>(&buffer[relative..end])
        && crate::notice::launch::bound_row(binding, binding.offset, &buffer[relative..end], &value)
    {
        buffer[relative..end - 1].fill(b' ');
    }
    // Mask the paired Codex user_message event strictly by offset and digest.
    if let Some((paired_offset, _)) = binding.paired_event.as_ref()
        && let Some(relative) = paired_offset
            .checked_sub(start)
            .and_then(|n| usize::try_from(n).ok())
        && relative < buffer.len()
        && let Some(end) = buffer[relative..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|n| relative + n + 1)
        && crate::notice::launch::bound_paired_event(
            binding.paired_event.as_ref(),
            *paired_offset,
            &buffer[relative..end],
        )
    {
        buffer[relative..end - 1].fill(b' ');
    }
    // Claude echoes the launch text in `last-prompt` and queue rows.
    let marker = b"agent-notice:v1";
    let mut line_start = 0;
    while line_start < buffer.len() {
        let line_end = buffer[line_start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(buffer.len(), |n| line_start + n);
        let line = &buffer[line_start..line_end];
        if line.windows(marker.len()).any(|window| window == marker)
            && serde_json::from_slice::<Value>(line)
                .is_ok_and(|value| crate::notice::launch::echoes_notice(&value, &binding.text))
        {
            buffer[line_start..line_end].fill(b' ');
        }
        line_start = line_end + 1;
    }
}

pub(super) fn mask_incomplete_headers(buffer: &mut [u8]) {
    let marker = b"agent-notice:v1";
    let mut line_start = 0;
    while line_start < buffer.len() {
        let line_end = buffer[line_start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(buffer.len(), |n| line_start + n);
        let line = &buffer[line_start..line_end];
        if line.windows(marker.len()).any(|window| window == marker) {
            buffer[line_start..line_end].fill(b' ');
        }
        line_start = line_end + 1;
    }
}

pub(super) fn mask_bound_notices(
    buffer: &mut [u8],
    start: u64,
    session: &crate::provider_history::HistorySession,
    notices: &crate::provider_history::history_images::native_notices::Bindings,
) {
    let mut line_start = 0;
    while line_start < buffer.len() {
        let line_end = buffer[line_start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(buffer.len(), |n| line_start + n);
        let line_with_nl_end = (line_end + 1).min(buffer.len());
        let line = &buffer[line_start..line_with_nl_end];
        let offset = start + line_start as u64;
        if let Ok(value) = serde_json::from_slice::<Value>(&buffer[line_start..line_end])
            && notices.is_bound_line(session, offset, line, &value)
        {
            buffer[line_start..line_end].fill(b' ');
        }
        line_start = line_end + 1;
    }
}
