//! The agy 1.6.0 JSONL history surface. Only managed conversation bindings
//! select a file. File offsets distinguish rows even when step indices repeat.
pub(crate) mod shell;

use super::*;
use history_images::{ImageReadError, open_beneath_root};

mod tools;

const PROVIDER: &str = "agy";
const CURSOR_VERSION: &str = "agy-v1";
const UNSUPPORTED_ROW: &str = "Unsupported agy transcript row";
const APP_DATA_DIR: &str = ".gemini/antigravity-cli";
const TRANSCRIPT: &str = ".system_generated/logs/transcript_full.jsonl";

pub(crate) fn binding(record: &crate::SessionRecord) -> Option<(&str, &Path)> {
    let resume = record.provider_resume.as_ref()?;
    // N3 publishes this binding only after the ACP handshake and uses the
    // persisted launch home with agy's default app-data directory.
    if record.agent != PROVIDER
        || resume.provider != PROVIDER
        || resume.capture_method != "agy-acp-session-new"
        || record.runtime.as_ref()?.launch_id.is_empty()
    {
        return None;
    }
    let id = resume.session_id.as_str();
    let home = Path::new(crate::runtime_extra_string(record, "agy_acp_home")?);
    valid_binding(id, home).then_some((id, home))
}

fn valid_binding(id: &str, home: &Path) -> bool {
    home.is_absolute()
        && uuid::Uuid::parse_str(id)
            .is_ok_and(|uuid| !uuid.is_nil() && uuid.hyphenated().to_string() == id)
}

pub(crate) fn archived_home(archive: &ArchivedSession) -> Option<&Path> {
    let home = archive.agy_acp_home.as_deref()?;
    let id = &archive.provider_session_id;
    (archive.provider == PROVIDER
        && archive.schema_version == "agent-session.history-archive.v1"
        && crate::validate_id(archive.session_id.as_deref()?).is_ok()
        && valid_binding(id, home)
        && archive.history_id == stable_history_id(PROVIDER, archive.agent_profile.as_deref(), id))
    .then_some(home)
}

pub(super) fn archived_session(archive: &ArchivedSession) -> Option<HistorySession> {
    let home = archived_home(archive)?;
    let relative = transcript_path(&archive.provider_session_id);
    let transcript = open_transcript(home, &relative);
    if matches!(transcript, Err(HistoryError::NotFound)) {
        return None;
    }
    Some(HistorySession {
        id: archive.history_id.clone(),
        provider: PROVIDER.into(),
        provider_version: None,
        provider_session_id: archive.provider_session_id.clone(),
        agent_profile: archive.agent_profile.clone(),
        title: archive.title.clone(),
        prompt_preview: None,
        first_user_prompt_preview: None,
        last_user_prompt_preview: None,
        cwd: archive.cwd.clone(),
        repo_name: repo_name(&archive.cwd),
        created_at: archive.created_at.clone(),
        updated_at: archive.updated_at.clone(),
        archived_at: Some(archive.archived_at.clone()),
        starred_at: None,
        resumable: archive.agent_profile.is_none()
            && !archive.account.is_unknown()
            && transcript.is_ok(),
        archived_title_mode: archive.title_mode,
        archived_session_id: archive.session_id.clone(),
        archived_title_state: archive.title_state.clone(),
        transcript_path: home.join(relative),
        catalog_stamp: Default::default(),
        agy_session_id: archive.session_id.clone(),
    })
}

impl HistorySession {
    pub(crate) fn agy_managed_owner(&self, state: &Path) -> Option<String> {
        if self.archived_at.is_some() {
            return None;
        }
        let id = self.agy_session_id.as_deref()?;
        let record = catalog_scan::managed_record(&state.join("sessions").join(id), id)?;
        crate::agy::verify_stopped(&record)
            .is_err()
            .then(|| id.to_owned())
    }
}

/// The directory that holds one directory per conversation.
pub(crate) fn conversations_root(home: &Path) -> PathBuf {
    home.join(APP_DATA_DIR).join("brain")
}

fn transcript_path(id: &str) -> PathBuf {
    conversations_root(Path::new("")).join(id).join(TRANSCRIPT)
}

