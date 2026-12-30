//! A `notice-batch-v1` submission is one provider row but one history row per item.
//!
//! Expansion runs on a finished page, so every cursor still names the physical
//! provider row and a batch is never split across pages. A page therefore holds
//! up to `notice::batch::MAX_ITEMS - 1` rows more than its requested limit.
use super::*;

pub(in super::super) fn expand_rows(messages: &mut Vec<HistoryMessage>) {
    let expanded: Vec<Option<Vec<crate::notice::batch::Row>>> = messages
        .iter()
        .map(|message| crate::notice::batch::expand(&message.text))
        .collect();
    if expanded.iter().all(Option::is_none) {
        return;
    }
    let mut rows = Vec::with_capacity(messages.len());
    for (message, items) in std::mem::take(messages).into_iter().zip(expanded) {
        let Some(items) = items else {
            rows.push(message);
            continue;
        };
        for (index, item) in items.into_iter().enumerate() {
            let id = format!("{}.{index}", message.id);
            let parts = message.parts.as_ref().map(|parts| {
                parts
                    .iter()
                    .map(|part| match part {
                        history_parts::HistoryPart::Text { text, .. } if *text == message.text => {
                            history_parts::HistoryPart::Text {
                                id: id.clone(),
                                timestamp: Some(item.timestamp.clone()),
                                text: item.text.clone(),
                                author: (message.role == "user").then_some(TextAuthor::Added),
                                presentation: None,
                            }
                        }
                        other => other.clone(),
                    })
                    .collect()
            });
            rows.push(HistoryMessage {
                id,
                text: item.text,
                author: (message.role == "user").then_some(Author::Uniform(TextAuthor::Added)),
                timestamp: Some(item.timestamp),
                parts,
                ..message.clone()
            });
        }
    }
    *messages = rows;
}

#[cfg(test)]
mod tests;
