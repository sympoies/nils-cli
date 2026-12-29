//! User audio is projected after paging. Only the row identity is cached.
use super::*;
use std::os::unix::ffi::OsStrExt;

mod candidates;
mod sniff;
use Refusal::*;
use candidates::candidates;
use selector::Selector;

const MAX_AUDIO: usize = 16;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct HistoryAudio {
    id: String,
    original_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mime: Option<String>,
}

pub(crate) struct AudioBytes {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

pub(crate) enum Refusal {
    NotFound,
    Deleted,
    Outside,
    Unsupported,
    TooLarge,
    Changed,
}

// Only a proven user row supplies a role header. Unknown selectors have none.
pub(crate) enum AudioReadError {
    Unknown,
    User(Refusal),
}

pub(in crate::provider_history) fn row_identity(
    human: bool,
    text: &str,
    value: &Value,
) -> Option<String> {
    (human && text.contains('/')).then(|| row_key(value))
}

fn eligible(message: &HistoryMessage) -> bool {
    message.role == "user" && message.human_prompt && message.row_class.is_none()
}

// Keep independent tags within the existing 32 hex digits. A different
// row/position is an unknown ID, a different file at that position is stale.
fn row_tag(segment: &str, offset: u64, index: usize, row: &str, path: &Path) -> String {
    let digest = digest_parts(&[
        b"audio",
        segment.as_bytes(),
        &offset.to_be_bytes(),
        &(index as u64).to_be_bytes(),
        row.as_bytes(),
        path.as_os_str().as_bytes(),
    ]);
    digest[7..23].to_owned()
}

fn file_tag(path: &Path, meta: &fs::Metadata) -> String {
    let digest = digest_parts(&[
        path.as_os_str().as_bytes(),
        &meta.len().to_be_bytes(),
        &meta.mtime().to_be_bytes(),
        &meta.mtime_nsec().to_be_bytes(),
        &meta.dev().to_be_bytes(),
        &meta.ino().to_be_bytes(),
        &meta.ctime().to_be_bytes(),
        &meta.ctime_nsec().to_be_bytes(),
    ]);
    digest[7..23].to_owned()
}

struct Source {
    file: fs::File,
    len: u64,
    tag: String,
}

impl Source {
    fn open(owner: &mut UploadOwnership<'_>, path: &Path) -> Result<Self, Refusal> {
        if path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(Outside);
        }
        let (root, relative) = owner.attachment_root(path).map_err(|_| Outside)?;
        let file = open_beneath_root(&root, &relative).map_err(|err| match err {
            ImageReadError::Deleted => Deleted,
            _ => Outside,
        })?;
        let meta = file.metadata().map_err(|_| Outside)?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(Outside);
        }
        let canonical: PathBuf = root.components().chain(relative.components()).collect();
        Ok(Self {
            file,
            len: meta.len(),
            tag: file_tag(&canonical, &meta),
        })
    }

    fn mime(&self) -> Result<&'static str, Refusal> {
        if self.len > MAX_BYTES {
            return Err(TooLarge);
        }
        sniff::audio(&self.file, self.len).ok_or(Unsupported)
    }
}

impl HistoryCatalog {
    pub(in crate::provider_history) fn project_audio_references(
        &self,
        session: &HistorySession,
        messages: &mut [HistoryMessage],
    ) {
        let mut owner = UploadOwnership::new(self, session);
        let segment = segment_key(session);
        for message in messages.iter_mut().filter(|m| eligible(m)) {
            let Some(row) = &message.audio_row else {
                continue;
            };
            let offset = message.paging_offset;
            for (index, path) in candidates(&message.text).into_iter().enumerate() {
                let source = Source::open(&mut owner, &path).ok();
                let tag = source
                    .as_ref()
                    .map_or("0000000000000000", |s| s.tag.as_str());
                let digest = row_tag(&segment, offset, index, row, &path) + tag;
                let mime = source.as_ref().and_then(|s| s.mime().ok());
                let original_name = source
                    .as_ref()
                    .and_then(|_| owner.owned_original_name(&path))
                    .or_else(|| {
                        crate::attachment_filename::sanitize_download_filename(path.to_str()?)
                    })
                    .unwrap_or_else(|| "audio".into());
                message.audio.push(HistoryAudio {
                    id: selector::format_id(&segment, offset, index, &digest),
                    original_name,
                    bytes: source.filter(|_| mime.is_some()).map(|s| s.len),
                    mime: mime.map(str::to_owned),
                });
            }
        }
    }

