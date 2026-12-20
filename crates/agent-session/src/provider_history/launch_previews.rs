//! Receipt-bound launch rows are excluded from human prompt previews.
use super::read_cache::CutoffPreviews;
use super::*;

pub(super) fn enrich_launch_previews(
    sessions: &mut [HistorySession],
    cache: &mut HashMap<PathBuf, LatestPromptCacheEntry>,
    state: Option<&Path>,
    reads: &HistoryReadCache,
) {
    enrich_latest_prompt_previews(sessions, cache);
    let Some(state) = state else { return };
    let budget =
        LATEST_PREVIEW_SESSION_MAX_BYTES.min(LATEST_PREVIEW_PAGE_MAX_BYTES / sessions.len().max(1));
    for session in sessions {
        let deadline = Instant::now() + SCAN_MAX_DURATION;
        let notices = match history_images::native_notices::Bindings::load(
            Some(state),
            session,
            deadline,
            &reads.live_notices,
        ) {
            Ok(notices) => notices,
            Err(_) => continue,
        };
        if notices.has_cutoff() || notices.clear_card_binding().is_some() {
            let previews = reads.cutoff_previews(session, &notices, budget, deadline, || {
                read_cutoff_previews(session, &notices, budget, deadline)
            });
            session.first_user_prompt_preview = previews.first.clone();
            session.prompt_preview = previews.first;
            if let Some(last) = previews.last_override {
                session.last_user_prompt_preview = last;
            }
        }
    }
}

fn read_cutoff_previews(
    session: &HistorySession,
    notices: &history_images::native_notices::Bindings,
    budget: usize,
    deadline: Instant,
) -> (CutoffPreviews, bool) {
    let (first, _, head_complete) =
        cutoff_preview_scan(session, notices, 0, MAX_PREVIEW_LINES, deadline);
    let mut previews = CutoffPreviews {
        first,
        last_override: None,
    };
    let Ok(metadata) = fs::metadata(&session.transcript_path) else {
        return (previews, false);
    };
    let start = metadata.len().saturating_sub(budget as u64);
    let (_, last, tail_complete) =
        cutoff_preview_scan(session, notices, start, usize::MAX, deadline);
    previews.last_override = match last {
        Some((last, true)) => Some(Some(last)),
        None if notices.launch_binding().is_some() || notices.clear_card_binding().is_some() => {
            Some(None)
        }
        _ => None,
    };
    (previews, head_complete && tail_complete)
}

fn cutoff_preview_scan(
    session: &HistorySession,
    notices: &history_images::native_notices::Bindings,
    start: u64,
    max_lines: usize,
    deadline: Instant,
) -> (Option<String>, Option<(String, bool)>, bool) {
    let Ok(mut file) = fs::File::open(&session.transcript_path) else {
        return (None, None, false);
    };
    let Ok(metadata) = file.metadata() else {
        return (None, None, false);
    };
    let available = metadata.len().saturating_sub(start);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return (None, None, false);
    }
    let mut reader = BufReader::new(file.take(available));
    let mut line = Vec::new();
    let mut first = None;
    let mut last = None;
    let mut complete = true;
    let mut card_echo_open = true;
    for _ in 0..max_lines {
        if Instant::now() >= deadline {
            break;
        }
        let offset = start + available - reader.get_ref().limit() - reader.buffer().len() as u64;
        match read_bounded_line(&mut reader, &mut line) {
            Ok(BoundedLine::Eof) => break,
            Err(_) => {
                complete = false;
                break;
            }
            Ok(BoundedLine::Oversized) => continue,
            Ok(BoundedLine::Line) => {}
        }
        let Ok(value) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if !matches!(
            notices.project(session, offset, &line, &value, false),
            history_images::native_notices::Decision::NotBound
        ) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        let prompt = if notices.legacy_header(offset) {
            history_preview_prompt(&session.provider, &session.provider_session_id, text)
        } else {
            let parsed = crate::provider_prompt::parse_history_user_prompt(
                &session.provider,
                &session.provider_session_id,
                text,
            );
            parsed.filter(|prompt| {
                !crate::provider_prompt::row_classes::notice::matches(
                    &session.provider,
                    &prompt.text,
                    &value,
                ) || (prompt.text.starts_with("<!-- agent-notice:")
                    && crate::notice::parse_notice(&prompt.text).is_some())
            })
        };
        // Codex also records the card as one user-message event right after its row; the
        // first prompt after the card is that echo only when it is such an event.
        let card_echo = card_echo_open
            && notices.clear_card_binding().is_some_and(|(at, card, _)| {
                offset > *at
                    && prompt.as_ref().is_some_and(|prompt| {
                        value["type"] == "event_msg" && prompt.text.trim() == card.trim()
                    })
            });
        if prompt.is_some()
            && notices
                .clear_card_binding()
                .is_some_and(|(at, _, _)| offset > *at)
        {
            card_echo_open = false;
        }
        if let Some(prompt) = prompt.filter(|_| !card_echo) {
            let text = truncate_chars(prompt.text.trim(), MAX_PREVIEW_CHARS);
            if first.is_none() {
                first = Some(text.clone());
            }
            let post_cutoff_header = !notices.legacy_header(offset)
                && prompt.text.starts_with("<!-- agent-notice:")
                && crate::notice::parse_notice(&prompt.text).is_some();
            last = Some((text, post_cutoff_header));
        }
    }
    (first, last, complete)
}