pub(super) fn catalog_session(
    record: &crate::SessionRecord,
    directory: Option<&Path>,
) -> Option<HistorySession> {
    let (id, home) = binding(record)?;
    let relative = transcript_path(id);
    // Include a bound but inaccessible transcript so a direct read reports
    // the usual bounded history error. Shell events may precede the first transcript.
    if matches!(
        open_transcript(home, &relative),
        Err(HistoryError::NotFound)
    ) && directory.is_none_or(|dir| !shell::path(dir, id).exists())
    {
        return None;
    }
    let profile = crate::session_agent_profile(record);
    Some(HistorySession {
        archived_title_mode: Default::default(),
        id: stable_history_id(PROVIDER, profile, id),
        provider: PROVIDER.into(),
        provider_version: None,
        provider_session_id: id.to_owned(),
        agent_profile: profile.map(str::to_owned),
        title: record.title.clone(),
        prompt_preview: None,
        first_user_prompt_preview: None,
        last_user_prompt_preview: None,
        cwd: record.cwd.clone(),
        repo_name: repo_name(&record.cwd),
        created_at: record.created_at.clone(),
        updated_at: record.updated_at.clone(),
        archived_at: None,
        starred_at: None,
        resumable: false,
        archived_session_id: None,
        archived_title_state: None,
        transcript_path: home.join(relative),
        catalog_stamp: Default::default(),
        agy_session_id: Some(record.id.clone()),
    })
}

/// A transcript larger than this is not scanned for delivery evidence.
const MAX_EVIDENCE_BYTES: u64 = 32 * 1024 * 1024;

/// The managed conversation id and how many whole user turns in its transcript
/// satisfy `is_match`; a missing transcript has none. `None` when the binding
/// or transcript cannot be read, so absence of a reading is never a count.
pub(crate) fn matching_user_turns(
    record: &crate::SessionRecord,
    is_match: impl Fn(&str) -> bool,
) -> Option<(String, usize)> {
    use std::io::BufRead;
    let (id, home) = binding(record)?;
    let Some(session) = catalog_session(record, None) else {
        return Some((id.to_owned(), 0));
    };
    let (file, len) = open_transcript(home, &transcript_path(id)).ok()?;
    if len > MAX_EVIDENCE_BYTES {
        return None;
    }
    let mut reader = std::io::BufReader::new(file);
    let (mut offset, mut count, mut line) = (0u64, 0usize, Vec::new());
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).ok()?;
        // A row still being written has no newline yet and is not evidence.
        if read == 0 || !line.ends_with(b"\n") {
            return Some((id.to_owned(), count));
        }
        let message = project(&session, &line, offset, false);
        offset += read as u64;
        if message.is_some_and(|m| m.role == "user" && is_match(&m.text)) {
            count += 1;
        }
    }
}

/// Check that a known, complete agy transcript has not changed since native
/// dispatch. Receipt settlement requires more than an unchanged count of
/// projected text, because projection can omit or shorten provider rows.
#[derive(Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct DispatchTranscript {
    device: u64,
    inode: u64,
    bytes: u64,
    changed: (i64, i64),
}

impl DispatchTranscript {
    pub(crate) fn capture(record: &crate::SessionRecord) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;

