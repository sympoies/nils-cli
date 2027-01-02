use super::{PreviewMessages, ProviderPromptSource};
use crate::SessionRecord;
use crate::notice::launch::{self, BoundRow};
use crate::provider_history::{
    HistorySession,
    history_images::native_notices::{Bindings, Decision},
};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Eq, PartialEq)]
struct PathStamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl PathStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::symlink_metadata(path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
                len: metadata.len(),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
                changed: (metadata.ctime(), metadata.ctime_nsec()),
            })
        }
        #[cfg(not(unix))]
        {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs() as i64, d.subsec_nanos() as i64))
                .unwrap_or((0, 0));
            Some(Self {
                device: 0,
                inode: 0,
                len: metadata.len(),
                modified,
                changed: (0, 0),
            })
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NoticeEvidenceStamp {
    ledger_dir: Option<PathStamp>,
    ledger: Option<PathStamp>,
    launch: Option<PathStamp>,
    initial: Option<PathStamp>,
    terminal: Option<PathStamp>,
    clear_card: Option<PathStamp>,
}

impl NoticeEvidenceStamp {
    pub(crate) fn launch_changed(&self, previous: &Self) -> bool {
        self.launch != previous.launch || self.initial != previous.initial
    }

    pub(crate) fn needs_first_frame(&self, dir: &Path) -> bool {
        self.launch.is_some()
            || (self.initial.is_some() && crate::notice::initial_prompt::pending(dir))
    }

    pub(crate) fn read(state: &Path, record: &SessionRecord) -> Self {
        let session_dir = state.join("sessions").join(&record.id);
        let provider_session_id = record
            .provider_resume
            .as_ref()
            .map(|p| p.session_id.as_str());
        Self {
            ledger_dir: PathStamp::read(&state.join("history/claude-notices")),
            ledger: PathStamp::read(&state.join("history/claude-notices/ledger.jsonl")),
            launch: PathStamp::read(&session_dir.join(crate::notice::initial_prompt::NOTICE)),
            initial: PathStamp::read(&session_dir.join(crate::notice::initial_prompt::ORDINARY)),
            terminal: provider_session_id.and_then(|id| {
                PathStamp::read(
                    &session_dir
                        .join("terminal-notices")
                        .join(format!("{id}.jsonl")),
                )
            }),
            clear_card: provider_session_id.and_then(|id| {
                PathStamp::read(&session_dir.join("clear-cards").join(format!("{id}.json")))
            }),
        }
    }
}

/// Scope the ledger lock and directory scan to one cold read or append batch.
/// Ordinary text never needs the ledger.
pub(super) struct PromptEvidence {
    loaded: Option<(HistorySession, Bindings)>,
    pub(super) incomplete: bool,
}

pub(super) struct PromptRow<'a> {
    pub(super) offset: u64,
    pub(super) line: &'a [u8],
    pub(super) value: &'a Value,
}

impl PromptEvidence {
    pub(super) fn new(incomplete: bool) -> Self {
        Self {
            loaded: None,
            incomplete,
        }
    }

    pub(super) fn skip(
        &mut self,
        source: &ProviderPromptSource,
        state: Option<&Path>,
        profile: Option<&str>,
        launch: Option<&BoundRow>,
        messages: &mut PreviewMessages,
        row: PromptRow<'_>,
    ) -> bool {
        let PromptRow {
            offset,
            line,
            value,
        } = row;
        if let Some(binding) = launch
            && (launch::bound_row(binding, offset, line, value)
                || launch::bound_paired_event(binding.paired_event.as_ref(), offset, line)
                || launch::echoes_notice(value, &binding.text))
        {
            return true;
        }
        if !super::row_classes::notice::header_input(value) {
            return false;
        }
        let Some(state) = state else {
            return self.incomplete;
        };
        let (session, notices) = self.loaded.get_or_insert_with(|| {
            Bindings::load_for_source(
                state,
                source.provider.as_str(),
                &source.session_id,
                profile,
                &source.path,
                Instant::now() + Duration::from_secs(2),
            )
        });
        match notices.classify(session, offset, line, value, false) {
            Decision::Notice(row) => {
                if notices
                    .clear_card_binding()
                    .is_some_and(|card| card.offset == offset)
                {
                    messages.bound_card(row.text, row.timestamp);
                }
                true
            }
            Decision::Suppressed => true,
            Decision::Incomplete(_) => {
                self.incomplete = true;
                true
            }
            Decision::Missing => self.incomplete,
        }
    }
}
