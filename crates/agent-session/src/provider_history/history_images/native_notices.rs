//! Machine notice projection requires an immutable producer/physical-row join.
use super::*;
use crate::notice::launch::{
    BoundRow, Lookup, PairedEvent, bound_paired_event, peek_codex_paired_event,
};
use crate::send::claude_notice::{sha256, store};
use std::cell::Cell;

#[derive(Default)]
pub(crate) struct Bindings {
    reader: Option<store::Reader>,
    launch: Option<BoundRow>,
    /// The post-clear prompt row: offset, text, row digest, and optional Codex paired event.
    clear_card: Option<BoundRow>,
    /// Codex terminal (tmux) notice rows confirmed by baseline scan.
    terminal: Vec<BoundRow>,
    incomplete: bool,
    failed: Cell<bool>,
}

pub(crate) enum Decision {
    NotBound,
    Rejected,
    Notice(Box<HistoryMessage>),
}

impl Bindings {
    pub(crate) fn load(
        state: Option<&Path>,
        session: &HistorySession,
        deadline: Instant,
        cache: &store::LiveCache,
    ) -> Result<Self, HistoryError> {
        let Some(state) = state else {
            return Ok(Self::default());
        };
        if !matches!(session.provider.as_str(), "claude" | "codex") {
            return Ok(Self::default());
        }
        let reader = store::Reader::open(state, &session.id, deadline, cache)
            .map_err(|_| HistoryError::Io)?;
        let launch_lookup = crate::notice::launch::binding(state, session, deadline);
        let clear_card_lookup = clear_card_binding(state, session, deadline);
        let terminal_lookup = crate::notice::terminal::bindings(
            state,
            &session.provider,
            &session.provider_session_id,
            deadline,
        );
        let incomplete = launch_lookup.is_incomplete()
            || clear_card_lookup.is_incomplete()
            || terminal_lookup.is_incomplete();
        Ok(Self {
            reader,
            launch: launch_lookup.found(),
            clear_card: clear_card_lookup.found(),
            terminal: terminal_lookup.found().unwrap_or_default(),
            incomplete,
            failed: Cell::new(false),
        })
    }

    pub(crate) fn load_for_source(
        state: &Path,
        provider: &str,
        provider_session_id: &str,
        agent_profile: Option<&str>,
        transcript_path: &Path,
        deadline: Instant,
    ) -> Result<(HistorySession, Self), HistoryError> {
        let session = HistorySession {
            archived_title_mode: crate::display_metadata::TitleMode::Auto,
            id: stable_history_id(provider, agent_profile, provider_session_id),
            provider: provider.to_owned(),
            provider_version: None,
            provider_session_id: provider_session_id.to_owned(),
            agent_profile: agent_profile.map(str::to_owned),
            title: None,
            prompt_preview: None,
            first_user_prompt_preview: None,
            last_user_prompt_preview: None,
            cwd: String::new(),
            repo_name: None,
            created_at: String::new(),
            updated_at: String::new(),
            archived_at: None,
            starred_at: None,
            resumable: false,
            archived_session_id: None,
            archived_title_state: None,
            transcript_path: transcript_path.to_path_buf(),
            catalog_stamp: Default::default(),
            agy_session_id: None,
        };
        let notices = Self::load(
            Some(state),
            &session,
            deadline,
            &store::LiveCache::default(),
        )?;
        Ok((session, notices))
    }

    pub(crate) fn has_pending_pair(&self) -> bool {
        self.launch.as_ref().is_some_and(|b| b.paired_pending)
            || self.clear_card.as_ref().is_some_and(|b| b.paired_pending)
    }

    pub(crate) fn is_bound_line(
        &self,
        session: &HistorySession,
        offset: u64,
        line: &[u8],
        value: &Value,
    ) -> bool {
        !matches!(
            self.project(session, offset, line, value, false),
            Decision::NotBound
        ) || self.is_bound_codex_event(session, offset, line, value)
    }

    pub(crate) fn launch_binding(&self) -> Option<&BoundRow> {
        self.launch.as_ref()
    }

    pub(crate) fn clear_card_binding(&self) -> Option<&BoundRow> {
        self.clear_card.as_ref()
    }

    pub(crate) fn terminal_bindings_count(&self) -> usize {
        self.terminal.len()
    }