        let (id, home) = binding(record)?;
        let (mut file, bytes) = open_transcript(home, &transcript_path(id)).ok()?;
        let metadata = file.metadata().ok()?;
        if bytes != metadata.len() {
            return None;
        }
        if bytes > 0 {
            let mut tail = [0];
            file.seek(SeekFrom::End(-1)).ok()?;
            file.read_exact(&mut tail).ok()?;
            if tail
                != *b"
" || file.metadata().ok()?.len() != bytes
            {
                return None;
            }
        }
        Some(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            bytes,
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    pub(crate) fn is_current(&self, record: &crate::SessionRecord) -> bool {
        Self::capture(record).as_ref() == Some(self)
    }
}

pub(crate) fn latest_model(record: &crate::SessionRecord) -> Option<String> {
    let (id, home) = binding(record)?;
    let (mut file, len) = open_transcript(home, &transcript_path(id)).ok()?;
    let start = len.saturating_sub(REVERSE_MESSAGE_MAX_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.take(len - start).read_to_end(&mut tail).ok()?;
    let mut lines = tail.split(|byte| *byte == b'\n');
    lines.next_back()?; // Only newline-terminated records are complete.
    if start != 0 {
        lines.next()?;
    }
    lines.rev().take(MAX_MESSAGE_SCAN_LINES).find_map(|line| {
        if line.len() >= MAX_LINE_BYTES {
            return None;
        }
        let row: Value = serde_json::from_slice(line).ok()?;
        (row["type"] == "PLANNER_RESPONSE"
            && row["source"] == "MODEL"
            && row["status"] == "DONE"
            && row["step_index"].is_u64())
        .then(|| crate::session_model::model_label(row["model"].as_str()?))?
    })
}

pub(super) fn open_preview_transcript(session: &HistorySession) -> Option<fs::File> {
    let relative = transcript_path(&session.provider_session_id);
    let path = &session.transcript_path;
    if !path.ends_with(&relative) {
        return None;
    }
    let home = path.ancestors().nth(relative.components().count())?;
    open_transcript(home, &relative).ok().map(|(file, _)| file)
}

/// The launch/list preview of the bound conversation: the latest projected
/// user request, read from the same transcript rows the messages route
/// projects. Only newline-terminated rows project, so an incomplete trailing
/// row never becomes the preview.
pub(super) fn latest_user_preview(
    session: &HistorySession,
    mut file: fs::File,
    len: u64,
    budget: usize,
) -> Option<String> {
    let start = len.saturating_sub(budget as u64);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buffer = Vec::new();
    file.take(len - start).read_to_end(&mut buffer).ok()?;
    let mut preview = None;
    let mut offset = start;
    for raw in buffer.split_inclusive(|byte| *byte == b'\n') {
        if raw.last() == Some(&b'\n')
            && let Some(message) = project(session, raw, offset, false)
            && message.human_prompt
        {
            preview = Some(message.text);
        }
        offset += raw.len() as u64;
    }
    preview.map(|text| truncate_chars(&text, MAX_PREVIEW_CHARS))
}

pub(crate) fn verify_transcript(home: &Path, id: &str) -> Result<(), HistoryError> {
    open_transcript(home, &transcript_path(id)).map(drop)
}

fn open_transcript(root: &Path, relative: &Path) -> Result<(fs::File, u64), HistoryError> {
    let file = open_beneath_root(root, relative).map_err(|error| match error {
        ImageReadError::Deleted => HistoryError::NotFound,
        _ => HistoryError::Io,
    })?;
    let metadata = file.metadata().map_err(|_| HistoryError::Io)?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(HistoryError::Io);
    }
    Ok((file, metadata.len()))
}

impl HistoryCatalog {
    pub(super) fn agy_messages(
        &self,
        session: &HistorySession,
        cursor: Option<&str>,
        limit: usize,
        direction: HistoryMessageDirection,
        include_parts: bool,
    ) -> Result<HistoryMessagesPage, HistoryError> {
        let state = self
            .session_state_dir
            .as_deref()
            .ok_or(HistoryError::NotFound)?;
        let id = session
            .agy_session_id
            .as_deref()
            .ok_or(HistoryError::NotFound)?;
        let dir = state.join("sessions").join(id);
        let relative = transcript_path(&session.provider_session_id);
        // The catalog is cached. Recheck the source of authority on both
        // sides of the read, even when the session directory has gone away.
        let current_binding = || {
            if session.archived_at.is_some() {
                let archive =
                    read_archive(&self.archives_root, &session.id).ok_or(HistoryError::NotFound)?;
                let home = archived_home(&archive).ok_or(HistoryError::NotFound)?;
                if archive.session_id.as_deref() != Some(id)
                    || session.archived_at.as_ref() != Some(&archive.archived_at)
                    || home.join(&relative) != session.transcript_path
                {
                    return Err(HistoryError::NotFound);
                }
                return Ok((home.to_owned(), None));
            }
            let record = catalog_scan::managed_record(&dir, id).ok_or(HistoryError::NotFound)?;
            let (provider_id, home) = binding(&record).ok_or(HistoryError::NotFound)?;
            if provider_id != session.provider_session_id
                || crate::session_agent_profile(&record) != session.agent_profile.as_deref()
                || home.join(&relative) != session.transcript_path
            {
                return Err(HistoryError::NotFound);
            }
            Ok((home.to_owned(), record.runtime))
        };
        let (home, runtime) = current_binding()?;
        let home = home.as_path();
        let deadline = Instant::now() + MESSAGE_SCAN_MAX_DURATION;
        let ledger = if runtime.is_some() {
            shell::Ledger::load(&dir, &session.provider_session_id)?
        } else {
            shell::Ledger::default()
        };
        let mut opened = match open_transcript(home, &relative) {
            Ok(file) => Some(file),
            Err(HistoryError::NotFound) if !ledger.is_empty() => None,
            Err(HistoryError::NotFound) if cursor.is_some() => {
                return Err(HistoryError::InvalidCursor);
            }
            Err(error) => return Err(error),
        };
        let mut snapshot = match opened.as_mut() {
            Some((file, len)) => Some(TranscriptSnapshot {
                generation: incremental_file_generation(file, *len)?,
                history_id: &session.id,
                tail: incremental_continuity_hash(file, *len)?,
                file,
            }),
            None => None,
        };
        let position = cursor
            .map(|value| ledger.resume(&session.id, value, snapshot.as_mut()))
            .transpose()?;
        let offset = position.map(|p| p.0);
        if (direction == HistoryMessageDirection::Latest && offset.is_some())
            || (direction == HistoryMessageDirection::Older && offset.is_none())
        {
            return Err(HistoryError::InvalidCursor);
        }
        let forward = direction == HistoryMessageDirection::Forward;
        let mut page = match snapshot.as_mut() {
            None => HistoryMessagesPage {
                messages: Vec::new(),
                next_cursor: None,
                older_cursor: None,
            },
            Some(s) if forward => read_forward(
                session,
                s.file,
                s.generation.len,
                offset.unwrap_or(0),
                limit,
                include_parts,
                deadline,
            )?,
            Some(s) => history_images::read_messages_reverse_from_reader(
                session,
                s.file,
                s.generation.len,
                offset,
                limit,
                deadline,
                include_parts,
                &history_images::native_notices::Bindings::default(),
            )?,
        };
        let count = ledger.merge(
            &mut page,
            &session.id,
            position,
            forward,
            limit,
            include_parts,
        )?;
        if include_parts && let Some(snapshot) = snapshot.as_mut() {
            tools::attach_results(snapshot, &mut page.messages, deadline)?;
        }
        for value in [&mut page.next_cursor, &mut page.older_cursor]
            .into_iter()
            .flatten()
        {
            let raw = match snapshot.as_mut() {
                Some(s) => s.cursor(value.parse().map_err(|_| HistoryError::Io)?)?,
                None => shell::EMPTY.to_string(),
            };
            *value = ledger.cursor(&session.id, count, &raw);
        }
        #[cfg(test)]
        AFTER_READ.with(|slot| {
            if let Some(replace) = slot.take() {
                replace();
            }
        });
        if let Some(snapshot) = snapshot {
            let len = snapshot.generation.len;
            let (mut current, current_len) =
                open_transcript(home, &relative).map_err(|_| HistoryError::Io)?;
            let current_generation = incremental_file_generation(&current, current_len)?;
            if current_generation.file_identity != snapshot.generation.file_identity
                || current_len < len
                || (current_len == len && current_generation.digest != snapshot.generation.digest)
                || incremental_continuity_hash(&mut current, len)? != snapshot.tail
            {
                return Err(HistoryError::Io);
            }
        } else if !matches!(
            open_transcript(home, &relative),
            Err(HistoryError::NotFound)
        ) {
            return Err(HistoryError::Io);
        }
        let (_, current) = current_binding()?;
        if !crate::same_runtime_identity(runtime.as_ref(), current.as_ref()) {
            return Err(HistoryError::NotFound);
        }
        self.project_audio_references(session, &mut page.messages);
        Ok(page)
    }
}

struct TranscriptSnapshot<'a> {
    file: &'a mut fs::File,
    generation: IncrementalFileGeneration,
    history_id: &'a str,
    tail: String,
}

