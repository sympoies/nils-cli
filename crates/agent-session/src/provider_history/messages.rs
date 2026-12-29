use super::*;

#[path = "messages/changes.rs"]
pub(crate) mod changes;
#[path = "messages/mailbox_events.rs"]
mod mailbox_events;

pub(crate) fn apply_prompt_request_bindings(
    messages: &mut [HistoryMessage],
    bindings: &HashMap<String, PromptRequestBinding>,
) {
    for message in messages {
        if message.row_class.is_some() {
            message.prompt_request = None;
            continue;
        }
        message.prompt_request = message
            .history_turn_id
            .as_ref()
            .and_then(|turn_id| bindings.get(turn_id).cloned());
    }
}

impl HistoryCatalog {
    pub(crate) fn messages(
        &self,
        history_id: &str,
        cursor: Option<&str>,
        limit: usize,
        direction: HistoryMessageDirection,
    ) -> Result<HistoryMessagesPage, HistoryError> {
        self.messages_with_parts(history_id, cursor, limit, direction, false)
    }

    pub(crate) fn messages_with_parts(
        &self,
        history_id: &str,
        cursor: Option<&str>,
        limit: usize,
        direction: HistoryMessageDirection,
        include_parts: bool,
    ) -> Result<HistoryMessagesPage, HistoryError> {
        let direct = self.direct_session(history_id);
        let snapshot = if direct.is_none() {
            Some(self.snapshot())
        } else {
            None
        };
        let session = direct
            .as_ref()
            .or_else(|| {
                snapshot
                    .as_ref()?
                    .sessions
                    .iter()
                    .find(|session| session.id == history_id)
            })
            .ok_or(HistoryError::NotFound)?;
        self.check_claude_source(session)?;
        self.local_source(session)?;
        // A rejected direct match can still have a row in the cached catalog.
        // Never read a replacement rollout under the previous session's ID.
        if direct.is_none()
            && session.provider == "codex"
            && nils_provider_resume::read_codex_resumable_session_meta(&session.transcript_path)
                .is_none_or(|meta| meta.session_id != session.provider_session_id)
        {
            return Err(HistoryError::NotFound);
        }
        if session.agy_session_id.is_some() {
            return self.agy_messages(
                session,
                cursor,
                limit.clamp(1, 100),
                direction,
                include_parts,
            );
        }
        if session.provider == "dsh" {
            let source = self
                .dsh_sources
                .iter()
                .find(|source| session.agent_profile.as_deref() == Some(&source.agent_profile))
                .ok_or(HistoryError::NotFound)?;
            return read_dsh_messages(
                source,
                &session.provider_session_id,
                cursor,
                limit,
                direction,
                include_parts,
            );
        }
        let deadline = Instant::now() + MESSAGE_SCAN_MAX_DURATION;
        let notices = history_images::native_notices::Bindings::load(
            self.session_state_dir.as_deref(),
            session,
            deadline,
            &self.history_reads.live_notices,
        )?;
        let mut page = match direction {
            HistoryMessageDirection::Forward => read_messages(
                session,
                parse_message_cursor(cursor)?,
                limit.clamp(1, 100),
                include_parts,
                &notices,
                deadline,
            ),
            HistoryMessageDirection::Latest => {
                if cursor.is_some() {
                    return Err(HistoryError::InvalidCursor);
                }
                self.history_reads.latest(
                    session,
                    &notices,
                    limit.clamp(1, 100),
                    include_parts,
                    deadline,
                )
            }
            HistoryMessageDirection::Older => history_images::read_messages_reverse(
                session,
                Some(parse_required_message_cursor(cursor)?),
                limit.clamp(1, 100),
                include_parts,
                &notices,
                deadline,
            ),
        }?;
        notices.check()?;
        history_images::notice_batch::expand_rows(&mut page.messages);
        self.project_audio_references(session, &mut page.messages);
        self.project_upload_references(session, &mut page.messages, include_parts);
        if self.session_state_dir.is_some() {
            let conversation = format!("{}:{}", session.provider, session.provider_session_id);
            let bindings = self.prompt_request_bindings(&conversation);
            apply_prompt_request_bindings(&mut page.messages, &bindings);
        }
        Ok(page)
    }
}

#[cfg(test)]
pub(crate) fn messages(
    sources: &[HistorySource],
    history_id: &str,
    cursor: Option<&str>,
    limit: usize,
    direction: HistoryMessageDirection,
) -> Result<HistoryMessagesPage, HistoryError> {
    let limit = limit.clamp(1, 100);
    let notices = history_images::native_notices::Bindings::default();
    let deadline = Instant::now() + MESSAGE_SCAN_MAX_DURATION;
    let session = find_session(sources, history_id).ok_or(HistoryError::NotFound)?;
    match direction {
        HistoryMessageDirection::Forward => read_messages(
            &session,
            parse_message_cursor(cursor)?,
            limit,
            false,
            &notices,
            deadline,
        ),
        HistoryMessageDirection::Latest => {
            if cursor.is_some() {
                return Err(HistoryError::InvalidCursor);
            }
            history_images::read_messages_reverse(&session, None, limit, false, &notices, deadline)
        }
        HistoryMessageDirection::Older => history_images::read_messages_reverse(
            &session,
            Some(parse_required_message_cursor(cursor)?),
            limit,
            false,
            &notices,
            deadline,
        ),
    }
}
