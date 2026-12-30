//! Interleaves mailbox read events into one history page by transcript anchor.
//!
//! A page over the raw interval `[lo, hi)` takes the events anchored in
//! `(lo, hi]`; `lo == 0` also takes anchor 0 and an open end takes every later
//! anchor. See `docs/specs/mailbox-read-events-v1.md`.
use super::*;
use crate::coordination::read_events::{store, view};
use serde_json::Value;

pub(crate) struct EventPage {
    pub(crate) messages: Vec<Value>,
    pub(crate) next_cursor: Option<String>,
    pub(crate) older_cursor: Option<String>,
}

fn offset(cursor: &str) -> Option<u64> {
    cursor.parse().ok().or_else(|| agy::cursor_offset(cursor))
}

impl HistoryCatalog {
    pub(crate) fn messages_with_mailbox_events(
        &self,
        history_id: &str,
        cursor: Option<&str>,
        limit: usize,
        direction: HistoryMessageDirection,
        include_parts: bool,
    ) -> Result<EventPage, HistoryError> {
        let page = self.messages_with_parts(history_id, cursor, limit, direction, include_parts)?;
        let requested = cursor.and_then(offset);
        let (lo, hi) = match direction {
            HistoryMessageDirection::Forward => (
                requested.unwrap_or(0),
                page.next_cursor.as_deref().and_then(offset),
            ),
            HistoryMessageDirection::Latest => (
                page.older_cursor.as_deref().and_then(offset).unwrap_or(0),
                None,
            ),
            HistoryMessageDirection::Older => (
                page.older_cursor.as_deref().and_then(offset).unwrap_or(0),
                requested,
            ),
        };
        // Several agy shell pages can start at byte zero. Only the page
        // reaching the beginning of the conversation owns anchor zero.
        let at_start = match direction {
            HistoryMessageDirection::Forward => cursor,
            _ => page.older_cursor.as_deref(),
        }
        .is_none_or(|cursor| agy::cursor_offset(cursor) != Some(0));
        let mut messages = page
            .messages
            .iter()
            .map(|message| {
                let mut row = serde_json::to_value(message)?;
                if message.role == "user" && message.author.is_none() {
                    row["author"] = Value::from("unknown");
                }
                Ok::<_, serde_json::Error>(row)
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| HistoryError::Io)?;
        if let Some(state) = self.session_state_dir.as_deref() {
            let events = store::load(state, history_id).map_err(|_| HistoryError::Io)?;
            let mut pending = events
                .iter()
                .filter(|event| {
                    ((lo == 0 && at_start) || event.anchor > lo)
                        && hi.is_none_or(|hi| event.anchor <= hi)
                })
                .filter_map(|event| {
                    Some((
                        event.anchor,
                        view::message(history_id, event, include_parts)?,
                    ))
                })
                .collect::<Vec<_>>();
            pending.sort_by_key(|(anchor, _)| *anchor);
            let mut pending = pending.into_iter().peekable();
            let mut merged = Vec::with_capacity(messages.len() + pending.len());
            for row in messages {
                let at = row["id"]
                    .as_str()
                    .and_then(|id| id.rsplit_once('-')?.1.parse::<u64>().ok())
                    .unwrap_or(u64::MAX);
                while pending.peek().is_some_and(|(anchor, _)| *anchor <= at) {
                    merged.push(pending.next().expect("peeked").1);
                }
                merged.push(row);
            }
            merged.extend(pending.map(|(_, event)| event));
            messages = merged;
        }
        Ok(EventPage {
            messages,
            next_cursor: page.next_cursor,
            older_cursor: page.older_cursor,
        })
    }
}