impl TranscriptSnapshot<'_> {
    fn cursor(&mut self, offset: u64) -> Result<String, HistoryError> {
        let len = self.generation.len;
        let tail = self.tail.clone();
        let generation = self.generation.digest.clone();
        let proof = self.proof(offset, len, &generation, &tail)?;
        Ok(format!(
            "{CURSOR_VERSION}.{offset}.{len}.{}.{proof}",
            self.generation.digest,
        ))
    }

    fn resume(&mut self, cursor: &str) -> Result<u64, HistoryError> {
        let (offset, previous_len, generation, proof) =
            parse_cursor(cursor).ok_or(HistoryError::InvalidCursor)?;
        if previous_len > self.generation.len
            || offset > previous_len
            || (previous_len == self.generation.len && generation != self.generation.digest)
            || !line_boundary(self.file, offset)?
        {
            return Err(HistoryError::InvalidCursor);
        }
        let tail = incremental_continuity_hash(self.file, previous_len)?;
        if self.proof(offset, previous_len, generation, &tail)? != proof {
            return Err(HistoryError::InvalidCursor);
        }
        Ok(offset)
    }

    fn proof(
        &mut self,
        offset: u64,
        len: u64,
        generation: &str,
        tail: &str,
    ) -> Result<String, HistoryError> {
        let boundary = incremental_continuity_hash(self.file, offset)?;
        Ok(digest_parts(&[
            self.history_id.as_bytes(),
            self.generation.file_identity.as_bytes(),
            &offset.to_le_bytes(),
            &len.to_le_bytes(),
            generation.as_bytes(),
            boundary.as_bytes(),
            tail.as_bytes(),
        ]))
    }
}