    pub(crate) fn store_stamp(&self) -> Option<&store::StoreStamp> {
        self.reader.as_ref().map(store::Reader::stamp)
    }

    pub(crate) fn incomplete(&self) -> bool {
        self.incomplete
    }

    pub(crate) fn needs_preview_scan(&self) -> bool {
        self.incomplete
            || self.reader.is_some()
            || self.launch.is_some()
            || self.clear_card.is_some()
            || !self.terminal.is_empty()
    }

    /// True when `line` at `offset` is the exact paired Codex `user_message` event of a bound notice.
    pub(crate) fn is_bound_codex_event(
        &self,
        session: &HistorySession,
        offset: u64,
        line: &[u8],
        value: &Value,
    ) -> bool {
        if session.provider != "codex"
            || value["type"] != "event_msg"
            || value["payload"]["type"] != "user_message"
        {
            return false;
        }
        if bound_paired_event(
            self.launch.as_ref().and_then(|b| b.paired_event.as_ref()),
            offset,
            line,
        ) || bound_paired_event(
            self.clear_card
                .as_ref()
                .and_then(|b| b.paired_event.as_ref()),
            offset,
            line,
        ) || self
            .terminal
            .iter()
            .any(|b| bound_paired_event(b.paired_event.as_ref(), offset, line))
        {
            return true;
        }
        let Some(reader) = &self.reader else {
            return false;
        };
        let hash = sha256(crate::provider_prompt::native_notice::payload(line));
        if reader.live_codex_event_bound(offset, &hash) {
            return true;
        }
        // For archived Codex proofs (including tail-only scans), check the preceding response_item.
        let Ok(mut file) = fs::File::open(&session.transcript_path) else {
            return false;
        };
        let start = offset.saturating_sub(64 * 1024);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return false;
        }
        let mut buf = vec![0u8; (offset - start) as usize];
        if file.read_exact(&mut buf).is_err() {
            return false;
        }
        let mut cursor = start;
        for segment in buf.split_inclusive(|b| *b == b'\n') {
            let line_offset = cursor;
            cursor += segment.len() as u64;
            if let Ok(Some(Some(proof))) = reader.proof(line_offset)
                && proof
                    .codex
                    .as_ref()
                    .is_some_and(|c| c.event_offset == offset && c.event_payload_sha256 == hash)
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn check(&self) -> Result<(), HistoryError> {
        if self.failed.get() {
            Err(HistoryError::Io)
        } else {
            Ok(())
        }
    }

    pub(crate) fn project(
        &self,
        session: &HistorySession,
        offset: u64,
        line: &[u8],
        value: &Value,
        include_parts: bool,
    ) -> Decision {
        let bound = self
            .launch
            .as_ref()
            .filter(|binding| crate::notice::launch::bound_row(binding, offset, line, value))
            .or_else(|| {
                self.clear_card.as_ref().filter(|binding| {
                    binding.offset == offset
                        && sha256(crate::provider_prompt::native_notice::payload(line))
                            == binding.row_sha256
                })
            })
            .or_else(|| {
                self.terminal
                    .iter()
                    .find(|binding| crate::notice::launch::bound_row(binding, offset, line, value))
            });
        if let Some(binding) = bound {
            return Decision::Notice(Box::new(HistoryMessage {
                id: format!("{}-{offset}", session.id),
                paging_offset: offset,
                history_turn_id: None,
                prompt_request: None,
                row_class: Some(crate::provider_prompt::row_classes::RowClass::Notice),
                compaction: None,
                shell_command: None,
                author: None,
                role: "notice".into(),
                text: binding.text.clone(),
                timestamp: value
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                images: Vec::new(),
                audio: Vec::new(),
                audio_row: None,
                parts: include_parts.then(Vec::new),
                human_prompt: false,
            }));
        }
        let Some(reader) = &self.reader else {
            return Decision::NotBound;
        };
        let proof = match reader.proof(offset) {
            Ok(proof) => proof,
            Err(_) => {
                self.failed.set(true);
                return Decision::Rejected;
            }
        };
        let Some(proof) = proof else {
            return Decision::NotBound;
        };
        let Some(proof) = proof else {
            return Decision::Rejected;
        };
        if proof.claim.binding.provider_session_id != session.provider_session_id
            || proof.claim.binding.launch.profile != session.agent_profile
        {
            return Decision::Rejected;
        }
        let payload = crate::provider_prompt::native_notice::payload(line);
        if sha256(payload) != proof.row_payload_sha256 {
            return Decision::Rejected;
        }
        let row = if session.provider == "codex" {
            crate::provider_prompt::codex_notice::project(
                &session.transcript_path,
                value,
                &proof.claim,
                &proof,
            )
        } else {
            crate::provider_prompt::native_notice::row(value, &proof.claim.binding)
        };
        let Some(row) = row else {
            return Decision::Rejected;
        };
        if row.native_uuid != proof.native_uuid
            || row.text.len() != proof.claim.envelope_bytes
            || sha256(row.text.as_bytes()) != proof.claim.envelope_sha256
            || row.timestamp != proof.timestamp
        {
            return Decision::Rejected;
        }
        Decision::Notice(Box::new(HistoryMessage {
            id: format!("{}-{offset}", session.id),
            paging_offset: offset,
            history_turn_id: None,
            prompt_request: None,
            row_class: Some(crate::provider_prompt::row_classes::RowClass::Notice),
            compaction: None,
            shell_command: None,
            author: None,
            role: "notice".into(),
            text: row.text,
            timestamp: row.timestamp,
            images: Vec::new(),
            audio: Vec::new(),
            audio_row: None,
            parts: include_parts.then(Vec::new),
            human_prompt: false,
        }))
    }
}

/// How much of a conversation's head to search for its post-clear prompt.
const CARD_SCAN_BYTES: u64 = 4 * 1024 * 1024;

/// The first user row (provider context frames aside), when its exact text is the prompt recorded by this conversation's clear.
fn clear_card_binding(
    state: &Path,
    session: &HistorySession,
    deadline: Instant,
) -> Lookup<BoundRow> {
    let receipt = match crate::conversation::clear_card::receipt(
        state,
        &session.provider,
        &session.provider_session_id,
        deadline,
    ) {
        Lookup::Found(receipt) => receipt,
        Lookup::Missing => return Lookup::Missing,
        Lookup::Incomplete => return Lookup::Incomplete,
    };
    let Ok(file) = fs::File::open(&session.transcript_path) else {
        return Lookup::Missing;
    };
    let mut reader = BufReader::new(file.take(CARD_SCAN_BYTES));
    let (mut line, mut offset) = (Vec::new(), 0u64);
    loop {
        line.clear();
        if Instant::now() >= deadline {
            return Lookup::Incomplete;
        }
        let Ok(read) = reader.read_until(b'\n', &mut line) else {
            return Lookup::Missing;
        };
        if read == 0 {
            return if reader.get_ref().limit() == 0 {
                Lookup::Incomplete
            } else {
                Lookup::Missing
            };
        }
        if !line.ends_with(b"\n") {
            return if reader.get_ref().limit() == 0 {
                Lookup::Incomplete
            } else {
                Lookup::Missing
            };
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&line)
            && let Some((role, text, _, _)) = normalize_message(
                &session.provider,
                &session.provider_session_id,
                &line,
                &value,
            )
            && role == "user"
            && crate::provider_prompt::row_classes::human_user_text(&session.provider, &text)
            && !crate::provider_prompt::row_classes::notice::matches(
                &session.provider,
                &text,
                &value,
            )
        {
            // Only the conversation's first human row can be the card; context the
            // provider injects ahead of it, and the `/clear` command row that opens
            // the conversation, are not a person's prompt.
            if let Some(logical) =
                crate::notice::launch::receipt_text(&text, receipt.bytes, &receipt.sha256)
            {
                let row_sha256 = sha256(crate::provider_prompt::native_notice::payload(&line));
                let next_offset = offset + line.len() as u64;
                let (paired_event, paired_pending) = if session.provider == "codex" {
                    match peek_codex_paired_event(&mut reader, next_offset, logical) {
                        PairedEvent::Found(at, hash) => (Some((at, hash)), false),
                        PairedEvent::Pending => (None, true),
                        PairedEvent::Absent => (None, false),
                    }
                } else {
                    (None, false)
                };
                return Lookup::Found(BoundRow {
                    offset,
                    text: logical.to_owned(),
                    row_sha256,
                    paired_event,
                    paired_pending,
                });
            }
            return Lookup::Missing;
        }
        offset += line.len() as u64;
    }
}
