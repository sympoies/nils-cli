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
    incomplete: Cell<bool>,
}

pub(crate) enum Decision {
    Suppressed,
    Notice(Box<HistoryMessage>),
    Missing,
    // Ordinary headers use the usual user projection. Native system input
    // would otherwise be filtered out, so carry its provisional row here.
    Incomplete(Option<Box<HistoryMessage>>),
}

impl Bindings {
    pub(crate) fn load(
        state: Option<&Path>,
        session: &HistorySession,
        deadline: Instant,
        cache: &store::LiveCache,
    ) -> Self {
        let Some(state) = state else {
            return Self::default();
        };
        if !matches!(session.provider.as_str(), "claude" | "codex") {
            return Self::default();
        }
        let reader = store::Reader::open(state, &session.id, deadline, cache);
        let launch_lookup = crate::notice::launch::binding(state, session, deadline);
        let clear_card_lookup = clear_card_binding(state, session, deadline);
        let terminal_lookup = crate::notice::terminal::bindings(
            state,
            &session.provider,
            &session.provider_session_id,
            &session.transcript_path,
            deadline,
        );
        let incomplete = reader.is_err()
            || launch_lookup.is_incomplete()
            || clear_card_lookup.is_incomplete()
            || terminal_lookup.is_incomplete();
        Self {
            reader: reader.ok().flatten(),
            launch: launch_lookup.found(),
            clear_card: clear_card_lookup.found(),
            terminal: terminal_lookup.found().unwrap_or_default(),
            incomplete: Cell::new(incomplete),
        }
    }