// Mailbox event ordering uses the physical byte boundary within each page.
pub(super) fn cursor_offset(cursor: &str) -> Option<u64> {
    shell::offset(cursor)
}

fn parse_cursor(cursor: &str) -> Option<(u64, u64, &str, &str)> {
    let [version, offset, len, generation, proof] =
        cursor.splitn(5, '.').collect::<Vec<_>>().try_into().ok()?;
    (version == CURSOR_VERSION
        && generation.len() == "sha256:".len() + 64
        && proof.len() == generation.len())
    .then_some((offset.parse().ok()?, len.parse().ok()?, generation, proof))
}

fn line_boundary(file: &fs::File, offset: u64) -> Result<bool, HistoryError> {
    use std::os::unix::fs::FileExt;
    if offset == 0 {
        return Ok(true);
    }
    let mut byte = [0];
    file.read_exact_at(&mut byte, offset - 1)
        .map_err(|_| HistoryError::Io)?;
    Ok(byte[0] == b'\n')
}

fn read_forward(
    session: &HistorySession,
    file: &mut fs::File,
    len: u64,
    offset: u64,
    limit: usize,
    include_parts: bool,
    deadline: Instant,
) -> Result<HistoryMessagesPage, HistoryError> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|_| HistoryError::Io)?;
    let available = (len - offset).min(REVERSE_MESSAGE_MAX_BYTES);
    let mut reader = BufReader::new(file.take(available));
    let mut line = Vec::new();
    let mut messages = Vec::new();
    let mut next = offset;
    for _ in 0..MAX_MESSAGE_SCAN_LINES {
        if messages.len() == limit || Instant::now() >= deadline || next == len {
            break;
        }
        let kind = read_bounded_line(&mut reader, &mut line).map_err(|_| HistoryError::Io)?;
        let end = offset + available - reader.get_ref().limit() - reader.buffer().len() as u64;
        let complete = match kind {
            BoundedLine::Line => line.last() == Some(&b'\n'),
            BoundedLine::Eof => false,
            BoundedLine::Oversized => line_boundary(reader.get_ref().get_ref(), end)?,
        };
        if !complete {
            // A bounded window may end inside an oversized row. Earlier rows
            // remain pageable; a whole window without a boundary refuses.
            if next == offset && end < len {
                return Err(HistoryError::Io);
            }
            break;
        }
        if kind == BoundedLine::Line
            && let Some(message) = project(session, &line, next, include_parts)
        {
            messages.push(message);
        }
        next = end;
    }
    Ok(HistoryMessagesPage {
        messages,
        next_cursor: (next < len).then(|| next.to_string()),
        older_cursor: None,
    })
}

