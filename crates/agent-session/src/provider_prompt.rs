use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use agent_memory::transcript_import::is_machine_prompt;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::{
    AgentKind, SessionRecord, claude_projects_root, codex_sessions_root, read_claude_session_cwd,
    read_codex_resumable_session_meta, resolve_provider_transcript_path_from_roots,
    session_effective_provider_config_dir,
};

mod claude_source;
mod query_sources;
pub(crate) mod receipt_transcript;
pub(crate) use query_sources::QuerySources;
mod notice_observation;
pub(crate) use notice_observation::notice_observed_after;
mod preview;
pub(crate) mod row_classes;
use preview::PreviewMessages;
pub(crate) use preview::{LastMessage, SessionPreviews, claude_assistant_text};
pub(crate) use row_classes::notice::human_history_prompt as history_preview_prompt;

#[cfg(test)]
mod clear_card_tests;
#[cfg(test)]
mod launch_row_tests;
#[cfg(test)]
mod preview_regressions;

pub(crate) const PROVIDER_PROMPT_CAPABILITY: &str = "provider-prompt.v1";
pub const MAX_PROVIDER_PROMPT_BYTES: usize = 16 * 1024;
const MAX_PROVIDER_LINE_BYTES: usize = 256 * 1024;
const MAX_PROVIDER_READ_BYTES: usize = 64 * 1024;
const PROVIDER_CONTINUITY_BYTES: usize = 4 * 1024;
const CLAUDE_FALLBACK_DELAY: Duration = Duration::from_millis(750);
/// Maximum cold-read window used once when a list-projection tracker opens.
/// Later polls consume only appended bytes through `ProviderPromptTail`.
pub(crate) const MAX_LAST_PROMPT_RECOVERY_BYTES: usize = 64 * 1024 * 1024;
const MAX_LAST_PROMPT_INCREMENTAL_POLLS: usize = 16;
/// Claude Code writes this `user` record when a turn is interrupted.
pub(crate) const CLAUDE_INTERRUPT_MARKER_PREFIX: &str = "[Request interrupted by user";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderKind {
    Codex,
    Claude,
}

impl ProviderKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderPromptEvent {
    pub(crate) id: String,
    pub(crate) prompt: String,
    pub(crate) submitted_at: String,
    pub(crate) truncated: bool,
}

/// The most recent user prompt for a session, surfaced in the list projection.
/// Serialized into the HTTP response only; never written to daemon storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct LastPrompt {
    pub(crate) text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) submitted_at: Option<String>,
    pub(crate) truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProviderLastPromptRefresh {
    Current(Option<LastPrompt>),
    Pending,
    Invalidated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedPrompt {
    prompt: String,
    has_images: bool,
    truncated: bool,
    submitted_at: Option<String>,
    turn_id: Option<String>,
}

#[derive(Debug)]
struct PendingClaudePrompt {
    prompt: ParsedPrompt,
    started_at: Instant,
    canonical: bool,
}

#[derive(Debug, Clone)]
pub struct ProviderPromptSource {
    provider: ProviderKind,
    session_id: String,
    path: PathBuf,
}

impl ProviderPromptSource {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn validated_path(&self) -> Option<&Path> {
        source_still_matches(self).then_some(self.path.as_path())
    }

    pub(crate) fn for_history(
        provider: &str,
        session_id: impl Into<String>,
        path: PathBuf,
    ) -> Option<Self> {
        let provider = match provider {
            "codex" => ProviderKind::Codex,
            "claude" => ProviderKind::Claude,
            _ => return None,
        };
        Some(Self {
            provider,
            session_id: session_id.into(),
            path,
        })
    }

    #[cfg(test)]
    pub(crate) fn test_path(
        provider: ProviderKind,
        session_id: impl Into<String>,
        path: PathBuf,
    ) -> Self {
        Self {
            provider,
            session_id: session_id.into(),
            path,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

/// Compact string-valued image_url and data payloads while framing a JSON line.
/// Keep escapes and non-ASCII bytes for serde_json to validate; discard only
/// ordinary ASCII string content. Text fields and structural bytes stay exact.
/// State survives read boundaries, so inline images do not consume the line
/// buffer while the existing per-poll I/O budget still bounds scanning work.
#[derive(Debug, Default)]
struct ImageUrlElision {
    string_start: Option<usize>,
    escaped: bool,
    unicode_remaining: u8,
    image_key: bool,
    image_value: bool,
    eliding: bool,
}

impl ImageUrlElision {
    fn skip(&mut self, byte: u8, partial: &[u8]) -> bool {
        if let Some(start) = self.string_start {
            if self.unicode_remaining > 0 {
                self.unicode_remaining -= 1;
            } else if self.escaped {
                self.escaped = false;
                if byte == b'u' {
                    self.unicode_remaining = 4;
                }
            } else if byte == b'\\' {
                self.escaped = true;
            } else if byte == b'"' {
                self.string_start = None;
                self.image_key =
                    !self.eliding && matches!(&partial[start..], b"\"image_url" | b"\"data");
                self.eliding = false;
            } else if self.eliding && (b' '..=b'~').contains(&byte) {
                return true;
            }
        } else if byte == b'"' {
            self.string_start = Some(partial.len());
            self.eliding = self.image_value;
            self.image_value = false;
            self.image_key = false;
        } else if !byte.is_ascii_whitespace() {
            self.image_value = byte == b':' && self.image_key;
            self.image_key = false;
        }
        false
    }
}

fn compact_display_line(line: &[u8]) -> Option<Vec<u8>> {
    let mut elision = ImageUrlElision::default();
    let mut partial = Vec::new();
    for &byte in line {
        if elision.skip(byte, &partial) {
            continue;
        }
        if partial.len() >= row_classes::ADJACENT_BYTES {
            return None;
        }
        partial.push(byte);
    }
    Some(partial)
}

/// Goal updates belong only to the list preview, not prompt submission or
/// broker acknowledgement. Track identity/objective across ordinary messages
/// and recovery so usage and status updates cannot resurrect an older goal.
#[derive(Debug, Default)]
struct GoalPreviewState {
    previous: Option<(u64, [u8; 32])>,
    unknown_baseline: bool,
}

impl GoalPreviewState {
    fn observe(&mut self, value: &Value, session_id: &str) -> Option<ParsedPrompt> {
        let payload = value.get("payload")?;
        if value.get("type")?.as_str()? != "event_msg"
            || payload.get("type")?.as_str()? != "thread_goal_updated"
            || payload.get("threadId")?.as_str()? != session_id
        {
            return None;
        }
        let goal = payload.get("goal")?;
        if goal.is_null() {
            self.previous = None;
            self.unknown_baseline = false;
            return None;
        }
        if goal.get("threadId")?.as_str()? != session_id {
            return None;
        }
        let objective = goal.get("objective")?.as_str()?.trim();
        let created_at = goal.get("createdAt")?.as_u64()?;
        let status = goal.get("status")?.as_str()?;
        let bounded = bounded_prompt(objective)?;
        // Compare a fixed-size digest, not a truncated prefix: objective edits
        // beyond the displayed prefix still represent a new instruction.
        use sha2::{Digest, Sha256};
        let identity = (created_at, Sha256::digest(objective.as_bytes()).into());
        // A tail window may start after this Goal was created. Its first
        // snapshot establishes a baseline, unless its timestamp identifies a
        // creation in this window; usage/status alone is not a new instruction.
        let created_now = provider_timestamp(value)
            .and_then(|timestamp| timestamp.parse::<jiff::Timestamp>().ok())
            .and_then(|timestamp| u64::try_from(timestamp.as_second()).ok())
            == Some(created_at);
        let changed =
            self.previous.as_ref() != Some(&identity) && (!self.unknown_baseline || created_now);
        self.unknown_baseline = false;
        self.previous = Some(identity);
        if !changed || status != "active" {
            return None;
        }
        let mut prompt = bounded_prompt(&format!("Goal: {}", bounded.prompt))?;
        prompt.truncated |= bounded.truncated;
        prompt.submitted_at = provider_timestamp(value);
        Some(prompt)
    }
}

#[derive(Debug)]
pub struct ProviderPromptTail {
    source: ProviderPromptSource,
    identity: FileIdentity,
    offset: u64,
    continuity: Vec<u8>,
    partial: Vec<u8>,
    record_bytes: usize,
    display_only_partial: bool,
    image_elision: ImageUrlElision,
    goal: GoalPreviewState,
    preview: Option<LastPrompt>,
    messages: PreviewMessages,
    discarding_oversized_line: bool,
    pending_claude: VecDeque<PendingClaudePrompt>,
    /// Claude input enqueued behind a running turn during the current poll.
    /// Read by the submission and queue-only acknowledgement projections.
    claude_enqueued: Vec<receipt_transcript::QueuedPrompt>,
    opened_at: jiff::Timestamp,
    codex_notice_submissions: Vec<String>,
    claude_fallback_delay: Duration,
    disabled: bool,
    /// Receipt-bound launch notice text; its `last-prompt` and queue echoes are not prompts.
    launch_notice: Option<String>,
    /// Exact launch row (and optional Codex paired event) excluded by offset and digest.
    launch_binding: Option<crate::notice::launch::BoundRow>,
    /// True when a launch/receipt lookup could not finish; header rows must stay out of prompts.
    incomplete_lookup: bool,
    /// Optional state directory + profile for live producer-evidence checks (ledger, terminal, launch, card).
    state_dir: Option<PathBuf>,
    agent_profile: Option<String>,
}

#[derive(Debug)]
struct ProviderPromptPoll {
    events: Vec<ProviderPromptEvent>,
    preview: Option<LastPrompt>,
    caught_up: bool,
    invalidated: bool,
}

#[derive(Debug)]
pub(crate) struct ProviderLastPromptTracker {
    tail: ProviderPromptTail,
    last_prompt: Option<LastPrompt>,
    awaiting_launch_binding: bool,
    incomplete_lookup: bool,
    has_card: bool,
}

impl ProviderPromptTail {
    pub fn resolve_source(record: &SessionRecord) -> Option<ProviderPromptSource> {
        resolve_provider_prompt_source(record)
    }

    pub(crate) fn open_source_at_eof(source: ProviderPromptSource) -> Option<Self> {
        Self::open_source(source, CLAUDE_FALLBACK_DELAY, true, true).ok()
    }

    pub(crate) fn open_new_runtime_source(source: ProviderPromptSource) -> Option<Self> {
        Self::open_source(source, CLAUDE_FALLBACK_DELAY, false, true).ok()
    }

    fn open_source(
        source: ProviderPromptSource,
        claude_fallback_delay: Duration,
        baseline_at_eof: bool,
        validate_source_identity: bool,
    ) -> io::Result<Self> {
        if validate_source_identity && !source_still_matches(&source) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "provider transcript no longer matches the cached session identity",
            ));
        }
        let (mut file, metadata) = open_regular_file(&source.path)?;
        let identity = file_identity(&metadata);
        if validate_source_identity
            && (!source_still_matches(&source)
                || !opened_file_still_current(&source.path, identity))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "provider transcript changed while validating cached session identity",
            ));
        }
        let offset = if baseline_at_eof { metadata.len() } else { 0 };
        Ok(Self {
            source,
            identity,
            offset,
            continuity: read_continuity(&mut file, offset)?,
            partial: Vec::new(),
            record_bytes: 0,
            display_only_partial: false,
            image_elision: ImageUrlElision::default(),
            goal: GoalPreviewState::default(),
            preview: None,
            messages: PreviewMessages::default(),
            discarding_oversized_line: false,
            pending_claude: VecDeque::new(),
            claude_enqueued: Vec::new(),
            opened_at: jiff::Timestamp::now(),
            codex_notice_submissions: Vec::new(),
            claude_fallback_delay,
            disabled: false,
            launch_notice: None,
            launch_binding: None,
            incomplete_lookup: false,
            state_dir: None,
            agent_profile: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn open_path(
        provider: ProviderKind,
        session_id: &str,
        path: PathBuf,
        claude_fallback_delay: Duration,
    ) -> io::Result<Self> {
        Self::open_source(
            ProviderPromptSource {
                provider,
                session_id: session_id.to_string(),
                path,
            },
            claude_fallback_delay,
            true,
            false,
        )
    }

    pub(crate) fn provider(&self) -> ProviderKind {
        self.source.provider
    }

    pub(crate) fn poll(&mut self) -> io::Result<Vec<ProviderPromptEvent>> {
        self.poll_status().map(|status| status.events)
    }

    /// Prompts the provider accepted during this poll: the prompt events plus,
    /// for Claude, input enqueued behind a running turn, which reaches the
    /// transcript as a `user` record only once the turn takes it.
    #[cfg(test)]
    pub(crate) fn poll_submitted_prompts(&mut self) -> io::Result<Vec<String>> {
        let mut prompts = self
            .poll()?
            .into_iter()
            .map(|event| event.prompt)
            .collect::<Vec<_>>();
        prompts.extend(self.claude_enqueued.drain(..).map(|queued| queued.text));
        prompts.append(&mut self.codex_notice_submissions);
        Ok(prompts)
    }

    /// Newly observed Claude queue records, excluding ordinary prompt events.
    #[cfg(test)]
    pub(crate) fn poll_queued_prompts(&mut self) -> io::Result<Vec<String>> {
        Ok(self
            .poll_queue_records()?
            .into_iter()
            .map(|queued| queued.text)
            .collect())
    }

    pub(crate) fn poll_queue_records(
        &mut self,
    ) -> io::Result<Vec<receipt_transcript::QueuedPrompt>> {
        self.poll()?;
        self.claude_enqueued
            .retain(|queue| queue.fresh_since(self.opened_at));
        Ok(std::mem::take(&mut self.claude_enqueued))
    }

    fn poll_status(&mut self) -> io::Result<ProviderPromptPoll> {
        self.claude_enqueued.clear();
        self.codex_notice_submissions.clear();
        if self.disabled {
            return Ok(ProviderPromptPoll {
                events: Vec::new(),
                preview: None,
                caught_up: false,
                invalidated: true,
            });
        }

        let (mut file, metadata) = open_regular_file(&self.source.path)?;
        let identity = file_identity(&metadata);
        let continuous = identity == self.identity
            && metadata.len() >= self.offset
            && continuity_matches(&mut file, self.offset, &self.continuity)?;
        if !continuous {
            self.reset_to_eof(&mut file, &metadata, identity)?;
            if !source_still_matches(&self.source)
                || !opened_file_still_current(&self.source.path, identity)
            {
                self.disabled = true;
            }
            return Ok(ProviderPromptPoll {
                events: Vec::new(),
                preview: None,
                caught_up: false,
                invalidated: true,
            });
        }

        self.preview = None;
        let available = metadata.len().saturating_sub(self.offset);
        let read_len = usize::try_from(available)
            .unwrap_or(usize::MAX)
            .min(MAX_PROVIDER_READ_BYTES);
        let mut events = Vec::new();
        if read_len > 0 {
            file.seek(SeekFrom::Start(self.offset))?;
            let mut bytes = vec![0u8; read_len];
            let read = file.read(&mut bytes)?;
            self.offset = self.offset.saturating_add(read as u64);
            update_continuity(&mut self.continuity, &bytes[..read]);
            self.consume(&bytes[..read], &mut events);
        }

        if self.source.provider == ProviderKind::Claude {
            self.drain_ready_claude(&mut events);
        }
        Ok(ProviderPromptPoll {
            preview: self.preview.take(),
            events,
            caught_up: self.offset >= metadata.len(),
            invalidated: false,
        })
    }

    fn reset_to_eof(
        &mut self,
        file: &mut File,
        metadata: &fs::Metadata,
        identity: FileIdentity,
    ) -> io::Result<()> {
        self.identity = identity;
        self.offset = metadata.len();
        self.continuity = read_continuity(file, self.offset)?;
        self.partial.clear();
        self.record_bytes = 0;
        self.display_only_partial = false;
        self.image_elision = ImageUrlElision::default();
        self.goal = GoalPreviewState {
            unknown_baseline: true,
            ..Default::default()
        };
        self.preview = None;
        self.messages = PreviewMessages::default();
        self.discarding_oversized_line = false;
        self.pending_claude.clear();
        self.claude_enqueued.clear();
        self.codex_notice_submissions.clear();
        Ok(())
    }

    fn consume(&mut self, bytes: &[u8], events: &mut Vec<ProviderPromptEvent>) {
        for (index, &byte) in bytes.iter().enumerate() {
            self.record_bytes = self.record_bytes.saturating_add(1);
            if byte == b'\n' {
                if !self.discarding_oversized_line {
                    if self.partial.last() == Some(&b'\r') {
                        self.partial.pop();
                    }
                    if let Ok(line) = std::str::from_utf8(&self.partial) {
                        let end = self.offset.saturating_sub((bytes.len() - index - 1) as u64);
                        self.consume_line(line.to_string(), end, events);
                    }
                }
                if self.discarding_oversized_line {
                    self.messages.skipped_record(self.record_bytes);
                }
                self.record_bytes = 0;
                self.display_only_partial = false;
                self.partial.clear();
                self.image_elision = ImageUrlElision::default();
                self.discarding_oversized_line = false;
                continue;
            }
            if self.discarding_oversized_line {
                continue;
            }
            if self.image_elision.skip(byte, &self.partial) {
                continue;
            }
            if self.partial.len() >= row_classes::ADJACENT_BYTES {
                self.partial.clear();
                self.discarding_oversized_line = true;
                continue;
            }
            self.partial.push(byte);
        }
    }

    fn consume_line(&mut self, line: String, end: u64, events: &mut Vec<ProviderPromptEvent>) {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            self.messages.skipped_record(self.record_bytes);
            return;
        };
        let line_start = end.saturating_sub(self.record_bytes as u64);
        if let Some(binding) = self.launch_binding.as_ref()
            && (crate::notice::launch::bound_row(binding, line_start, line.as_bytes(), &value)
                || crate::notice::launch::bound_paired_event(
                    binding.paired_event.as_ref(),
                    line_start,
                    line.as_bytes(),
                ))
        {
            return;
        }
        if let Some(state_dir) = self.state_dir.as_deref()
            && line.contains("agent-notice:v1")
            && let Ok((session, notices)) =
                crate::provider_history::history_images::native_notices::Bindings::load_for_source(
                    state_dir,
                    self.source.provider.as_str(),
                    &self.source.session_id,
                    self.agent_profile.as_deref(),
                    &self.source.path,
                    Instant::now() + Duration::from_secs(2),
                )
            && (notices.is_bound_line(&session, line_start, line.as_bytes(), &value)
                || notices.incomplete())
        {
            return;
        }
        let projected = self
            .messages
            .observe(
                &value,
                self.source.provider,
                &self.source.session_id,
                self.record_bytes,
                true,
                line.len(),
            )
            .filter(|prompt| {
                !self.incomplete_lookup || !row_classes::notice::is_header(&prompt.prompt)
            });
        if self.messages.take_card_consumed()
            || self.display_only_partial
            || line.len() > MAX_PROVIDER_LINE_BYTES
        {
            return;
        }
        match self.source.provider {
            ProviderKind::Codex => {
                if let Some(prompt) = projected {
                    self.preview = Some(LastPrompt::from(prompt.clone()));
                    events.push(provider_event(prompt));
                } else if let Some(text) =
                    row_classes::notice::input("codex", &value, &self.source.session_id)
                {
                    if let Some(prompt) = parse_codex_prompt_value(&value)
                        && !prompt.truncated
                        && prompt.prompt == text
                        && !self.codex_notice_submissions.contains(&text)
                    {
                        self.codex_notice_submissions.push(text);
                    }
                } else if let Some(prompt) = self.goal.observe(&value, &self.source.session_id) {
                    self.preview = Some(LastPrompt::from(prompt));
                }
            }
            ProviderKind::Claude => {
                if self
                    .launch_notice
                    .as_deref()
                    .is_some_and(|notice| crate::notice::launch::echoes_notice(&value, notice))
                {
                    return;
                }
                if let Some(prompt) = projected {
                    self.preview = Some(LastPrompt::from(prompt));
                }
                if let Some(text) = claude_enqueued_text(&value, &self.source.session_id) {
                    // Delivery proof must never compare a truncated preview.
                    self.claude_enqueued
                        .push(receipt_transcript::QueuedPrompt::new(
                            &value,
                            &self.source.session_id,
                            text.into_owned(),
                            end,
                        ));
                    return;
                }
                if let Some(prompt) = parse_claude_last_prompt(&line, &self.source.session_id) {
                    let match_index = match prompt.turn_id.as_deref() {
                        Some(turn_id) => self.pending_claude.iter().position(|candidate| {
                            candidate.prompt.turn_id.as_deref() == Some(turn_id)
                        }),
                        None if self.pending_claude.len() == 1
                            && self.pending_claude[0].prompt.turn_id.is_none() =>
                        {
                            Some(0)
                        }
                        None => None,
                    };
                    if let Some(index) = match_index {
                        let candidate = &mut self.pending_claude[index];
                        candidate.prompt.prompt = prompt.prompt;
                        candidate.prompt.truncated = prompt.truncated;
                        if prompt.submitted_at.is_some() {
                            candidate.prompt.submitted_at = prompt.submitted_at;
                        }
                        candidate.canonical = true;
                    }
                    return;
                }
                if let Some(prompt) = parse_claude_user_prompt(&line, &self.source.session_id) {
                    self.pending_claude.push_back(PendingClaudePrompt {
                        prompt,
                        started_at: Instant::now(),
                        canonical: false,
                    });
                }
            }
        }
    }

    fn drain_ready_claude(&mut self, events: &mut Vec<ProviderPromptEvent>) {
        while self.pending_claude.front().is_some_and(|candidate| {
            candidate.canonical || candidate.started_at.elapsed() >= self.claude_fallback_delay
        }) {
            let candidate = self
                .pending_claude
                .pop_front()
                .expect("ready candidate exists");
            events.push(provider_event(candidate.prompt));
        }
    }
}