    pub(crate) fn load_for_source(
        state: &Path,
        provider: &str,
        provider_session_id: &str,
        agent_profile: Option<&str>,
        transcript_path: &Path,
        deadline: Instant,
    ) -> (HistorySession, Self) {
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
        );
        (session, notices)
    }

    pub(crate) fn has_pending_pair(&self) -> bool {
        self.launch.as_ref().is_some_and(|b| b.paired_pending)
            || self.clear_card.as_ref().is_some_and(|b| b.paired_pending)
            || self.terminal.iter().any(|b| b.paired_pending)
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
        self.incomplete.get()
    }

    pub(crate) fn needs_preview_scan(&self) -> bool {
        self.incomplete.get()
            || self.reader.is_some()
            || self.launch.is_some()
            || self.clear_card.is_some()
            || !self.terminal.is_empty()
    }

    /// True when `line` at `offset` is the exact paired Codex `user_message` event of a bound notice.
    fn paired_event(
        &self,
        session: &HistorySession,
        offset: u64,
        line: &[u8],
        value: &Value,
    ) -> std::io::Result<bool> {
        if self
            .launch
            .iter()
            .chain(&self.clear_card)
            .chain(&self.terminal)
            .any(|b| bound_paired_event(b.paired_event.as_ref(), offset, line))
        {
            return Ok(true);
        }
        // Native Codex proofs require a client id. Plain typed events
        // cannot have archived proofs without that association.
        if value["payload"]["client_id"].as_str().is_none()
            || !crate::provider_prompt::row_classes::notice::header_input(value)
        {
            return Ok(false);
        }
        let Some(reader) = &self.reader else {
            return Ok(false);
        };
        let hash = sha256(crate::provider_prompt::native_notice::payload(line));
        if reader.live_codex_event_bound(offset, &hash) {
            return Ok(true);
        }
        // Archived proofs are keyed by the response offset. Tail scans
        // must cover the same association window as the producer.
        let mut file = fs::File::open(&session.transcript_path)?;
        let start = offset.saturating_sub(crate::provider_prompt::codex_notice::PAIR_WINDOW);
        file.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0; (offset - start) as usize];
        file.read_exact(&mut buf)?;
        let mut cursor = start;
        for segment in buf.split_inclusive(|b| *b == b'\n') {
            let at = cursor;
            cursor += segment.len() as u64;
            if !serde_json::from_slice::<Value>(segment)
                .is_ok_and(|row| crate::provider_prompt::codex_notice::user_response(&row))
            {
                continue;
            }
            if let Some(Some(proof)) = reader.proof(at)?
                && proof
                    .codex
                    .as_ref()
                    .is_some_and(|c| c.event_offset == offset && c.event_payload_sha256 == hash)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A match owns its physical row (or suppresses its paired event). A
    /// failed lookup can only make a parsed header provisional.
    pub(crate) fn classify(
        &self,
        session: &HistorySession,
        offset: u64,
        line: &[u8],
        value: &Value,
        include_parts: bool,
    ) -> Decision {
        if session.provider == "codex"
            && value["type"] == "event_msg"
            && value["payload"]["type"] == "user_message"
        {
            match self.paired_event(session, offset, line, value) {
                Ok(true) => return Decision::Suppressed,
                Err(_) => self.incomplete.set(true),
                Ok(false) => {}
            }
        } else {
            match self.project(session, offset, line, value, include_parts) {
                Ok(Some(decision)) => return decision,
                Err(_) => self.incomplete.set(true),
                Ok(None) => {}
            }
        }
        if !self.incomplete() {
            return Decision::Missing;
        }
        if session.provider == "claude"
            && let Some(row) = crate::provider_prompt::native_notice::candidate(
                value,
                &session.provider_session_id,
            )
        {
            return Decision::Incomplete(Some(Box::new(HistoryMessage {
                id: format!("{}-{offset}", session.id),
                paging_offset: offset,
                role: "user".into(),
                row_class: Some(RowClass::Notice),
                author: Some(Author::Uniform(TextAuthor::Unknown)),
                text: row.text,
                timestamp: row.timestamp,
                parts: include_parts.then(Vec::new),
                ..Default::default()
            })));
        }
        if crate::provider_prompt::row_classes::notice::header_input(value) {
            Decision::Incomplete(None)
        } else {
            Decision::Missing
        }
    }

    fn project(
        &self,
        session: &HistorySession,
        offset: u64,
        line: &[u8],
        value: &Value,
        include_parts: bool,
    ) -> std::io::Result<Option<Decision>> {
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
        let (text, timestamp) = if let Some(binding) = bound {
            (binding.text.clone(), projected_timestamp(value))
        } else {
            let Some(reader) = &self.reader else {
                return Ok(None);
            };
            let proof = reader.proof(offset)?;
            let Some(proof) = proof else {
                return Ok(None);
            };
            let Some(proof) = proof else {
                return Ok(Some(Decision::Suppressed));
            };
            if proof.claim.binding.provider_session_id != session.provider_session_id
                || proof.claim.binding.launch.profile != session.agent_profile
            {
                return Ok(Some(Decision::Suppressed));
            }
            let payload = crate::provider_prompt::native_notice::payload(line);
            if sha256(payload) != proof.row_payload_sha256 {
                return Ok(Some(Decision::Suppressed));
            }
            let row = if session.provider == "codex" {
                crate::provider_prompt::codex_notice::project(
                    &session.transcript_path,
                    value,
                    &proof.claim,
                    &proof,
                )?
            } else {
                crate::provider_prompt::native_notice::row(value, &proof.claim.binding)
            };
            let Some(row) = row else {
                return Ok(Some(Decision::Suppressed));
            };
            if row.native_uuid != proof.native_uuid
                || row.text.len() != proof.claim.envelope_bytes
                || sha256(row.text.as_bytes()) != proof.claim.envelope_sha256
                || row.timestamp != proof.timestamp
            {
                return Ok(Some(Decision::Suppressed));
            }
            (row.text, row.timestamp)
        };
        Ok(Some(Decision::Notice(Box::new(HistoryMessage {
            id: format!("{}-{offset}", session.id),
            paging_offset: offset,
            history_turn_id: None,
            prompt_request: None,
            row_class: Some(crate::provider_prompt::row_classes::RowClass::Notice),
            compaction: None,
            shell_command: None,
            author: None,
            role: "notice".into(),
            text,
            timestamp,
            images: Vec::new(),
            audio: Vec::new(),
            audio_row: None,
            parts: include_parts.then(Vec::new),
            human_prompt: false,
        }))))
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
        return Lookup::Incomplete;
    };
    let mut reader = BufReader::new(file.take(CARD_SCAN_BYTES));
    let (mut line, mut offset) = (Vec::new(), 0u64);
    loop {
        line.clear();
        if Instant::now() >= deadline {
            return Lookup::Incomplete;
        }
        let Ok(read) = reader.read_until(b'\n', &mut line) else {
            return Lookup::Incomplete;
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
                        PairedEvent::Pending if reader.get_ref().limit() == 0 => {
                            return Lookup::Incomplete;
                        }
                        PairedEvent::Pending => (None, true),
                        PairedEvent::ReadError => return Lookup::Incomplete,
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