pub(super) fn project(
    session: &HistorySession,
    line: &[u8],
    offset: u64,
    include_parts: bool,
) -> Option<HistoryMessage> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    if line.len() >= MAX_LINE_BYTES {
        return None;
    }
    let row: Value = serde_json::from_slice(line).ok()?;
    if row["status"] != "DONE" || row["step_index"].as_u64().is_none() {
        return None;
    }
    let role = match (row["type"].as_str()?, row["source"].as_str()?) {
        ("USER_INPUT", "USER_EXPLICIT") => "user",
        ("PLANNER_RESPONSE", "MODEL") => "assistant",
        _ => return None,
    };
    let content = &row["content"];
    // agy 1.6.0 emits tool-only planner steps before the final text.
    // Keep the original ordinal even if an invalid name is skipped.
    let tools: Vec<_> = row["tool_calls"]
        .as_array()
        .into_iter()
        .filter(|_| role == "assistant")
        .flatten()
        .enumerate()
        .filter_map(|(index, call)| Some((index, call["name"].as_str()?, call.get("args"))))
        .filter(|(_, name, _)| {
            !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        })
        .take(history_images::history_parts::MAX_PARTS_PER_MESSAGE)
        .collect();
    if role == "assistant" && content.is_null() && tools.is_empty() {
        return None;
    }
    let display_text = content.as_str().and_then(|text| {
        if role == "user" {
            let request = agent_memory::transcript_import::user_request(text)?;
            // Strip only the paired framing LFs of agy 1.6.0. Indentation and
            // a final newline inside the request belong to the sender.
            Some(
                request
                    .strip_prefix('\n')
                    .and_then(|body| body.strip_suffix('\n'))
                    .unwrap_or(request),
            )
        } else {
            Some(text)
        }
    });
    let marked = role == "user"
        && display_text.is_some_and(crate::provider_prompt::row_classes::notice::is_header);
    let summary;
    let (role, text) = match display_text.map(|text| if marked { text } else { text.trim() }) {
        None | Some("") if !tools.is_empty() => {
            let names: Vec<_> = tools.iter().map(|(_, name, _)| *name).collect();
            summary = format!("Tool call: {}", names.join(", "));
            (role, summary.as_str())
        }
        Some("") => return None,
        Some(text) => (role, text),
        None => ("notice", UNSUPPORTED_ROW),
    };
    let text = truncate_chars(text, MAX_MESSAGE_CHARS);
    let timestamp = timestamp(&row);
    let id = format!("{}-{offset}", session.id);
    use history_images::author::{Author, TextAuthor};
    use history_images::history_parts::HistoryPart;
    let author = (role == "user").then_some(if marked {
        TextAuthor::Unknown
    } else {
        TextAuthor::Person
    });
    let parts = include_parts.then(|| {
        let mut parts = Vec::new();
        if role == "notice" {
            parts.push(HistoryPart::Notice {
                id: format!("{id}-notice-0"),
                timestamp: timestamp.clone(),
                notice: text.clone(),
            });
        } else if display_text.is_some_and(|value| !value.trim().is_empty()) {
            parts.push(HistoryPart::Text {
                author,
                id: format!("{id}-text-0"),
                text: text.clone(),
                timestamp: timestamp.clone(),
                presentation: None,
            });
        }
        for (index, name, args) in tools {
            let call_id = format!("{id}-tool-{index}");
            history_images::history_parts::push_tool_call(
                name,
                args.filter(|value| value.is_object()),
                &call_id,
                Some(call_id.clone()),
                timestamp.as_deref(),
                &mut parts,
            );
        }
        // Reserve the longest serialized UTC end time and the growth from
        // "unknown" to "completed" before results can arrive on a later read.
        const STATUS_BYTES: usize = r#","ended_at":"-009999-12-31T23:59:59.999999999Z""#.len() + 2;
        history_images::history_parts::bound_parts_with_call_reserve(parts, STATUS_BYTES)
    });
    Some(HistoryMessage {
        id,
        paging_offset: offset,
        author: author.map(Author::Uniform),
        role: role.into(),
        audio_row: history_images::audio::row_identity(role == "user", &text, &row),
        text,
        timestamp,
        parts,
        human_prompt: role == "user",
        ..HistoryMessage::default()
    })
}

fn timestamp(row: &Value) -> Option<String> {
    row["created_at"]
        .as_str()
        .and_then(|value| value.parse::<jiff::Timestamp>().ok())
        .map(|timestamp| timestamp.to_string())
}

#[cfg(test)]
thread_local! {
    static AFTER_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(test)]
pub(crate) fn after_read_for_test(action: impl FnOnce() + 'static) {
    AFTER_READ.with(|slot| assert!(slot.replace(Some(Box::new(action))).is_none()));
}
