//! Session-private shell rows share the transcript's complete-line boundaries.
//! The second cursor coordinate counts rows already passed at or before a
//! boundary, including when there is no provider transcript yet.
use super::*;
use crate::provider_prompt::row_classes::{
    self, RowClass,
    shell_command::{ShellCommand, display_text},
};

const MAX_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const EMPTY: &str = "empty";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Event {
    launch: String,
    request: String,
    timestamp: String,
    anchor: u64,
    shell: ShellCommand,
}

impl Event {
    fn key(&self) -> String {
        let phase = match self.shell {
            ShellCommand::Input { .. } => b"in".as_slice(),
            ShellCommand::Output { .. } => b"out".as_slice(),
        };
        digest_parts(&[self.launch.as_bytes(), self.request.as_bytes(), phase])
    }

    fn row(&self, history: &str, parts: bool) -> HistoryMessage {
        let shell = match &self.shell {
            ShellCommand::Input { command } => ShellCommand::Input {
                command: row_classes::bounded_text(command).0,
            },
            ShellCommand::Output {
                stdout,
                stderr,
                truncated,
            } => {
                let (stdout, out_cut) = row_classes::bounded_text(stdout);
                let (stderr, err_cut) = row_classes::bounded_text(stderr);
                ShellCommand::Output {
                    stdout,
                    stderr,
                    truncated: *truncated || out_cut || err_cut,
                }
            }
        };
        HistoryMessage {
            id: format!("{history}-shell-{}-{}", self.key(), self.anchor),
            paging_offset: self.anchor,
            author: Some(history_images::author::Author::shell(&shell)),
            role: "user".into(),
            text: display_text(&shell),
            row_class: Some(RowClass::ShellCommand),
            shell_command: Some(shell),
            timestamp: Some(self.timestamp.clone()),
            parts: parts.then(Vec::new),
            ..Default::default()
        }
    }
}

pub(super) fn path(dir: &Path, conversation: &str) -> PathBuf {
    dir.join(format!("agy-shell-{conversation}.json"))
}

#[derive(Default)]
pub(super) struct Ledger(Vec<Event>);

impl Ledger {
    pub(super) fn load(dir: &Path, conversation: &str) -> Result<Self, HistoryError> {
        let bytes =
            match crate::coordination::read_private_file(&path(dir, conversation), MAX_BYTES) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Self(Vec::new()));
                }
                Err(_) => return Err(HistoryError::Io),
            };
        let events: Vec<Event> = serde_json::from_slice(&bytes).map_err(|_| HistoryError::Io)?;
        if !events.is_sorted_by_key(|event| event.anchor) {
            return Err(HistoryError::Io);
        }
        Ok(Self(events))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn cursor(&self, history: &str, count: usize, raw: &str) -> String {
        let last = self.0[..count].last().map(Event::key).unwrap_or_default();
        let proof = digest_parts(&[
            history.as_bytes(),
            raw.as_bytes(),
            &count.to_le_bytes(),
            last.as_bytes(),
        ]);
        format!("{count}~{proof}~{raw}")
    }

    pub(super) fn resume(
        &self,
        history: &str,
        cursor: &str,
        snapshot: Option<&mut TranscriptSnapshot<'_>>,
    ) -> Result<(u64, usize), HistoryError> {
        let (count, raw) = split(cursor).ok_or(HistoryError::InvalidCursor)?;
        if count > self.0.len() || self.cursor(history, count, raw) != cursor {
            return Err(HistoryError::InvalidCursor);
        }
        let offset = if raw == EMPTY {
            0
        } else {
            snapshot.ok_or(HistoryError::InvalidCursor)?.resume(raw)?
        };
        Ok((offset, count))
    }

    // A raw scan has already collected up to limit provider rows. Merge only
    // shell rows inside that scan, then resume at the first excluded position.
    pub(super) fn merge(
        &self,
        page: &mut HistoryMessagesPage,
        history: &str,
        position: Option<(u64, usize)>,
        forward: bool,
        limit: usize,
        parts: bool,
    ) -> Result<usize, HistoryError> {
        let continuation = if forward {
            &mut page.next_cursor
        } else {
            &mut page.older_cursor
        };
        let bound = continuation
            .as_deref()
            .map(str::parse::<u64>)
            .transpose()
            .map_err(|_| HistoryError::Io)?;
        let (start, end) = if forward {
            (
                position.map_or(0, |p| p.1),
                self.0
                    .partition_point(|e| bound.is_none_or(|hi| e.anchor <= hi)),
            )
        } else {
            (
                self.0
                    .partition_point(|e| bound.is_some_and(|lo| e.anchor < lo)),
                position.map_or(self.0.len(), |p| p.1),
            )
        };
        let events = self.0.get(start..end).ok_or(HistoryError::InvalidCursor)?;
        // Only the nearest limit + 1 rows can affect this page or its boundary.
        let window = if forward {
            &events[..events.len().min(limit + 1)]
        } else {
            &events[events.len().saturating_sub(limit + 1)..]
        };
        page.messages
            .extend(window.iter().map(|e| e.row(history, parts)));
        page.messages
            .sort_by_key(|m| (m.paging_offset, m.shell_command.is_none()));
        let mut next = bound;
        if page.messages.len() > limit {
            if forward {
                next = Some(page.messages[limit].paging_offset);
                page.messages.truncate(limit);
            } else {
                page.messages.drain(..page.messages.len() - limit);
                next = Some(page.messages[0].paging_offset);
            }
        }
        let shell_rows = page
            .messages
            .iter()
            .filter(|m| m.shell_command.is_some())
            .count();
        let count = if forward {
            start + shell_rows
        } else {
            end - shell_rows
        };
        *continuation = next.map(|offset| offset.to_string());
        Ok(count)
    }
}