pub(in crate::provider_history) fn enrich_latest_prompt_previews(
    sessions: &mut [HistorySession],
    cache: &mut HashMap<PathBuf, LatestPromptCacheEntry>,
) {
    enrich_latest_prompt_previews_with(sessions, cache, |source, budget| {
        read_last_prompt(source, budget)
            .map(|prompt| truncate_chars(prompt.text.trim(), MAX_PREVIEW_CHARS))
    });
}

pub(in crate::provider_history) fn enrich_latest_prompt_previews_with<F>(
    sessions: &mut [HistorySession],
    cache: &mut HashMap<PathBuf, LatestPromptCacheEntry>,
    mut read_preview: F,
) where
    F: FnMut(&ProviderPromptSource, usize) -> Option<String>,
{
    if cache.len() > LATEST_PREVIEW_CACHE_MAX_ENTRIES {
        cache.clear();
    }

    let budget =
        LATEST_PREVIEW_SESSION_MAX_BYTES.min(LATEST_PREVIEW_PAGE_MAX_BYTES / sessions.len().max(1));
    if budget == 0 {
        return;
    }
    for session in sessions.iter_mut() {
        // A hard link can invalidate admission without changing the cache key.
        let agy_file = if session.agy_session_id.is_some() {
            let Some(file) = agy::open_preview_transcript(session) else {
                continue;
            };
            Some(file)
        } else {
            None
        };
        let metadata = match &agy_file {
            Some(file) => file.metadata(),
            None => fs::metadata(&session.transcript_path),
        };
        let Ok(metadata) = metadata else {
            continue;
        };
        let len = metadata.len();
        let modified = metadata.modified().ok();
        if let Some(entry) = cache.get(&session.transcript_path)
            && entry.len == len
            && entry.modified == modified
            && (entry.preview.is_some()
                || entry.scanned_bytes >= usize::try_from(len).unwrap_or(usize::MAX).min(budget))
        {
            session.last_user_prompt_preview = entry.preview.clone();
            continue;
        }
        let preview = if let Some(file) = agy_file {
            agy::latest_user_preview(session, file, len, budget)
        } else {
            ProviderPromptSource::for_history(
                &session.provider,
                session.provider_session_id.clone(),
                session.transcript_path.clone(),
            )
            .and_then(|source| read_preview(&source, budget))
        };
        session.last_user_prompt_preview = preview.clone();
        cache.insert(
            session.transcript_path.clone(),
            LatestPromptCacheEntry {
                len,
                modified,
                scanned_bytes: usize::try_from(len).unwrap_or(usize::MAX).min(budget),
                preview,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_only_tail_has_no_human_preview_but_unclaimed_paste_does() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("session.jsonl");
        let notice = "<!-- agent-notice:v1 kind=example source=fixture -->\n\nbody\n";
        let wrapped =
            format!("\n\n<pasted_content id=\"abcd\">\n{notice}</pasted_content id=\"abcd\">\n");
        let line = serde_json::json!({"type":"user", "sessionId":"fixture", "message":{"role":"user", "content":wrapped}}).to_string();
        fs::write(&path, format!("{line}\n")).unwrap();
        let source = ProviderPromptSource::for_history("claude", "fixture", path).unwrap();
        let binding = (
            0,
            notice.to_owned(),
            crate::send::claude_notice::sha256(line.as_bytes()),
        );
        assert!(
            crate::provider_prompt::read_last_prompt_skipping_launch(&source, 65536, &binding)
                .is_none()
        );
        let unclaimed = (1, binding.1.clone(), binding.2.clone());
        assert!(
            crate::provider_prompt::read_last_prompt_skipping_launch(&source, 65536, &unclaimed)
                .is_some()
        );
    }
}
