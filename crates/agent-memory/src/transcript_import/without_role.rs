//! Counts of the conversations whose session has no role. Nothing of them is
//! stored, so without these counts nobody would see that they exist.

use std::collections::{BTreeMap, HashSet};

use super::{Harness, Row};
use crate::Cls;

#[derive(Debug, Default)]
pub struct WithoutRole {
    /// Keyed by `(harness, YYYY-MM)`.
    pub months: BTreeMap<(String, String), WithoutRoleMonth>,
    /// The prompts so far. A fork can hold the same one again.
    prompts: HashSet<(String, String)>,
}

#[derive(Debug, Default)]
pub struct WithoutRoleMonth {
    conversations: HashSet<String>,
    pub prompts: usize,
    /// Prompts that no role would make storable, because the Claude Code
    /// version writes nothing that shows a copy.
    pub old_version_prompts: usize,
}

impl WithoutRole {
    /// Each conversation is one transcript, also when it has several files.
    pub fn transcripts(&self) -> usize {
        let months = self.months.iter();
        let all = months.flat_map(|((harness, _), month)| {
            let conversations = month.conversations.iter();
            conversations.map(move |conversation| (harness, conversation))
        });
        all.collect::<HashSet<_>>().len()
    }

    /// Count a row that the reader kept.
    pub(super) fn add(&mut self, row: &Row) {
        let conversation = row.provider_session_id.as_deref().unwrap_or_default();
        let id = row.provider_msg_id.as_ref().unwrap_or(&row.id).clone();
        let new = row.cls != Cls::Final && self.prompts.insert((row.harness.clone(), id));
        let month = self.month(&row.harness, &row.ts, conversation);
        month.prompts += usize::from(new);
    }

    /// Count a prompt that the reader dropped because of its version.
    pub(super) fn add_old(&mut self, harness: Harness, ts: &str, conversation: &str) {
        let month = self.month(harness.name(), ts, conversation);
        month.old_version_prompts += 1;
    }

    fn month(&mut self, harness: &str, ts: &str, conversation: &str) -> &mut WithoutRoleMonth {
        let key = (harness.to_owned(), ts[..7].to_owned());
        let month = self.months.entry(key).or_default();
        month.conversations.insert(conversation.to_owned());
        month
    }
}

impl WithoutRoleMonth {
    pub fn transcripts(&self) -> usize {
        self.conversations.len()
    }
}
