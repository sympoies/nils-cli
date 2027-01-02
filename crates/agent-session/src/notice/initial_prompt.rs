//! One private launch receipt, advanced by delivery and by bounded transcript reads.
use super::launch::{BoundRow, Lookup};
use crate::send::claude_notice::{Launch, runtime::private_read, sha256};
use crate::{CliContext, CliError, SessionRecord};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::Path;

pub(crate) const NOTICE: &str = "launch-notice.json";
pub(crate) const ORDINARY: &str = "initial-prompt.json";
const SCHEMA: &str = "agent-session.initial-prompt.v1";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    // A launch notice can prove display intent without recording delivery.
    #[default]
    #[serde(skip)]
    NoticeOnly,
    Prepared,
    Submitted,
    Accepted,
    Rejected,
}

impl State {
    fn notice_only(&self) -> bool {
        *self == Self::NoticeOnly
    }
}

// An explicit null is not an absent lifecycle field.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    schema_version: Option<String>,
    pub(super) launch: Launch,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    provider: Option<String>,
    pub(super) provider_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    pub(super) bytes: usize,
    pub(super) sha256: String,
    #[serde(default, skip_serializing_if = "State::notice_only")]
    state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_sha256: Option<String>,
}

fn unavailable() -> CliError {
    CliError::runtime(
        "launch-notice-unavailable",
        "initial prompt binding unavailable",
        None,
    )
}

// Receipt writes replace the file. Lock the stable session directory instead of
// its old inode, independently of session record locks already held by capture.
fn lock(dir: &Path, blocking: bool) -> Result<File, CliError> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)
        .map_err(|_| unavailable())?;
    if blocking {
        file.lock().map_err(|_| unavailable())?;
    } else {
        file.try_lock().map_err(|_| unavailable())?;
    }
    Ok(file)
}

pub(super) fn supported(record: &SessionRecord) -> bool {
    match (record.agent.as_str(), &record.provider_resume) {
        ("claude", Some(p)) => {
            p.provider == "claude" && p.capture_method == "claude-explicit-session-id"
        }
        ("codex", None) => true,
        _ => false,
    }
}

pub(crate) fn prepare(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
    notice: bool,
) -> Result<(), CliError> {
    let provider_session_id = record
        .provider_resume
        .as_ref()
        .map(|p| p.session_id.clone());
    let (kind, source) = if notice {
        let parsed = super::parse_notice(text).ok_or_else(|| {
            CliError::runtime("launch-notice-invalid", "invalid initial notice", None)
        })?;
        (
            Some(parsed.metadata.kind().into()),
            Some(parsed.metadata.source().into()),
        )
    } else {
        (None, None)
    };
    let receipt = Receipt {
        schema_version: Some(SCHEMA.into()),
        launch: Launch::from_record(record)?,
        provider: Some(record.agent.clone()),
        provider_session_id,
        kind,
        source,
        bytes: text.len(),
        sha256: sha256(text.as_bytes()),
        state: State::Prepared,
        offset: None,
        row_sha256: None,
    };
    receipt.write(&crate::session_dir(context, &record.id))
}

impl Receipt {
    fn write(&self, dir: &Path) -> Result<(), CliError> {
        let file = if self.kind.is_some() {
            NOTICE
        } else {
            ORDINARY
        };
        crate::write_private_file(
            &dir.join(file),
            &serde_json::to_vec(self).map_err(|_| unavailable())?,
        )
    }

    pub(super) fn read(dir: &Path) -> Result<Option<Self>, CliError> {
        let notice = dir.join(NOTICE).try_exists().map_err(|_| unavailable())?;
        let ordinary = dir.join(ORDINARY).try_exists().map_err(|_| unavailable())?;
        if notice == ordinary {
            return Ok(None);
        }
        let path = dir.join(if notice { NOTICE } else { ORDINARY });
        let bytes = private_read(&path, 4096).map_err(|_| unavailable())?;
        let invalid = || {
            CliError::runtime(
                "launch-notice-invalid",
                "invalid initial prompt binding",
                None,
            )
        };
        let receipt: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        match (&receipt.schema_version, &receipt.provider, receipt.state) {
            (None, None, State::NoticeOnly) if notice => {}
            (_, _, State::NoticeOnly) => return Err(invalid()),
            (Some(schema), Some(_), _) if schema != SCHEMA => return Ok(None),
            (Some(_), Some(_), _) => {}
            _ => return Err(invalid()),
        }
        if receipt.kind.is_some() != notice
            || receipt.source.is_some() != notice
            || (receipt.state == State::Accepted) != receipt.offset.is_some()
            || receipt.offset.is_some() != receipt.row_sha256.is_some()
        {
            return Ok(None);
        }
        Ok(Some(receipt))
    }