impl ProviderLastPromptTracker {
    #[cfg(test)]
    pub(crate) fn open_source(source: ProviderPromptSource) -> Option<Self> {
        Self::open_source_with_binding(
            source,
            crate::notice::launch::Lookup::Missing,
            None,
            None,
            None,
        )
    }

    /// For fixtures whose transcript is not a discovered provider source.
    #[cfg(test)]
    pub(crate) fn open_source_unvalidated(
        source: ProviderPromptSource,
        binding: crate::notice::launch::Lookup<crate::notice::launch::BoundRow>,
        card: Option<crate::conversation::clear_card::Receipt>,
        state_dir: Option<PathBuf>,
        agent_profile: Option<String>,
    ) -> Option<Self> {
        let incomplete = binding.is_incomplete();
        let bound = binding.found();
        let mut tracker = Self::open_source_with_validation(
            source,
            false,
            bound.as_ref(),
            card,
            incomplete,
            state_dir,
            agent_profile,
        )?;
        tracker.incomplete_lookup = tracker.incomplete_lookup || incomplete;
        tracker.awaiting_launch_binding = tracker.incomplete_lookup || bound.is_none();
        Some(tracker)
    }

    pub(crate) fn open_source_with_binding(
        source: ProviderPromptSource,
        binding: crate::notice::launch::Lookup<crate::notice::launch::BoundRow>,
        card: Option<crate::conversation::clear_card::Receipt>,
        state_dir: Option<PathBuf>,
        agent_profile: Option<String>,
    ) -> Option<Self> {
        let incomplete = binding.is_incomplete();
        let bound = binding.found();
        let awaiting = incomplete
            || (bound.is_none()
                && matches!(source.provider, ProviderKind::Claude | ProviderKind::Codex));
        let mut tracker = Self::open_source_with_validation(
            source,
            true,
            bound.as_ref(),
            card,
            incomplete,
            state_dir,
            agent_profile,
        )?;
        tracker.awaiting_launch_binding = awaiting;
        tracker.incomplete_lookup = tracker.incomplete_lookup || incomplete;
        Some(tracker)
    }