    fn audio_row(
        &self,
        history: &str,
        selector: &Selector<'_>,
    ) -> Option<(HistorySession, HistoryMessage)> {
        let session = selector.session(self, history).ok().or_else(|| {
            // Bound agy transcripts are in the catalog, outside incremental segments.
            let snapshot = self.snapshot();
            snapshot.sessions.iter().find(|s| {
                s.id == history && s.agy_session_id.is_some() && segment_key(s) == selector.segment
            })?;
            self.resolve_fresh(history)
                .ok()
                .filter(|s| s.agy_session_id.is_some() && segment_key(s) == selector.segment)
        })?;
        if session.provider == "codex"
            && nils_provider_resume::read_codex_resumable_session_meta(&session.transcript_path)
                .is_none_or(|meta| meta.session_id != session.provider_session_id)
        {
            return None;
        }
        let line = selector.line(&session).ok()?;
        let notices = native_notices::Bindings::load(
            self.session_state_dir.as_deref(),
            &session,
            Instant::now() + MESSAGE_SCAN_MAX_DURATION,
            &self.history_reads.live_notices,
        )
        .ok()?;
        let mut rows = Vec::new();
        push_reverse_message(
            &session,
            line.strip_suffix(b"\n").unwrap_or(&line),
            selector.offset,
            &mut rows,
            false,
            &notices,
        );
        notices.check().ok()?;
        let message = rows.pop().filter(eligible)?;
        Some((session, message))
    }

    pub(crate) fn audio(&self, history: &str, id: &str) -> Result<AudioBytes, AudioReadError> {
        use AudioReadError::{Unknown, User};
        if id.len() > 96 {
            return Err(Unknown);
        }
        let selector = Selector::parse(id).map_err(|_| Unknown)?;
        let index = selector
            .source
            .parse::<usize>()
            .ok()
            .filter(|i| *i < MAX_AUDIO)
            .ok_or(Unknown)?;
        if selector::format_id(selector.segment, selector.offset, index, selector.digest) != id {
            return Err(Unknown);
        }
        let (session, message) = self.audio_row(history, &selector).ok_or(Unknown)?;
        let path = candidates(&message.text)
            .into_iter()
            .nth(index)
            .ok_or(User(NotFound))?;
        let row = message.audio_row.as_deref().ok_or(User(NotFound))?;
        let tag = row_tag(selector.segment, selector.offset, index, row, &path);
        let expected = selector.digest.strip_prefix(&tag).ok_or(User(NotFound))?;
        let mut source =
            Source::open(&mut UploadOwnership::new(self, &session), &path).map_err(User)?;
        if expected != source.tag {
            return Err(User(Changed));
        }
        let mime = source.mime().map_err(User)?;
        let mut bytes = Vec::with_capacity(source.len as usize);
        source
            .file
            .by_ref()
            .take(source.len + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| User(Changed))?;
        // Reopen with a new ownership snapshot to catch revoke, unlink and
        // rename during the read, even when the original descriptor survived.
        let current =
            Source::open(&mut UploadOwnership::new(self, &session), &path).map_err(User)?;
        if bytes.len() as u64 != source.len || current.tag != expected {
            return Err(User(Changed));
        }
        Ok(AudioBytes { bytes, mime })
    }
}