    // Notice-only evidence relies on the owning session's provider check.
    pub(super) fn matches_provider(&self, provider: &str) -> bool {
        self.provider.as_deref().is_none_or(|p| p == provider)
    }

    pub(super) fn matches_metadata(&self, text: &str) -> bool {
        self.kind.is_none()
            || super::parse_notice(text).is_some_and(|parsed| {
                Some(parsed.metadata.kind()) == self.kind.as_deref()
                    && Some(parsed.metadata.source()) == self.source.as_deref()
            })
    }

    pub(super) fn eligible(&self) -> bool {
        self.state == State::Submitted
            || (self.kind.is_some() && matches!(self.state, State::NoticeOnly | State::Accepted))
    }

    pub(super) fn resolve(mut self, dir: &Path, row: Option<BoundRow>) -> Lookup<BoundRow> {
        if self.state == State::NoticeOnly {
            return row.map_or(Lookup::Missing, Lookup::Found);
        }
        if self.state == State::Submitted {
            let Ok(_guard) = lock(dir, false) else {
                return Lookup::Incomplete;
            };
            let Ok(Some(current)) = Self::read(dir) else {
                return Lookup::Incomplete;
            };
            if current != self {
                return Lookup::Incomplete;
            }
            if let Some(binding) = &row {
                self.state = State::Accepted;
                self.offset = Some(binding.offset);
                self.row_sha256 = Some(binding.row_sha256.clone());
            } else {
                self.state = State::Rejected;
            }
            if self.write(dir).is_err() {
                return Lookup::Incomplete;
            }
        }
        match row {
            Some(binding)
                if self.kind.is_some()
                    && self.offset == Some(binding.offset)
                    && self.row_sha256.as_ref() == Some(&binding.row_sha256) =>
            {
                Lookup::Found(binding)
            }
            _ => Lookup::Missing,
        }
    }
}

pub(super) fn pin(context: &CliContext, record: &SessionRecord, id: &str) -> Result<(), CliError> {
    if record.agent != "codex" || id.is_empty() {
        return Ok(());
    }
    let dir = crate::session_dir(context, &record.id);
    if !dir.join(NOTICE).is_file() && !dir.join(ORDINARY).is_file() {
        return Ok(());
    }
    let _guard = lock(&dir, true)?;
    if let Some(mut receipt) = Receipt::read(&dir)?
        && receipt.matches_provider("codex")
        && receipt.provider_session_id.is_none()
        && receipt.launch == Launch::from_record(record)?
        && matches!(
            receipt.state,
            State::NoticeOnly | State::Prepared | State::Submitted
        )
    {
        receipt.provider_session_id = Some(id.to_owned());
        receipt.write(&dir)?;
    }
    Ok(())
}

pub(crate) fn pending(dir: &Path) -> bool {
    matches!(Receipt::read(dir),Ok(Some(receipt)) if receipt.state == State::Submitted)
}

pub(crate) fn submitted(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
    notice: bool,
) -> Result<(), CliError> {
    let dir = crate::session_dir(context, &record.id);
    let _guard = lock(&dir, true)?;
    let mut receipt = Receipt::read(&dir)?.ok_or_else(unavailable)?;
    if receipt.state != State::Prepared
        || receipt.launch != Launch::from_record(record)?
        || !receipt.matches_provider(&record.agent)
        || receipt.kind.is_some() != notice
        || receipt.bytes != text.len()
        || receipt.sha256 != sha256(text.as_bytes())
        || !receipt.matches_metadata(text)
    {
        return Err(unavailable());
    }
    receipt.state = State::Submitted;
    receipt.write(&dir)
}