    fn open_source_with_validation(
        source: ProviderPromptSource,
        validate_source_identity: bool,
        binding: Option<&crate::notice::launch::BoundRow>,
        card: Option<crate::conversation::clear_card::Receipt>,
        incomplete: bool,
        state_dir: Option<PathBuf>,
        agent_profile: Option<String>,
    ) -> Option<Self> {
        // Establish the append offset before the cold read. Any bytes written
        // during recovery remain after this offset and are consumed by refresh.
        let mut tail = ProviderPromptTail::open_source(
            source.clone(),
            CLAUDE_FALLBACK_DELAY,
            true,
            validate_source_identity,
        )
        .ok()?;
        let (last_prompt, goal, messages, notices_incomplete) = read_preview_with_binding(
            &source,
            MAX_LAST_PROMPT_RECOVERY_BYTES,
            binding,
            card.as_ref(),
            incomplete,
            state_dir.as_deref(),
            agent_profile.as_deref(),
        );
        let incomplete = incomplete || notices_incomplete;
        let has_card = card.is_some();
        tail.goal = goal;
        tail.messages = messages;
        tail.launch_notice = binding.map(|binding| binding.text.clone());
        tail.launch_binding = binding.cloned();
        tail.incomplete_lookup = incomplete;
        tail.state_dir = state_dir;
        tail.agent_profile = agent_profile;
        tail.restore_display_partial().ok()?;
        if validate_source_identity
            && (!source_still_matches(&source)
                || !opened_file_still_current(&source.path, tail.identity))
        {
            return None;
        }
        Some(Self {
            tail,
            last_prompt,
            awaiting_launch_binding: false,
            incomplete_lookup: incomplete,
            has_card,
        })
    }

    #[cfg(test)]
    fn open_path(
        provider: ProviderKind,
        session_id: &str,
        path: PathBuf,
        claude_fallback_delay: Duration,
    ) -> Option<Self> {
        let source = ProviderPromptSource {
            provider,
            session_id: session_id.to_string(),
            path,
        };
        let mut tracker =
            Self::open_source_with_validation(source, false, None, None, false, None, None)?;
        tracker.tail.claude_fallback_delay = claude_fallback_delay;
        Some(tracker)
    }

    pub(crate) fn has_card(&self) -> bool {
        self.has_card
    }

    pub(crate) fn is_incomplete_lookup(&self) -> bool {
        self.incomplete_lookup
    }

    pub(crate) fn has_pending_pair(&self) -> bool {
        self.tail
            .launch_binding
            .as_ref()
            .is_some_and(|b| b.paired_pending)
    }

    pub(crate) fn has_unbound_header_prompt(&self) -> bool {
        self.last_prompt
            .as_ref()
            .is_some_and(|p| row_classes::notice::is_header(&p.text))
    }

    pub(crate) fn needs_launch_binding(&self) -> bool {
        self.incomplete_lookup
            || self.has_pending_pair()
            || self.has_unbound_header_prompt()
            || (self.awaiting_launch_binding
                && fs::metadata(&self.tail.source.path)
                    .is_ok_and(|metadata| metadata.len() > self.tail.offset))
    }

    pub(crate) fn refresh(&mut self) -> ProviderLastPromptRefresh {
        let mut caught_up = false;
        for _ in 0..MAX_LAST_PROMPT_INCREMENTAL_POLLS {
            let Ok(status) = self.tail.poll_status() else {
                return ProviderLastPromptRefresh::Invalidated;
            };
            if status.invalidated {
                self.last_prompt = None;
                return ProviderLastPromptRefresh::Invalidated;
            }
            if let Some(preview) = status.preview {
                self.last_prompt = Some(preview);
            }
            caught_up = status.caught_up;
            if caught_up {
                break;
            }
        }
        if caught_up {
            ProviderLastPromptRefresh::Current(self.last_prompt.clone())
        } else {
            ProviderLastPromptRefresh::Pending
        }
    }

    pub(crate) fn last_message(&self) -> Option<LastMessage> {
        self.tail.messages.last_message.clone()
    }

    /// Validate continuity and consume at most the existing incremental budget
    /// of warm appends. Cold recovery and remaining backlogs stay asynchronous.
    pub(crate) fn cached_refresh(&mut self) -> ProviderLastPromptRefresh {
        if self.tail.disabled || self.incomplete_lookup || self.has_pending_pair() {
            return ProviderLastPromptRefresh::Invalidated;
        }
        let Ok((mut file, metadata)) = open_regular_file(&self.tail.source.path) else {
            return ProviderLastPromptRefresh::Invalidated;
        };
        let identity = file_identity(&metadata);
        let continuous = identity == self.tail.identity
            && metadata.len() >= self.tail.offset
            && continuity_matches(&mut file, self.tail.offset, &self.tail.continuity)
                .unwrap_or(false);
        if !continuous {
            return ProviderLastPromptRefresh::Invalidated;
        }
        if metadata.len() > self.tail.offset {
            return self.refresh();
        }
        ProviderLastPromptRefresh::Current(self.last_prompt.clone())
    }
}

fn provider_event(prompt: ParsedPrompt) -> ProviderPromptEvent {
    ProviderPromptEvent {
        id: format!("pp-{}", Uuid::new_v4().simple()),
        prompt: prompt.prompt,
        submitted_at: prompt
            .submitted_at
            .unwrap_or_else(|| jiff::Timestamp::now().to_string()),
        truncated: prompt.truncated,
    }
}

fn parse_codex_prompt(line: &str) -> Option<ParsedPrompt> {
    let value: Value = serde_json::from_str(line).ok()?;
    parse_codex_prompt_value(&value)
}

fn parse_codex_prompt_value(value: &Value) -> Option<ParsedPrompt> {
    match value.get("type").and_then(Value::as_str) {
        Some("event_msg") => {
            let payload = value.get("payload")?;
            if payload.get("type").and_then(Value::as_str) != Some("user_message") {
                return None;
            }
            let text = payload.get("message").and_then(Value::as_str)?;
            if !row_classes::human_text("codex", text) {
                return None;
            }
            let mut prompt = bounded_prompt(text)?;
            prompt.submitted_at = provider_timestamp(value);
            Some(prompt)
        }
        Some("response_item") => parse_codex_response_item_prompt(value),
        _ => None,
    }
}

fn parse_codex_response_item_prompt(value: &Value) -> Option<ParsedPrompt> {
    let payload = value.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("message")
        || payload.get("role").and_then(Value::as_str) != Some("user")
    {
        return None;
    }
    let metadata = payload.get("internal_chat_message_metadata_passthrough")?;
    let kinds = metadata.get("content_item_kinds")?.as_array()?;
    if !kinds.iter().any(|kind| kind.as_str() == Some("user.text")) {
        return None;
    }
    let content = payload.get("content")?.as_array()?;
    let text = content
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("input_text"))
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if !row_classes::human_text("codex", &text) {
        return None;
    }
    let mut prompt = bounded_prompt(&text)?;
    prompt.has_images = content
        .iter()
        .any(|item| item.get("type").and_then(Value::as_str) == Some("input_image"));
    prompt.submitted_at = provider_timestamp(value);
    prompt.turn_id = metadata
        .get("turn_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(prompt)
}

fn parse_claude_last_prompt(line: &str, session_id: &str) -> Option<ParsedPrompt> {
    parse_claude_last_prompt_value(&serde_json::from_str(line).ok()?, session_id)
}