fn split(cursor: &str) -> Option<(usize, &str)> {
    let (count, rest) = cursor.split_once('~')?;
    Some((count.parse().ok()?, rest.split_once('~')?.1))
}

pub(super) fn offset(cursor: &str) -> Option<u64> {
    let (_, raw) = split(cursor)?;
    if raw == EMPTY {
        Some(0)
    } else {
        parse_cursor(raw).map(|p| p.0)
    }
}

// Writers hold the session record lock. Publish a complete private snapshot
// so readers never observe half an event or a partially rewritten ledger.
pub(crate) fn record(
    context: &crate::CliContext,
    record: &crate::SessionRecord,
    request: &str,
    shell: ShellCommand,
) -> Result<(), HistoryError> {
    use std::io::Write;
    let (conversation, home) = binding(record).ok_or(HistoryError::NotFound)?;
    let dir = crate::session_dir(context, &record.id);
    let mut ledger = Ledger::load(&dir, conversation)?;
    let anchor = match open_transcript(home, &transcript_path(conversation)) {
        Ok((mut file, len)) => {
            let start = len.saturating_sub(MAX_LINE_BYTES as u64 + 1);
            file.seek(SeekFrom::Start(start))
                .map_err(|_| HistoryError::Io)?;
            let mut tail = Vec::new();
            file.take(len - start)
                .read_to_end(&mut tail)
                .map_err(|_| HistoryError::Io)?;
            match tail.iter().rposition(|b| *b == b'\n') {
                Some(i) => start + i as u64 + 1,
                None if start == 0 => 0,
                None => return Err(HistoryError::Io),
            }
        }
        Err(HistoryError::NotFound) => 0,
        Err(error) => return Err(error),
    };
    let event = Event {
        launch: record
            .runtime
            .as_ref()
            .ok_or(HistoryError::Io)?
            .launch_id
            .clone(),
        request: request.to_owned(),
        timestamp: jiff::Timestamp::now().to_string(),
        anchor,
        shell,
    };
    if ledger.0.last().is_some_and(|last| last.anchor > anchor) {
        return Err(HistoryError::Io);
    }
    ledger.0.push(event);
    let bytes = serde_json::to_vec(&ledger.0).map_err(|_| HistoryError::Io)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(HistoryError::Io);
    }
    let mut staged = tempfile::NamedTempFile::new_in(&dir).map_err(|_| HistoryError::Io)?;
    staged
        .write_all(&bytes)
        .and_then(|_| staged.as_file().sync_all())
        .map_err(|_| HistoryError::Io)?;
    staged
        .persist(path(&dir, conversation))
        .map_err(|_| HistoryError::Io)?;
    fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| HistoryError::Io)
}