fn parse_claude_last_prompt_value(value: &Value, session_id: &str) -> Option<ParsedPrompt> {
    if value.get("type").and_then(Value::as_str) != Some("last-prompt")
        || !claude_session_matches(value, session_id)
    {
        return None;
    }
    let text = value.get("lastPrompt").and_then(Value::as_str)?;
    if !row_classes::human_text("claude", text) {
        return None;
    }
    let mut prompt = bounded_prompt(text)?;
    prompt.submitted_at = provider_timestamp(value);
    prompt.turn_id = value
        .get("leafUuid")
        .or_else(|| value.get("leaf_uuid"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(prompt)
}

fn parse_claude_user_prompt(line: &str, session_id: &str) -> Option<ParsedPrompt> {
    parse_claude_user_prompt_value(&serde_json::from_str(line).ok()?, session_id)
}

fn parse_claude_user_prompt_value(value: &Value, session_id: &str) -> Option<ParsedPrompt> {
    if !claude_session_matches(value, session_id) {
        return None;
    }
    let text = claude_user_message_text(value)?;
    if !row_classes::human_user_text("claude", &text) {
        return None;
    }
    let mut prompt = bounded_prompt(&text)?;
    prompt.submitted_at = provider_timestamp(value);
    prompt.turn_id = value
        .get("uuid")
        .or_else(|| value.get("messageUuid"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(prompt)
}

pub(crate) fn claude_user_message_text(value: &Value) -> Option<String> {
    if value.get("type").and_then(Value::as_str) != Some("user")
        || value.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || value.get("isMeta").and_then(Value::as_bool) == Some(true)
        || value.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
        || value
            .get("isVisibleInTranscriptOnly")
            .and_then(Value::as_bool)
            == Some(true)
        || value.get("promptSource").and_then(Value::as_str) == Some("system")
    {
        return None;
    }
    let message = value.get("message")?;
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let content = message.get("content")?;
    let text = if let Some(text) = content.as_str() {
        text.to_string()
    } else {
        content
            .as_array()?
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    (!text.trim().is_empty()).then_some(text)
}

/// Parse one provider transcript record using the same human-prompt semantics
/// as the live last-prompt projection. History callers use this for bounded
/// first-prompt discovery instead of treating every generic `user` role as a
/// prompt the operator submitted.
pub(crate) fn parse_history_user_prompt(
    provider: &str,
    session_id: &str,
    line: &str,
) -> Option<LastPrompt> {
    let parsed = match provider {
        "codex" => parse_codex_prompt(line),
        "claude" => parse_claude_history_prompt(line, session_id),
        _ => None,
    }?;
    Some(LastPrompt {
        text: parsed.prompt,
        submitted_at: parsed.submitted_at,
        truncated: parsed.truncated,
    })
}

/// History shows what the user wrote: a prompt typed at the input box, or one
/// queued while a turn was running. It hides the mailbox reminder this crate
/// injects as typed input, and the slash-command, local-command, and interrupt
/// markers Claude Code records as `user` rows.
fn parse_claude_history_prompt(line: &str, session_id: &str) -> Option<ParsedPrompt> {
    let value = serde_json::from_str::<Value>(line).ok()?;
    let prompt = parse_claude_user_prompt_value(&value, session_id).or_else(|| {
        let text = claude_queued_prompt_text(&value)?;
        if !claude_session_matches(&value, session_id) || !row_classes::human_text("claude", &text)
        {
            return None;
        }
        let mut prompt = bounded_prompt(&text)?;
        prompt.submitted_at = provider_timestamp(&value);
        Some(prompt)
    })?;
    if let Some(command) = claude_slash_command_text(&prompt.prompt) {
        return Some(ParsedPrompt {
            prompt: command,
            ..prompt
        });
    }
    let head = prompt.prompt.trim_start();
    (!crate::coordination::is_mailbox_reminder_prompt(&prompt.prompt)
        && !head.starts_with(CLAUDE_INTERRUPT_MARKER_PREFIX)
        && !is_machine_prompt(head))
    .then_some(prompt)
}

/// The slash command a Claude `user` row records as command markup
/// (`<command-name>/goal</command-name>…<command-args>x</command-args>`),
/// rendered as the user typed it: `/goal x`.
pub(crate) fn claude_slash_command_text(text: &str) -> Option<String> {
    let mut rest = text;
    let mut name = None;
    let mut args = None;
    let mut message_seen = false;
    if !rest.starts_with("<command-") {
        return None;
    }
    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        if rest.is_empty() {
            break;
        }
        if let Some(body) = rest.strip_prefix("<command-name>") {
            if name.is_some() {
                return None;
            }
            let (value, tail) = body.split_once("</command-name>")?;
            name = Some(value);
            rest = tail;
        } else if let Some(body) = rest.strip_prefix("<command-message>") {
            if message_seen {
                return None;
            }
            let (_, tail) = body.split_once("</command-message>")?;
            message_seen = true;
            rest = tail;
        } else {
            let body = rest.strip_prefix("<command-args>")?;
            if args.is_some() {
                return None;
            }
            let (value, tail) = body.split_once("</command-args>")?;
            args = Some(value);
            rest = tail;
        }
    }
    let name = name.filter(|name| name.starts_with('/') && !name.contains(char::is_whitespace))?;
    Some(match args.filter(|args| !args.is_empty()) {
        Some(args) => format!("{name} {args}"),
        None => name.to_owned(),
    })
}

/// Input typed while a Claude turn is running. Claude Code logs it as a
/// `queue-operation` enqueue, not as a `user` record; the turn later takes it
/// as a `user` record or absorbs it as a `queued_command` attachment. Both queue
/// forms prove acceptance and share the history reader for attachment text.
fn claude_enqueued_text<'a>(value: &'a Value, session_id: &str) -> Option<Cow<'a, str>> {
    if !claude_session_matches(value, session_id) {
        return None;
    }
    let text = if value.get("type").and_then(Value::as_str) == Some("queue-operation")
        && value.get("operation").and_then(Value::as_str) == Some("enqueue")
    {
        Cow::Borrowed(value.get("content")?.as_str()?)
    } else {
        claude_queued_prompt_text(value)?
    };
    (!text.trim().is_empty() && row_classes::human_text("claude", &text)).then_some(text)
}

fn parse_claude_enqueued_prompt_value(value: &Value, session_id: &str) -> Option<ParsedPrompt> {
    let text = claude_enqueued_text(value, session_id)?;
    let mut prompt = bounded_prompt(&text)?;
    prompt.submitted_at = provider_timestamp(value);
    Some(prompt)
}

/// The prompt of a `queued_command` attachment the user sent while a Claude turn
/// was running: a string or a list of content blocks.
/// Task notifications, peer messages, auto-continuations, and meta injections
/// share that shape and are rejected.
pub(crate) fn claude_queued_prompt_value(value: &Value) -> Option<&Value> {
    if value.get("type").and_then(Value::as_str) != Some("attachment")
        || value.get("isSidechain").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let attachment = value.get("attachment")?;
    if attachment.get("type").and_then(Value::as_str) != Some("queued_command")
        || !matches!(
            attachment.get("commandMode").and_then(Value::as_str),
            None | Some("prompt")
        )
        || attachment.get("isMeta").and_then(Value::as_bool) == Some(true)
        || !matches!(
            attachment.pointer("/origin/kind").and_then(Value::as_str),
            None | Some("human")
        )
    {
        return None;
    }
    attachment.get("prompt")
}

/// The content blocks of a list-form queued prompt, which carry its images.
pub(crate) fn claude_queued_prompt_blocks(value: &Value) -> Option<&Value> {
    claude_queued_prompt_value(value).filter(|prompt| prompt.is_array())
}

/// Text of a prompt the user sent while a Claude turn was running. A list-form
/// prompt yields its text blocks joined, as `claude_user_message_text` does for
/// user rows.
pub(crate) fn claude_queued_prompt_text(value: &Value) -> Option<Cow<'_, str>> {
    let prompt = claude_queued_prompt_value(value)?;
    let prompt = match prompt.as_str() {
        Some(text) => Cow::Borrowed(text),
        None => {
            let text = prompt
                .as_array()?
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .filter(|text| !text.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if text.trim().is_empty() {
                return None;
            }
            Cow::Owned(text)
        }
    };
    (!is_machine_prompt(&prompt)).then_some(prompt)
}

fn provider_timestamp(value: &Value) -> Option<String> {
    value
        .get("timestamp")
        .or_else(|| value.get("submitted_at"))
        .and_then(Value::as_str)
        .filter(|timestamp| !timestamp.trim().is_empty())
        .and_then(|timestamp| timestamp.parse::<jiff::Timestamp>().ok())
        .map(|timestamp| timestamp.to_string())
}

fn claude_session_matches(value: &Value, session_id: &str) -> bool {
    value
        .get("sessionId")
        .or_else(|| value.get("session_id"))
        .and_then(Value::as_str)
        == Some(session_id)
}

/// Whether a Claude transcript `user` record is a prompt the human actually
/// submitted, as opposed to a tool result, an interrupt, a slash-command echo,
/// or a system injection. Claude Code tags genuine input with an explicit
/// `promptSource`; only these values denote human input. Records without the tag
/// (older transcripts, tool traffic) return `false` so callers fall back to the
/// historical heuristics rather than trusting an ambiguous line.
pub(crate) fn claude_prompt_is_human_submitted(value: &Value) -> bool {
    matches!(
        value.get("promptSource").and_then(Value::as_str),
        Some("typed" | "queued" | "suggestion_accepted")
    )
}

fn bounded_prompt(prompt: &str) -> Option<ParsedPrompt> {
    if prompt.trim().is_empty() {
        return None;
    }
    if prompt.len() <= MAX_PROVIDER_PROMPT_BYTES {
        return Some(ParsedPrompt {
            has_images: false,
            prompt: prompt.to_string(),
            truncated: false,
            submitted_at: None,
            turn_id: None,
        });
    }
    let mut end = MAX_PROVIDER_PROMPT_BYTES;
    while !prompt.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    Some(ParsedPrompt {
        has_images: false,
        prompt: prompt[..end].to_string(),
        truncated: true,
        submitted_at: None,
        turn_id: None,
    })
}

/// Extract the most recent user prompt from a raw transcript byte window.
///
/// Invalid, foreign-session, or partial lines — including a torn leading line
/// when the window starts mid-file — are skipped.
///
/// For Claude the last matching line does *not* simply win. Claude Code re-emits
/// a canonical `last-prompt` marker near EOF whose text can lag a turn behind (it
/// freezes on the first prompt in some sessions), so a positionally-later marker
/// would mask a newer prompt the user actually typed. When any record is tagged
/// as human-submitted (`promptSource: typed`/`queued`/…), the most recent such
/// prompt wins. Only when no tagged prompt is present — older transcripts, or
/// autonomous sessions whose lone prompt scrolled out of the window — do we fall
/// back to the historical "last matching line (marker or user record) wins"
/// behavior, so no session regresses.
#[cfg(test)]
fn extract_last_prompt(
    buffer: &[u8],
    provider: ProviderKind,
    session_id: &str,
) -> Option<ParsedPrompt> {
    extract_preview(buffer, provider, session_id, true, None).0
}

fn extract_preview(
    buffer: &[u8],
    provider: ProviderKind,
    session_id: &str,
    starts_at_beginning: bool,
    card: Option<&crate::conversation::clear_card::Receipt>,
) -> (Option<ParsedPrompt>, GoalPreviewState, PreviewMessages) {
    let mut goal = GoalPreviewState {
        unknown_baseline: !starts_at_beginning,
        ..Default::default()
    };
    let mut fallback: Option<ParsedPrompt> = None;
    // The card is the first prompt, so it can only be recognized from the file start.
    let mut messages = PreviewMessages::with_card(card.filter(|_| starts_at_beginning));
    for raw_line in buffer.split_inclusive(|&byte| byte == b'\n') {
        let raw_bytes = raw_line.len();
        let complete = raw_line.last() == Some(&b'\n');
        let raw_line = raw_line.strip_suffix(b"\n").unwrap_or(raw_line);
        let raw_line = match raw_line.last() {
            Some(b'\r') => &raw_line[..raw_line.len() - 1],
            _ => raw_line,
        };
        let Some(compacted) = compact_display_line(raw_line) else {
            messages.skipped_record(raw_bytes);
            continue;
        };
        let Ok(line) = std::str::from_utf8(&compacted) else {
            continue;
        };
        if line.is_empty() {
            messages.skipped_record(raw_bytes);
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            if complete {
                messages.skipped_record(raw_bytes);
            }
            continue;
        };
        let prompt = messages.observe(
            &value,
            provider,
            session_id,
            raw_bytes,
            complete,
            compacted.len(),
        );
        if let Some(prompt) = prompt.or_else(|| {
            (provider == ProviderKind::Codex && compacted.len() <= MAX_PROVIDER_LINE_BYTES)
                .then(|| goal.observe(&value, session_id))
                .flatten()
        }) {
            fallback = Some(prompt);
        }
    }
    (fallback, goal, messages)
}

/// Read up to `max_bytes` from the tail of a regular transcript file.
fn read_tail_window_with_start(path: &Path, max_bytes: usize) -> io::Result<(Vec<u8>, u64)> {
    let (mut file, metadata) = open_regular_file(path)?;
    let start = metadata.len().saturating_sub(max_bytes as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = Vec::new();
    file.take(max_bytes as u64).read_to_end(&mut buffer)?;
    Ok((buffer, start))
}

/// Read the bounded primary Claude transcript. Never trust a hook's
/// transcript_path or scan unrelated sessions.
fn claude_tail(record: &SessionRecord) -> Option<(Vec<u8>, u64, String)> {
    let source = resolve_provider_prompt_source(record)?;
    if source.provider != ProviderKind::Claude || !source_still_matches(&source) {
        return None;
    }
    let (buffer, start) =
        read_tail_window_with_start(&source.path, MAX_PROVIDER_READ_BYTES).ok()?;
    if !source_still_matches(&source) {
        return None;
    }
    Some((buffer, start, source.session_id))
}

pub(crate) fn latest_claude_model(record: &SessionRecord) -> Option<Option<String>> {
    let (buffer, start, session) = claude_tail(record)?;
    latest_claude_model_from_tail(&buffer, start != 0, &session)
}

/// Claude Code 2.1.354 records a denial with feedback as an error result
/// even though the call emits no result hook. Only return projected ids.
pub(crate) fn claude_error_results(record: &SessionRecord, turn: &str) -> Option<Vec<String>> {
    let (bytes, start, session) = claude_tail(record)?;
    let runtime = &record.runtime.as_ref()?.launch_id;
    let project = |field: &str, id: &str| {
        crate::activity::projected_provider_identifier(runtime, AgentKind::Claude, field, id).ok()
    };
    let mut calls = Vec::new();
    for line in bytes
        .split_inclusive(|b| *b == b'\n')
        .skip(usize::from(start != 0))
    {
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if !line.ends_with(b"\n")
            || row["type"] != "user"
            || row["sessionId"] != session
            || row["isSidechain"] != false
            || row["message"]["role"] != "user"
            || row["promptId"]
                .as_str()
                .and_then(|id| project("turn", id))
                .as_deref()
                != Some(turn)
        {
            continue;
        }
        if let Some(parts) = row["message"]["content"].as_array() {
            for part in parts {
                if part["type"] == "tool_result"
                    && part["is_error"] == true
                    && let Some(id) = part["tool_use_id"]
                        .as_str()
                        .and_then(|id| project("tool-call", id))
                {
                    calls.push(id);
                }
            }
        }
    }
    Some(calls)
}

fn latest_claude_model_from_tail(
    buffer: &[u8],
    partial_first_line: bool,
    session_id: &str,
) -> Option<Option<String>> {
    let complete = if partial_first_line {
        &buffer[buffer.iter().position(|byte| *byte == b'\n')? + 1..]
    } else {
        buffer
    };
    complete
        .rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|row| {
            row.get("type").and_then(Value::as_str) == Some("assistant")
                && row.get("sessionId").and_then(Value::as_str) == Some(session_id)
                && row.get("isSidechain").and_then(Value::as_bool) != Some(true)
        })
        .map(|row| {
            row.pointer("/message/model")
                .and_then(Value::as_str)
                .and_then(crate::session_model::model_label)
        })
}

/// Read only the last bounded Codex rollout window for the latest `turn_context`
/// model and effort. Returns `None` when the rollout is unavailable or holds no
/// turn context in that window.
pub(crate) fn latest_codex_turn_settings(
    record: &SessionRecord,
) -> Option<(Option<String>, Option<String>)> {
    let source = resolve_provider_prompt_source(record)?;
    if source.provider != ProviderKind::Codex || !source_still_matches(&source) {
        return None;
    }
    let (buffer, start) =
        read_tail_window_with_start(&source.path, MAX_PROVIDER_READ_BYTES).ok()?;
    if !source_still_matches(&source) {
        return None;
    }
    latest_codex_turn_settings_from_tail(&buffer, start != 0)
}

fn latest_codex_turn_settings_from_tail(
    buffer: &[u8],
    partial_first_line: bool,
) -> Option<(Option<String>, Option<String>)> {
    let complete = if partial_first_line {
        &buffer[buffer.iter().position(|byte| *byte == b'\n')? + 1..]
    } else {
        buffer
    };
    complete
        .rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|row| row.get("type").and_then(Value::as_str) == Some("turn_context"))
        .map(|row| {
            let text = |pointer: &str| row.pointer(pointer).and_then(Value::as_str);
            (
                text("/payload/model").and_then(crate::session_model::model_label),
                text("/payload/effort").and_then(crate::session_model::effort_label),
            )
        })
}

/// Scan the bounded provider-prompt history for an exact prompt submitted
/// strictly after a durable notification attempt boundary.
///
/// `None` keeps an uncertain attempt parked when the source changed, a matching
/// prompt has no reliable timestamp, or the bounded window cannot prove that it
/// reaches the attempt boundary. This avoids turning incomplete observation
/// into either a duplicate delivery or a false acknowledgement.
pub fn prompt_observed_after(
    source: &ProviderPromptSource,
    expected_prompt: &str,
    attempted_at: &jiff::Timestamp,
) -> Option<bool> {
    if !source_still_matches(source) {
        return None;
    }
    let (buffer, start) =
        read_tail_window_with_start(&source.path, MAX_LAST_PROMPT_RECOVERY_BYTES).ok()?;
    if !source_still_matches(source) {
        return None;
    }

    let mut window_reaches_attempt = start == 0;
    let mut ambiguous_exact_match = false;
    for raw_line in buffer.split(|&byte| byte == b'\n') {
        let raw_line = match raw_line.last() {
            Some(b'\r') => &raw_line[..raw_line.len() - 1],
            _ => raw_line,
        };
        let Ok(line) = std::str::from_utf8(raw_line) else {
            continue;
        };
        let parsed = match source.provider {
            ProviderKind::Codex => parse_codex_prompt(line),
            // Input typed into a busy turn is enqueued, not yet a `user` record.
            ProviderKind::Claude => serde_json::from_str::<Value>(line).ok().and_then(|value| {
                parse_claude_user_prompt_value(&value, &source.session_id)
                    .or_else(|| parse_claude_enqueued_prompt_value(&value, &source.session_id))
            }),
        };
        let Some(parsed) = parsed else {
            continue;
        };
        let submitted_at = parsed
            .submitted_at
            .as_deref()
            .and_then(|value| value.parse::<jiff::Timestamp>().ok());
        if submitted_at
            .as_ref()
            .is_some_and(|submitted_at| submitted_at <= attempted_at)
        {
            window_reaches_attempt = true;
        }
        if parsed.prompt != expected_prompt {
            continue;
        }
        match submitted_at {
            Some(submitted_at) if submitted_at > *attempted_at => return Some(true),
            Some(_) => {}
            None => ambiguous_exact_match = true,
        }
    }
    if ambiguous_exact_match || !window_reaches_attempt {
        None
    } else {
        Some(false)
    }
}

/// Resolve the most recent user prompt for a discovered transcript source by
/// reading a bounded tail window. The prompt text is returned to the caller and
/// never persisted by the daemon.
pub(crate) fn read_last_prompt(
    source: &ProviderPromptSource,
    max_bytes: usize,
) -> Option<LastPrompt> {
    read_preview(source, max_bytes).0
}

#[cfg(test)]
pub(crate) fn read_last_prompt_skipping_launch(
    source: &ProviderPromptSource,
    max_bytes: usize,
    binding: &crate::notice::launch::BoundRow,
) -> Option<LastPrompt> {
    let (mut buffer, start) = read_tail_window_with_start(&source.path, max_bytes).ok()?;
    mask_bound_launch(&mut buffer, start, binding);
    extract_preview(
        &buffer,
        source.provider,
        &source.session_id,
        start == 0,
        None,
    )
    .0
    .map(LastPrompt::from)
}

fn mask_bound_launch(buffer: &mut [u8], start: u64, binding: &crate::notice::launch::BoundRow) {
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

fn mask_incomplete_headers(buffer: &mut [u8]) {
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

fn mask_bound_notices(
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

fn read_preview(
    source: &ProviderPromptSource,
    max_bytes: usize,
) -> (Option<LastPrompt>, GoalPreviewState, PreviewMessages) {
    let (prompt, goal, messages, _) =
        read_preview_with_binding(source, max_bytes, None, None, false, None, None);
    (prompt, goal, messages)
}

fn read_preview_with_binding(
    source: &ProviderPromptSource,
    max_bytes: usize,
    binding: Option<&crate::notice::launch::BoundRow>,
    card: Option<&crate::conversation::clear_card::Receipt>,
    incomplete: bool,
    state_dir: Option<&Path>,
    agent_profile: Option<&str>,
) -> (Option<LastPrompt>, GoalPreviewState, PreviewMessages, bool) {
    let Ok((mut buffer, start)) = read_tail_window_with_start(&source.path, max_bytes) else {
        return (
            None,
            GoalPreviewState {
                unknown_baseline: true,
                ..Default::default()
            },
            PreviewMessages::default(),
            incomplete,
        );
    };
    if let Some(binding) = binding {
        mask_bound_launch(&mut buffer, start, binding);
    }
    let mut notices_incomplete = false;
    if let Some(state) = state_dir
        && let Ok((session, notices)) =
            crate::provider_history::history_images::native_notices::Bindings::load_for_source(
                state,
                source.provider.as_str(),
                &source.session_id,
                agent_profile,
                &source.path,
                Instant::now() + Duration::from_secs(2),
            )
    {
        notices_incomplete = notices.incomplete();
        mask_bound_notices(&mut buffer, start, &session, &notices);
        if let Some(launch) = notices.launch_binding() {
            mask_bound_launch(&mut buffer, start, launch);
        }
    }
    if incomplete || notices_incomplete {
        mask_incomplete_headers(&mut buffer);
    }
    let (parsed, goal, messages) = extract_preview(
        &buffer,
        source.provider,
        &source.session_id,
        start == 0,
        card,
    );
    (
        parsed.map(LastPrompt::from),
        goal,
        messages,
        notices_incomplete,
    )
}

/// Codex surrounds an actual image with separate header/closing text items.
/// After joining input_text those become adjacent lines. Remove only that
/// paired scaffold for the card; submission events keep their original text.
pub(crate) fn image_preview_text(prompt: &str) -> String {
    let mut lines = prompt.lines().peekable();
    let mut text = Vec::new();
    while let Some(line) = lines.next() {
        let header = line
            .trim()
            .strip_prefix("<image name=[Image #")
            .and_then(|rest| rest.split_once("] path=\""))
            .is_some_and(|(number, path)| {
                !number.is_empty()
                    && number.bytes().all(|byte| byte.is_ascii_digit())
                    && path.ends_with("\">")
            });
        if header && lines.peek().is_some_and(|next| next.trim() == "</image>") {
            lines.next();
        } else {
            text.push(line);
        }
    }
    text.join("\n")
}

impl From<ParsedPrompt> for LastPrompt {
    fn from(parsed: ParsedPrompt) -> Self {
        Self {
            text: preview::clean_text(if parsed.has_images {
                image_preview_text(&parsed.prompt)
            } else {
                parsed.prompt
            }),
            submitted_at: parsed.submitted_at,
            truncated: parsed.truncated,
        }
    }
}

fn resolve_provider_prompt_source(record: &SessionRecord) -> Option<ProviderPromptSource> {
    let root = history_root_for_record(record)?;
    let (codex, claude) = if record.agent == "codex" {
        (Some(root.as_path()), None)
    } else {
        (None, Some(root.as_path()))
    };
    resolve_provider_prompt_source_from_roots(record, codex, claude)
}

pub(crate) fn history_root_for_record(record: &SessionRecord) -> Option<PathBuf> {
    match AgentKind::from_name(&record.agent)? {
        AgentKind::Codex => crate::session_provider_config_dir(record)
            .map(|dir| dir.join("sessions"))
            .or_else(codex_sessions_root),
        AgentKind::Claude => claude_projects_root_for_record(record, claude_projects_root()),
        AgentKind::Agy | AgentKind::Dsh => None,
    }
}

fn claude_projects_root_for_record(
    record: &SessionRecord,
    fallback: Option<PathBuf>,
) -> Option<PathBuf> {
    session_effective_provider_config_dir(record)
        .map(|config_dir| config_dir.join("projects"))
        .or(fallback)
}

fn resolve_provider_prompt_source_from_roots(
    record: &SessionRecord,
    codex_root: Option<&Path>,
    claude_root: Option<&Path>,
) -> Option<ProviderPromptSource> {
    let agent = AgentKind::from_name(&record.agent)?;
    let resume = record.provider_resume.as_ref()?;
    if resume.provider != agent.as_str() || resume.session_id.trim().is_empty() {
        return None;
    }
    let (provider, path) = match agent {
        AgentKind::Codex => (
            ProviderKind::Codex,
            resolve_provider_transcript_path_from_roots(
                AgentKind::Codex,
                &resume.session_id,
                codex_root,
                claude_root,
            )?,
        ),
        AgentKind::Claude => (
            ProviderKind::Claude,
            claude_source::resolve(claude_root?, &resume.session_id)?,
        ),
        AgentKind::Agy | AgentKind::Dsh => return None,
    };
    Some(ProviderPromptSource {
        provider,
        session_id: resume.session_id.clone(),
        path,
    })
}

fn open_regular_file(path: &Path) -> io::Result<(File, fs::Metadata)> {
    let path_metadata = fs::symlink_metadata(path)?;
    if !path_metadata.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "provider transcript is not a regular file",
        ));
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if file_identity(&path_metadata) != file_identity(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "provider transcript changed while opening",
        ));
    }
    Ok((file, metadata))
}

fn opened_file_still_current(path: &Path, identity: FileIdentity) -> bool {
    fs::symlink_metadata(path)
        .ok()
        .filter(|metadata| metadata.file_type().is_file())
        .is_some_and(|metadata| file_identity(&metadata) == identity)
}

fn read_continuity(file: &mut File, offset: u64) -> io::Result<Vec<u8>> {
    let length = offset.min(PROVIDER_CONTINUITY_BYTES as u64) as usize;
    if length == 0 {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(offset - length as u64))?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn continuity_matches(file: &mut File, offset: u64, expected: &[u8]) -> io::Result<bool> {
    if expected.is_empty() {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(offset - expected.len() as u64))?;
    let mut actual = vec![0; expected.len()];
    file.read_exact(&mut actual)?;
    Ok(actual == expected)
}

fn update_continuity(continuity: &mut Vec<u8>, appended: &[u8]) {
    if appended.len() >= PROVIDER_CONTINUITY_BYTES {
        continuity.clear();
        continuity.extend_from_slice(&appended[appended.len() - PROVIDER_CONTINUITY_BYTES..]);
        return;
    }
    let overflow = continuity
        .len()
        .saturating_add(appended.len())
        .saturating_sub(PROVIDER_CONTINUITY_BYTES);
    if overflow > 0 {
        continuity.drain(..overflow);
    }
    continuity.extend_from_slice(appended);
}

fn source_still_matches(source: &ProviderPromptSource) -> bool {
    match source.provider {
        ProviderKind::Codex => read_codex_resumable_session_meta(&source.path)
            .is_some_and(|metadata| metadata.session_id == source.session_id),
        ProviderKind::Claude => read_claude_session_cwd(&source.path, &source.session_id).is_some(),
    }
}

#[cfg(unix)]
fn file_identity(metadata: &fs::Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt;
    FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    }
}

#[cfg(not(unix))]
fn file_identity(metadata: &fs::Metadata) -> FileIdentity {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos() as u64);
    FileIdentity {
        device: metadata.len(),
        inode: modified,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs::OpenOptions;
    use std::io::Write;

    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::{assert_eq, assert_ne};
    use serde_json::json;

    use super::*;
    use crate::{ProviderResume, SESSION_DOCUMENT_VERSION};

    #[test]
    fn codex_parser_accepts_only_user_messages() {
        let submitted = r#"{"timestamp":"2099-01-01T00:00:00Z","type":"event_msg","payload":{"type":"user_message","message":"edited prompt","images":[],"local_images":[],"text_elements":[]}}"#;
        let submitted_response_item = r#"{"timestamp":"2099-01-01T00:00:00Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"modern prompt"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-1","content_item_kinds":["user.text"]}}}"#;
        let agent_output = r#"{"timestamp":"2099-01-01T00:00:01Z","type":"event_msg","payload":{"type":"agent_message","message":"assistant output"}}"#;
        let injected_user = r#"{"timestamp":"2099-01-01T00:00:02Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"system-injected context"}]}}"#;
        let instructions = r#"{"timestamp":"2099-01-01T00:00:03Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"AGENTS instructions"}],"internal_chat_message_metadata_passthrough":{"turn_id":"turn-1","content_item_kinds":["agents_md.instructions","environments.environment_context"]}}}"#;

        assert_eq!(
            parse_codex_prompt(submitted).map(|prompt| prompt.prompt),
            Some("edited prompt".to_string())
        );
        assert_eq!(
            parse_codex_prompt(submitted_response_item).map(|prompt| prompt.prompt),
            Some("modern prompt".to_string())
        );
        assert_eq!(parse_codex_prompt(agent_output), None);
        assert_eq!(parse_codex_prompt(injected_user), None);
        assert_eq!(parse_codex_prompt(instructions), None);
    }

    #[test]
    fn claude_parser_prefers_last_prompt_and_filters_non_user_sources() {
        let last_prompt = r#"{"type":"last-prompt","sessionId":"claude-id","lastPrompt":"final edited prompt","leafUuid":"leaf"}"#;
        let typed = r#"{"type":"user","sessionId":"claude-id","isSidechain":false,"isMeta":false,"promptSource":"typed","message":{"role":"user","content":"typed prompt"}}"#;
        let sidechain = r#"{"type":"user","sessionId":"claude-id","isSidechain":true,"message":{"role":"user","content":"sidechain prompt"}}"#;
        let meta = r#"{"type":"user","sessionId":"claude-id","isMeta":true,"message":{"role":"user","content":"meta prompt"}}"#;
        let system = r#"{"type":"user","sessionId":"claude-id","promptSource":"system","message":{"role":"user","content":"system prompt"}}"#;
        let compact_summary = r#"{"type":"user","sessionId":"claude-id","isCompactSummary":true,"message":{"role":"user","content":"compact summary"}}"#;
        let transcript_only = r#"{"type":"user","sessionId":"claude-id","isVisibleInTranscriptOnly":true,"message":{"role":"user","content":"transcript-only context"}}"#;
        let tool_result = r#"{"type":"user","sessionId":"claude-id","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tool","content":"tool output"}]}}"#;

        assert_eq!(
            parse_claude_last_prompt(last_prompt, "claude-id").map(|prompt| prompt.prompt),
            Some("final edited prompt".to_string())
        );
        assert_eq!(
            parse_claude_user_prompt(typed, "claude-id").map(|prompt| prompt.prompt),
            Some("typed prompt".to_string())
        );
        assert_eq!(parse_claude_user_prompt(sidechain, "claude-id"), None);
        assert_eq!(parse_claude_user_prompt(meta, "claude-id"), None);
        assert_eq!(parse_claude_user_prompt(system, "claude-id"), None);
        assert_eq!(parse_claude_user_prompt(compact_summary, "claude-id"), None);
        assert_eq!(parse_claude_user_prompt(transcript_only, "claude-id"), None);
        assert_eq!(parse_claude_user_prompt(tool_result, "claude-id"), None);
        assert_eq!(parse_claude_last_prompt(last_prompt, "other-id"), None);
    }

    #[test]
    fn prompt_cap_truncates_at_utf8_boundary() {
        let prompt = format!("{}é", "a".repeat(MAX_PROVIDER_PROMPT_BYTES - 1));
        let parsed = bounded_prompt(&prompt).expect("prompt");
        assert!(parsed.truncated);
        assert_eq!(parsed.prompt.len(), MAX_PROVIDER_PROMPT_BYTES - 1);
        assert!(parsed.prompt.is_char_boundary(parsed.prompt.len()));
    }

    #[test]
    fn tail_starts_at_eof_and_handles_partial_and_repeated_prompts() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        fs::write(&transcript, codex_line("old prompt")).expect("baseline");
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tail");
        assert_eq!(tail.poll().expect("baseline poll"), Vec::new());

        let line = codex_line("same prompt");
        let split = line.len() / 2;
        append(&transcript, &line.as_bytes()[..split]);
        assert_eq!(tail.poll().expect("partial poll"), Vec::new());
        append(&transcript, &line.as_bytes()[split..]);
        append(&transcript, line.as_bytes());

        let events = tail.poll().expect("events");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].prompt, "same prompt");
        assert_eq!(events[1].prompt, "same prompt");
        assert_ne!(events[0].id, events[1].id);
    }

    fn image_prompt_line() -> String {
        format!(
            "{}\n",
            json!({
                "type": "response_item", "timestamp": "2099-01-01T00:00:01Z",
                "payload": { "type": "message", "role": "user",
                    "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["user.text", "user.image"]},
                    "content": [
                        {"type": "input_text", "text": "Before image"},
                        {"type": "input_image", "image_url": format!("data:image/png;base64,{}", "A".repeat(600_000))},
                        {"type": "input_text", "text": "After image"}
                    ]
                }
            })
        )
    }

    fn goal_line(objective: &str, status: &str, created_at: u64) -> String {
        format!(
            "{}\n",
            json!({"type": "event_msg", "timestamp": "2099-01-01T00:00:02Z",
                "payload": {"type": "thread_goal_updated", "threadId": "codex-id",
                    "goal": {"threadId": "codex-id", "objective": objective, "status": status,
                        "createdAt": created_at, "updatedAt": 99, "tokensUsed": 100}}
            })
        )
    }

    fn current_preview(tracker: &mut ProviderLastPromptTracker) -> Option<LastPrompt> {
        for _ in 0..32 {
            if let ProviderLastPromptRefresh::Current(prompt) = tracker.refresh() {
                return prompt;
            }
        }
        panic!("tracker did not catch up");
    }

    #[test]
    fn preview_large_image_keeps_text_in_live_and_cold_reads() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        fs::write(&path, codex_line("old prompt")).unwrap();
        let mut tracker = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        let initial_offset = tail.offset;
        let image = image_prompt_line();
        append(&path, &image.as_bytes()[..300_000]);
        assert!(tail.poll().unwrap().is_empty());
        assert_eq!(tail.offset - initial_offset, MAX_PROVIDER_READ_BYTES as u64);
        assert!(tail.partial.len() <= MAX_PROVIDER_LINE_BYTES);
        assert_eq!(current_preview(&mut tracker).unwrap().text, "old prompt");
        append(&path, &image.as_bytes()[300_000..]);
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "Before image\nAfter image"
        );
        let mut recovered = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(
            current_preview(&mut recovered),
            current_preview(&mut tracker)
        );
        append(&path, codex_line("next prompt").as_bytes());
        assert_eq!(current_preview(&mut tracker).unwrap().text, "next prompt");
    }

    #[test]
    fn preview_goal_changes_compete_with_prompts_without_submission_events() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        fs::write(&path, codex_line("old prompt")).unwrap();
        let mut tracker = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        append(
            &path,
            goal_line("Verify the screen", "active", 1).as_bytes(),
        );
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "Goal: Verify the screen"
        );
        assert!(
            tail.poll().unwrap().is_empty(),
            "a Goal is not a submitted terminal prompt"
        );
        append(&path, codex_line("newer user message").as_bytes());
        append(
            &path,
            goal_line("Verify the screen", "active", 1).as_bytes(),
        );
        append(
            &path,
            goal_line("Verify the screen", "complete", 1).as_bytes(),
        );
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "newer user message"
        );
        let mut recovered = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        append(
            &path,
            goal_line("Verify the screen", "active", 1).as_bytes(),
        );
        assert_eq!(
            current_preview(&mut recovered).unwrap().text,
            "newer user message"
        );
        append(
            &path,
            goal_line("Verify the next screen", "active", 1).as_bytes(),
        );
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "Goal: Verify the next screen"
        );
        assert_eq!(
            current_preview(&mut recovered),
            current_preview(&mut tracker)
        );
        append(&path, codex_line("after objective change").as_bytes());
        append(
            &path,
            goal_line("Verify the next screen", "active", 2).as_bytes(),
        );
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "Goal: Verify the next screen"
        );
    }

    #[test]
    fn preview_image_wrapper_does_not_hide_question_or_change_submission() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        fs::write(&path, "").unwrap();
        let mut tracker = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        let mut value: Value = serde_json::from_str(&image_prompt_line()).unwrap();
        let header = "<image name=[Image #1] path=\"/attachments/screen.png\">";
        value["payload"]["content"] = json!([
            {"type": "input_text", "text": header},
            value["payload"]["content"][1].clone(),
            {"type": "input_text", "text": "</image>"},
            {"type": "input_text", "text": "[Image #1] Is this ready to accept?"}
        ]);
        append(&path, format!("{value}\n").as_bytes());
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "[Image #1] Is this ready to accept?"
        );
        let mut recovered = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            path,
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(
            current_preview(&mut recovered),
            current_preview(&mut tracker)
        );
        let mut events = Vec::new();
        for _ in 0..32 {
            events.extend(tail.poll().unwrap());
        }
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].prompt,
            format!("{header}\n</image>\n[Image #1] Is this ready to accept?")
        );
        // Plain user text about image markup is not an attachment wrapper.
        value["payload"]["content"]
            .as_array_mut()
            .unwrap()
            .remove(1);
        assert_eq!(
            LastPrompt::from(parse_codex_prompt(&value.to_string()).unwrap()).text,
            format!("{header}\n</image>\n[Image #1] Is this ready to accept?")
        );
    }

    #[test]
    fn preview_image_elision_keeps_text_and_rejects_malformed_json() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        fs::write(&path, "").unwrap();
        let mut tail =
            ProviderPromptTail::open_path(ProviderKind::Codex, "codex-id", path, Duration::ZERO)
                .unwrap();
        let valid = image_prompt_line().replace(
            "Before image",
            "Describe \\\"image_url\\\": data:image/png;base64,AAAA",
        );
        let mut events = Vec::new();
        for chunk in valid.as_bytes().chunks(7) {
            tail.consume(chunk, &mut events);
            assert!(tail.partial.len() <= MAX_PROVIDER_LINE_BYTES);
        }
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].prompt,
            "Describe \"image_url\": data:image/png;base64,AAAA\nAfter image"
        );
        for bad in [r#"\q"#, r#"\uZZZZ"#, "\u{0001}"] {
            let malformed = image_prompt_line().replace("data:image/png;base64,", bad);
            tail.consume(malformed.as_bytes(), &mut events);
            assert_eq!(
                events.len(),
                1,
                "invalid image strings must not become valid JSON"
            );
            assert!(
                extract_last_prompt(malformed.as_bytes(), ProviderKind::Codex, "codex-id")
                    .is_none()
            );
        }
        let escaped = image_prompt_line().replace("data:image/png;base64,", r#"\uD83D\uDE00\/\""#);
        tail.consume(escaped.as_bytes(), &mut events);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].prompt, "Before image\nAfter image");
    }

    #[test]
    fn preview_truncated_recovery_does_not_revive_an_unproven_goal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        let first = goal_line("Old goal", "active", 1);
        let suffix = format!(
            "{}{}",
            codex_line("new user instruction"),
            goal_line("Old goal", "active", 1)
        );
        fs::write(&path, format!("{first}{}{suffix}", " \n".repeat(1_000))).unwrap();
        let source = ProviderPromptSource::test_path(ProviderKind::Codex, "codex-id", path);
        let (preview, mut goal, _) = read_preview(&source, suffix.len() + 10);
        assert_eq!(preview.unwrap().text, "new user instruction");
        let unchanged: Value = serde_json::from_str(&goal_line("Old goal", "active", 1)).unwrap();
        assert!(goal.observe(&unchanged, "codex-id").is_none());
        let edited: Value = serde_json::from_str(&goal_line("Edited goal", "active", 1)).unwrap();
        assert_eq!(
            goal.observe(&edited, "codex-id").unwrap().prompt,
            "Goal: Edited goal"
        );
    }

    #[test]
    fn preview_truncated_recovery_accepts_a_new_goal_creation() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        let created_at = "2099-01-01T00:00:02Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second() as u64;
        let suffix = format!(
            "{}{}",
            codex_line("before new goal"),
            goal_line("New goal", "active", created_at)
        );
        fs::write(&path, format!("{}{suffix}", " \n".repeat(1_000))).unwrap();
        let source = ProviderPromptSource::test_path(ProviderKind::Codex, "codex-id", path);
        assert_eq!(
            read_preview(&source, suffix.len() + 10).0.unwrap().text,
            "Goal: New goal"
        );
    }

    #[test]
    fn preview_goal_does_not_acknowledge_broker_input() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        fs::write(
            &path,
            format!(
                "{}{}{}",
                codex_meta("codex-id", "/repo"),
                codex_line("prior user prompt"),
                goal_line("Expected broker input", "active", 1)
            ),
        )
        .unwrap();
        let source = ProviderPromptSource::test_path(ProviderKind::Codex, "codex-id", path);
        let attempted_at = "2099-01-01T00:00:01Z".parse::<jiff::Timestamp>().unwrap();
        for expected in ["Expected broker input", "Goal: Expected broker input"] {
            assert_eq!(
                prompt_observed_after(&source, expected, &attempted_at),
                Some(false)
            );
        }
    }

    #[test]
    fn preview_goal_ignores_foreign_and_internal_events_and_handles_clear() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("codex.jsonl");
        fs::write(&path, goal_line("First goal", "active", 1)).unwrap();
        let mut tracker = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "Goal: First goal"
        );
        append(&path, codex_line("new user instruction").as_bytes());
        append(
            &path,
            goal_line("Foreign goal", "active", 2)
                .replace("codex-id", "foreign-id")
                .as_bytes(),
        );
        let internal = format!(
            "{}\n",
            json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":"Internal Goal continuation"}],
            "internal_chat_message_metadata_passthrough":{"content_item_kinds":["goal.internal_context"]}}})
        );
        append(&path, internal.as_bytes());
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "new user instruction"
        );
        append(&path, b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"thread_goal_updated\",\"threadId\":\"codex-id\",\"goal\":null}}\n");
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "new user instruction"
        );
        append(&path, goal_line("First goal", "active", 1).as_bytes());
        assert_eq!(
            current_preview(&mut tracker).unwrap().text,
            "Goal: First goal"
        );
    }

    #[test]
    fn tail_discards_oversized_lines_and_recovers_at_newline() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        fs::write(&transcript, "").expect("baseline");
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tail");
        append(
            &transcript,
            vec![b'x'; MAX_PROVIDER_LINE_BYTES + 1].as_slice(),
        );
        append(&transcript, b"\n");
        append(&transcript, codex_line("valid after oversize").as_bytes());

        let mut events = Vec::new();
        for _ in 0..8 {
            events.extend(tail.poll().expect("poll"));
        }
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "valid after oversize");
    }

    #[test]
    fn tail_resets_to_eof_after_truncation_without_replay() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        let meta = codex_meta("codex-id", "/repo");
        fs::write(&transcript, &meta).expect("baseline");
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tail");
        append(&transcript, codex_line("before truncate").as_bytes());
        assert_eq!(tail.poll().expect("first").len(), 1);

        fs::write(&transcript, format!("{}{}", meta, codex_line("replayed"))).expect("truncate");
        assert_eq!(tail.poll().expect("reset"), Vec::new());
        append(&transcript, codex_line("after truncate").as_bytes());
        let events = tail.poll().expect("after reset");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "after truncate");
    }

    #[test]
    fn tail_rejects_same_inode_rewrite_that_regrows_past_the_offset() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        let meta = codex_meta("codex-id", "/repo");
        fs::write(&transcript, &meta).expect("baseline");
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tail");
        append(&transcript, codex_line("before rewrite").as_bytes());
        assert_eq!(tail.poll().expect("first").len(), 1);

        let prefix_padding = tail.offset as usize - meta.len();
        let replacement = format!(
            "{}{}{}",
            meta,
            " ".repeat(prefix_padding),
            codex_line("replacement replay")
        );
        fs::write(&transcript, replacement).expect("same-inode rewrite");
        assert_eq!(tail.poll().expect("continuity reset"), Vec::new());
        append(&transcript, codex_line("after continuity reset").as_bytes());
        let events = tail.poll().expect("after continuity reset");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "after continuity reset");
    }

    #[test]
    fn tail_handles_matching_rotation_and_disables_mismatched_replacement() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        let rotated = tmp.path().join("codex.old.jsonl");
        fs::write(&transcript, codex_meta("codex-id", "/repo")).expect("baseline");
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tail");

        fs::rename(&transcript, &rotated).expect("rotate");
        fs::write(
            &transcript,
            format!(
                "{}{}",
                codex_meta("codex-id", "/repo"),
                codex_line("replayed after rotation")
            ),
        )
        .expect("matching replacement");
        assert_eq!(tail.poll().expect("matching reset"), Vec::new());
        append(&transcript, codex_line("after rotation").as_bytes());
        let events = tail.poll().expect("after matching rotation");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "after rotation");

        fs::remove_file(&rotated).expect("remove old rotation");
        fs::rename(&transcript, &rotated).expect("rotate again");
        fs::write(&transcript, codex_meta("other-id", "/repo")).expect("mismatch");
        assert_eq!(tail.poll().expect("mismatch reset"), Vec::new());
        append(&transcript, codex_line("must not emit").as_bytes());
        assert_eq!(tail.poll().expect("disabled"), Vec::new());
    }

    #[test]
    fn claude_tail_emits_last_prompt_once_and_falls_back_to_top_level_user() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("claude.jsonl");
        fs::write(&transcript, "").expect("baseline");
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Claude,
            "claude-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tail");
        let user = claude_user("claude-id", "fallback prompt");
        let last = format!(
            "{}\n",
            json!({"type":"last-prompt","sessionId":"claude-id","lastPrompt":"canonical prompt"})
        );
        append(&transcript, format!("{user}{last}").as_bytes());
        let events = tail.poll().expect("preferred");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "canonical prompt");

        append(&transcript, last.as_bytes());
        assert_eq!(
            tail.poll().expect("repeated last-prompt snapshot"),
            Vec::new()
        );

        append(
            &transcript,
            claude_user("claude-id", "fallback only").as_bytes(),
        );
        let events = tail.poll().expect("fallback");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "fallback only");
    }

    #[test]
    fn claude_tail_waits_for_canonical_record_then_falls_back_after_deadline() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("claude.jsonl");
        fs::write(&transcript, "").expect("baseline");
        let delay = Duration::from_millis(750);
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Claude,
            "claude-id",
            transcript.clone(),
            delay,
        )
        .expect("tail");

        append(
            &transcript,
            claude_user_with_uuid("claude-id", "turn-a", "typed A").as_bytes(),
        );
        assert_eq!(tail.poll().expect("before deadline"), Vec::new());
        append(
            &transcript,
            claude_last_prompt("claude-id", "turn-a", "canonical A").as_bytes(),
        );
        let events = tail.poll().expect("canonical");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "canonical A");

        append(
            &transcript,
            claude_user_with_uuid("claude-id", "turn-b", "fallback B").as_bytes(),
        );
        assert_eq!(tail.poll().expect("fallback pending"), Vec::new());
        tail.pending_claude
            .front_mut()
            .expect("fallback candidate")
            .started_at = Instant::now() - delay;
        let events = tail.poll().expect("fallback expired");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].prompt, "fallback B");
    }

    #[test]
    fn claude_tail_does_not_cross_pair_delayed_last_prompt_records() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("claude.jsonl");
        fs::write(&transcript, "").expect("baseline");
        let delay = Duration::from_millis(750);
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Claude,
            "claude-id",
            transcript.clone(),
            delay,
        )
        .expect("tail");
        append(
            &transcript,
            format!(
                "{}{}{}",
                claude_user_with_uuid("claude-id", "turn-a", "typed A"),
                claude_user_with_uuid("claude-id", "turn-b", "typed B"),
                claude_last_prompt("claude-id", "turn-a", "canonical A")
            )
            .as_bytes(),
        );
        let first = tail.poll().expect("canonical A");
        assert_eq!(
            first
                .iter()
                .map(|event| event.prompt.as_str())
                .collect::<Vec<_>>(),
            vec!["canonical A"]
        );
        tail.pending_claude
            .front_mut()
            .expect("fallback candidate")
            .started_at = Instant::now() - delay;
        let second = tail.poll().expect("fallback B");
        assert_eq!(
            second
                .iter()
                .map(|event| event.prompt.as_str())
                .collect::<Vec<_>>(),
            vec!["typed B"]
        );
    }

    mod source_resolution {
        include!("provider_prompt/tests/source_resolution.rs");
    }

    mod queued_confirmation {
        include!("provider_prompt/tests/queued_confirmation.rs");
    }

    fn claude_enqueue_line(session_id: &str, timestamp: &str, content: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"queue-operation","operation":"enqueue","timestamp":timestamp,
            "sessionId":session_id,"content":content})
        )
    }

    /// #2027: while a Claude turn runs, typed input lands as a `queue-operation`
    /// enqueue instead of a `user` record. Reconciliation must count it as the
    /// submission, or the reminder is requeued and retyped every few seconds.
    #[test]
    fn claude_queue_enqueue_after_the_attempt_counts_as_observed() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("claude.jsonl");
        let reminder = "Coordination mailbox has unread messages; run it.";
        let before = json!({"type":"user","sessionId":"claude-id","cwd":"/repo","timestamp":"2099-01-01T00:00:00Z",
            "promptSource":"typed","message":{"role":"user","content":"earlier prompt"}});
        fs::write(
            &path,
            format!(
                "{before}\n{}{}",
                claude_enqueue_line("foreign-id", "2099-01-01T00:00:02Z", reminder),
                claude_enqueue_line("claude-id", "2099-01-01T00:00:03Z", "another prompt"),
            ),
        )
        .unwrap();
        let source =
            ProviderPromptSource::test_path(ProviderKind::Claude, "claude-id", path.clone());
        let attempted_at = "2099-01-01T00:00:01Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(
            prompt_observed_after(&source, reminder, &attempted_at),
            Some(false),
            "a foreign session's enqueue or another prompt is not this submission"
        );

        append(
            &path,
            claude_enqueue_line("claude-id", "2099-01-01T00:00:04Z", reminder).as_bytes(),
        );
        assert_eq!(
            prompt_observed_after(&source, reminder, &attempted_at),
            Some(true)
        );
        let later = "2099-01-01T00:00:05Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(
            prompt_observed_after(&source, reminder, &later),
            Some(false),
            "an enqueue before the attempt does not prove the new attempt"
        );
    }

    /// The post-typing check sees the enqueue as a submission, while the
    /// prompt events other tail consumers read stay limited to `user` records.
    #[test]
    fn claude_tail_reports_an_enqueue_as_submitted_but_not_as_a_prompt_event() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("claude.jsonl");
        fs::write(&path, "").unwrap();
        let mut tail = ProviderPromptTail::open_path(
            ProviderKind::Claude,
            "claude-id",
            path.clone(),
            Duration::ZERO,
        )
        .unwrap();
        append(
            &path,
            format!(
                "{}{}",
                claude_enqueue_line("foreign-id", "2099-01-01T00:00:01Z", "foreign reminder"),
                claude_enqueue_line("claude-id", "2099-01-01T00:00:02Z", "queued reminder"),
            )
            .as_bytes(),
        );
        assert_eq!(
            tail.poll_submitted_prompts().unwrap(),
            vec!["queued reminder".to_string()]
        );

        append(
            &path,
            claude_enqueue_line("claude-id", "2099-01-01T00:00:03Z", "queued again").as_bytes(),
        );
        assert!(tail.poll().unwrap().is_empty());
    }

    fn append(path: &Path, bytes: &[u8]) {
        OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open append")
            .write_all(bytes)
            .expect("append");
    }

    fn codex_line(prompt: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"event_msg","payload":{"type":"user_message","message":prompt}})
        )
    }

    fn codex_meta(session_id: &str, cwd: &str) -> String {
        format!(
            "{}\n",
            json!({
                "timestamp":"2099-01-01T00:00:00Z",
                "type":"session_meta",
                "payload":{
                    "id":session_id,
                    "session_id":session_id,
                    "cwd":cwd,
                    "source":"cli",
                    "timestamp":"2099-01-01T00:00:00Z"
                }
            })
        )
    }

    fn claude_user(session_id: &str, prompt: &str) -> String {
        format!(
            "{}\n",
            json!({
                "type":"user",
                "sessionId":session_id,
                "cwd":"/repo",
                "message":{"role":"user","content":prompt}
            })
        )
    }

    fn claude_user_with_uuid(session_id: &str, uuid: &str, prompt: &str) -> String {
        format!(
            "{}\n",
            json!({
                "type":"user",
                "uuid":uuid,
                "sessionId":session_id,
                "cwd":"/repo",
                "timestamp":"2099-01-01T00:00:00Z",
                "message":{"role":"user","content":prompt}
            })
        )
    }

    fn claude_last_prompt(session_id: &str, leaf_uuid: &str, prompt: &str) -> String {
        format!(
            "{}\n",
            json!({
                "type":"last-prompt",
                "sessionId":session_id,
                "leafUuid":leaf_uuid,
                "lastPrompt":prompt
            })
        )
    }

    fn claude_user_with_source(
        session_id: &str,
        uuid: &str,
        prompt_source: &str,
        prompt: &str,
    ) -> String {
        format!(
            "{}\n",
            json!({
                "type":"user",
                "uuid":uuid,
                "sessionId":session_id,
                "promptSource":prompt_source,
                "cwd":"/repo",
                "timestamp":"2099-01-01T00:00:00Z",
                "message":{"role":"user","content":prompt}
            })
        )
    }

    fn codex_agent_line(message: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"event_msg","payload":{"type":"agent_message","message":message}})
        )
    }

    #[test]
    fn extract_last_prompt_returns_latest_codex_user_message() {
        let buffer = format!(
            "{}{}{}",
            codex_line("first prompt"),
            codex_agent_line("assistant output"),
            codex_line("latest prompt"),
        );
        let parsed = extract_last_prompt(buffer.as_bytes(), ProviderKind::Codex, "codex-id")
            .expect("prompt");
        assert_eq!(parsed.prompt, "latest prompt");
        assert!(!parsed.truncated);
    }

    #[test]
    fn extract_last_prompt_prefers_canonical_claude_last_prompt_within_a_turn() {
        let buffer = format!(
            "{}{}",
            claude_user("claude-id", "typed draft"),
            claude_last_prompt("claude-id", "leaf", "canonical final"),
        );
        let parsed = extract_last_prompt(buffer.as_bytes(), ProviderKind::Claude, "claude-id")
            .expect("prompt");
        assert_eq!(parsed.prompt, "canonical final");
    }

    #[test]
    fn extract_last_prompt_returns_newer_user_line_after_a_prior_last_prompt() {
        let buffer = format!(
            "{}{}",
            claude_last_prompt("claude-id", "leaf-a", "old turn"),
            claude_user("claude-id", "new turn"),
        );
        let parsed = extract_last_prompt(buffer.as_bytes(), ProviderKind::Claude, "claude-id")
            .expect("prompt");
        assert_eq!(parsed.prompt, "new turn");
    }

    #[test]
    fn extract_last_prompt_skips_torn_leading_line_and_foreign_sessions() {
        let buffer = format!(
            "{}{}{}",
            "sionId\":\"claude-id\",\"lastPrompt\":\"torn}\n",
            claude_user("other-id", "different session"),
            claude_user("claude-id", "mine"),
        );
        let parsed = extract_last_prompt(buffer.as_bytes(), ProviderKind::Claude, "claude-id")
            .expect("prompt");
        assert_eq!(parsed.prompt, "mine");
    }

    #[test]
    fn extract_last_prompt_prefers_human_typed_prompt_over_a_stale_trailing_marker() {
        // Regression for the Claude staleness bug: Claude Code re-emits a
        // `last-prompt` marker near EOF that can still carry an older turn's text.
        // A newer human-typed prompt in the same window must win even though the
        // marker line is positionally later.
        let buffer = format!(
            "{}{}",
            claude_user_with_source("claude-id", "turn-2", "typed", "the newest question"),
            claude_last_prompt("claude-id", "turn-1", "an older frozen prompt"),
        );
        let parsed = extract_last_prompt(buffer.as_bytes(), ProviderKind::Claude, "claude-id")
            .expect("prompt");
        assert_eq!(parsed.prompt, "the newest question");
    }

    #[test]
    fn extract_last_prompt_ignores_untagged_noise_after_a_human_prompt() {
        // An interrupt / command echo carries no `promptSource`; it must not
        // replace the genuine typed prompt even when it lands after it.
        let buffer = format!(
            "{}{}",
            claude_user_with_source("claude-id", "turn-1", "queued", "the real request"),
            claude_user("claude-id", "[Request interrupted by user]"),
        );
        let parsed = extract_last_prompt(buffer.as_bytes(), ProviderKind::Claude, "claude-id")
            .expect("prompt");
        assert_eq!(parsed.prompt, "the real request");
    }

    #[test]
    fn extract_last_prompt_without_prompt_source_keeps_last_match_fallback() {
        // Older transcripts have no `promptSource` tag. Behaviour is unchanged:
        // the canonical marker / last matching line still wins, so no session
        // regresses when the human signal is absent.
        let buffer = format!(
            "{}{}",
            claude_user("claude-id", "untagged draft"),
            claude_last_prompt("claude-id", "leaf", "canonical final"),
        );
        let parsed = extract_last_prompt(buffer.as_bytes(), ProviderKind::Claude, "claude-id")
            .expect("prompt");
        assert_eq!(parsed.prompt, "canonical final");
    }

    #[test]
    fn claude_prompt_is_human_submitted_only_accepts_explicit_input_sources() {
        let human = |source: &str| {
            claude_prompt_is_human_submitted(
                &serde_json::from_str(&claude_user_with_source("s", "u", source, "hi")).unwrap(),
            )
        };
        assert!(human("typed"));
        assert!(human("queued"));
        assert!(human("suggestion_accepted"));
        assert!(!human("system"));
        assert!(!human("sdk"));
        // A plain user record (tool result, interrupt) carries no tag.
        assert!(!claude_prompt_is_human_submitted(
            &serde_json::from_str(&claude_user("s", "no tag")).unwrap()
        ));
    }

    #[test]
    fn extract_last_prompt_returns_none_without_a_match() {
        let buffer = b"not json\n{\"type\":\"assistant\"}\n";
        assert_eq!(
            extract_last_prompt(buffer, ProviderKind::Codex, "codex-id"),
            None
        );
    }

    #[test]
    fn read_last_prompt_reads_tail_and_reports_window_miss() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        fs::write(&transcript, codex_line("real prompt")).expect("write");
        let source = ProviderPromptSource {
            provider: ProviderKind::Codex,
            session_id: "codex-id".to_string(),
            path: transcript.clone(),
        };
        let found = read_last_prompt(&source, 256 * 1024).expect("prompt");
        assert_eq!(found.text, "real prompt");
        assert!(!found.truncated);

        // A window that lands entirely after the only prompt line misses it and
        // degrades to no preview rather than scanning further back.
        append(&transcript, vec![b' '; 4096].as_slice());
        assert_eq!(read_last_prompt(&source, 16), None);
    }

    #[test]
    fn last_prompt_recovery_window_covers_long_codex_turn() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        fs::write(&transcript, codex_line("prompt before a long turn")).expect("write prompt");
        append(
            &transcript,
            format!("{}\n", " ".repeat(1024 * 1024)).as_bytes(),
        );
        let mut tracker = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript,
            Duration::ZERO,
        )
        .expect("tracker");

        let ProviderLastPromptRefresh::Current(Some(recovered)) = tracker.refresh() else {
            panic!("bounded recovery should retain the latest prompt");
        };
        assert_eq!(recovered.text, "prompt before a long turn");
    }

    #[test]
    fn last_prompt_tracker_omits_stale_prompt_while_catching_up_appends() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        fs::write(&transcript, codex_line("cold prompt")).expect("write prompt");
        let mut tracker = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tracker");
        assert!(matches!(
            tracker.refresh(),
            ProviderLastPromptRefresh::Current(Some(LastPrompt { ref text, .. }))
                if text == "cold prompt"
        ));

        append(
            &transcript,
            format!("{}\n", " ".repeat(1024 * 1024)).as_bytes(),
        );
        append(&transcript, codex_line("appended prompt").as_bytes());
        let first_refresh = tracker.refresh();
        assert!(
            !matches!(
                first_refresh,
                ProviderLastPromptRefresh::Current(Some(LastPrompt { ref text, .. }))
                    if text == "cold prompt"
            ),
            "a tracker with known unread backlog must not expose its stale cached prompt"
        );
        assert!(matches!(
            tracker.refresh(),
            ProviderLastPromptRefresh::Current(Some(LastPrompt { ref text, .. }))
                if text == "appended prompt"
        ));
    }

    #[test]
    fn last_prompt_tracker_invalidates_stale_prompt_after_truncation() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let transcript = tmp.path().join("codex.jsonl");
        fs::write(&transcript, codex_line("must not survive")).expect("write prompt");
        let mut tracker = ProviderLastPromptTracker::open_path(
            ProviderKind::Codex,
            "codex-id",
            transcript.clone(),
            Duration::ZERO,
        )
        .expect("tracker");
        assert!(matches!(
            tracker.refresh(),
            ProviderLastPromptRefresh::Current(Some(_))
        ));

        fs::write(&transcript, "").expect("truncate");
        assert_eq!(tracker.refresh(), ProviderLastPromptRefresh::Invalidated);
    }

    fn record(agent: &str, session_id: &str) -> SessionRecord {
        SessionRecord {
            schema_version: SESSION_DOCUMENT_VERSION.to_string(),
            id: "session".to_string(),
            agent: agent.to_string(),
            mode: "interactive".to_string(),
            coordination_mode: crate::cli::CoordinationMode::Advisory,
            title: None,
            title_state: None,
            title_revision: 0,
            cwd: "/repo".to_string(),
            tmux_session: "hs-session".to_string(),
            prompt_file: None,
            log_file: None,
            created_at: "2099-01-01T00:00:00Z".to_string(),
            updated_at: "2099-01-01T00:00:00Z".to_string(),
            provider_resume: Some(ProviderResume {
                provider: agent.to_string(),
                session_id: session_id.to_string(),
                captured_at: "2099-01-01T00:00:00Z".to_string(),
                capture_method: "test".to_string(),
                resume_args: Vec::new(),
                extra: BTreeMap::new(),
            }),
            runtime: None,
            public_metadata: None,
            agent_args: Vec::new(),
            agent_bin: None,
            extra: BTreeMap::new(),
            lineage: None,
            work: None,
            role: None,
            resume_sidecar_extra: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod session_model_tests {
    use super::*;
    use pretty_assertions::assert_eq;
    #[test]
    fn session_model_claude_tail_uses_latest_primary_model_only() {
        let rows = br#"{"type":"assistant","sessionId":"primary","message":{"model":"old-model"}}
{"type":"assistant","sessionId":"primary","message":{"model":"new-model"}}
{"type":"assistant","sessionId":"other","message":{"model":"foreign-model"}}
{"type":"assistant","sessionId":"primary","isSidechain":true,"message":{"model":"auxiliary-model"}}
{"type":"assistant","sessionId":"primary","message":{"model":"sk-secret-canary"}}
"#;
        assert_eq!(latest_claude_model_from_tail(b"\xffpartial\n{\"type\":\"assistant\",\"sessionId\":\"primary\",\"message\":{\"model\":\"latest-model\"}}\n", true, "primary"), Some(Some("latest-model".into())));
        assert_eq!(
            latest_claude_model_from_tail(rows, false, "primary"),
            Some(None)
        );
        assert_eq!(latest_claude_model_from_tail(rows, false, "missing"), None);
    }
}
pub(crate) mod codex_notice;
pub(crate) mod native_notice;
#[cfg(test)]
mod native_notice_tests;

#[cfg(test)]
#[path = "provider_prompt/runtime_row_tests.rs"]
mod runtime_row_tests;
