//! Staged evidence has no authority until the independent registry commit.
use crate::coordination::digest_bytes;
use crate::delete_recovery::stopped::VerifiedStoppedRuntime;
use crate::{CliContext, CliError, SessionRecord, TmuxRuntimeIdentity, codex_account};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub(crate) mod storage;

const VERSION: &str = "agent-session.deleted-codex-resume.v1";
const LIFETIME: i64 = 24 * 60 * 60;

pub(crate) fn unknown() -> CliError {
    super::refusal("resume-source-unknown")
}

pub(crate) struct Moment {
    pub now: i64,
    pub boot: Option<String>,
}

impl Moment {
    pub(crate) fn current() -> Self {
        #[cfg(target_os = "linux")]
        let boot = crate::linux_boot_id().ok();
        #[cfg(not(target_os = "linux"))]
        let boot = crate::capture_macos_boot_id();
        Self {
            now: crate::coordination::now_epoch(),
            boot,
        }
    }

    fn boot_digest(&self) -> Result<String, CliError> {
        self.boot
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .map(|id| digest_bytes(id.as_bytes()))
            .ok_or_else(unknown)
    }
}

pub(crate) struct Rollout {
    pub provider_root: PathBuf,
    pub relative_path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
}

impl Rollout {
    pub(crate) fn capture(record: &SessionRecord, conversation: &str) -> Option<Self> {
        use nils_provider_resume as provider;
        let root = crate::session_provider_config_dir(record)
            .or_else(|| {
                provider::codex_sessions_root()?
                    .parent()
                    .map(Path::to_owned)
            })?
            .canonicalize()
            .ok()?;
        Self::discover(&root, Path::new(&record.cwd), conversation).map(|(rollout, _)| rollout)
    }

    fn discover(root: &Path, cwd: &Path, conversation: &str) -> Option<(Self, PathBuf)> {
        use crate::send::claude_notice::store::FileStamp;
        use nils_provider_resume as provider;
        use sha2::{Digest, Sha256};
        use std::fs;
        use std::io::{Read, Seek};
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

        if root.canonicalize().ok()? != root {
            return None;
        }
        let sessions = root.join("sessions");
        let mut matches = std::collections::BTreeSet::new();
        let mut budget = provider::CodexResumeScanBudget::from_env();
        if sessions.canonicalize().ok()? != sessions
            || !provider::collect_codex_provider_resume_matches(
                &sessions,
                0,
                conversation,
                &mut matches,
                &mut budget,
            )
            || budget.truncated
            || matches.len() != 1
        {
            return None;
        }
        let path = matches.pop_first()?.path;
        if path.canonicalize().ok()? != path {
            return None;
        }
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        let before = file.metadata().ok()?;
        let stamp = FileStamp::from_metadata(&before)?;
        let meta = provider::read_codex_resumable_session_meta_from_file(&mut file)?;
        if before.nlink() != 1
            || meta.session_id != conversation
            || fs::canonicalize(&meta.cwd).ok()? != fs::canonicalize(cwd).ok()?
        {
            return None;
        }
        file.rewind().ok()?;
        let mut hash = Sha256::new();
        let mut reader = file.take(before.len().checked_add(1)?);
        let mut buffer = [0; 8192];
        let mut bytes = 0;
        loop {
            let read = reader.read(&mut buffer).ok()?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
            bytes += read as u64;
        }
        if bytes != before.len()
            || FileStamp::from_metadata(&reader.get_ref().metadata().ok()?)? != stamp
            || FileStamp::from_metadata(&fs::symlink_metadata(&path).ok()?)? != stamp
        {
            return None;
        }
        Some((
            Self {
                relative_path: path.strip_prefix(root).ok()?.to_owned(),
                provider_root: root.to_owned(),
                bytes,
                sha256: hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
            },
            meta.cwd.into(),
        ))
    }
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Receipt {
    schema_version: String,
    pub receipt_id: String,
    deleted_at_epoch: i64,
    pub expires_at_epoch: i64,
    boot_digest: String,
    provider: String,
    pub conversation_id: String,
    pub source_id: String,
    pub incarnation: String,
    pub generation: u64,
    pub account: String,
    pub revision: u64,
    pub provider_root: PathBuf,
    pub cwd: PathBuf,
    pub tmux_session: String,
    pub current: TmuxRuntimeIdentity,
    pub prior: Vec<TmuxRuntimeIdentity>,
    pub rollout_path: PathBuf,
    pub rollout_bytes: u64,
    pub rollout_sha256: String,
}

pub(crate) fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn normalized(path: &Path, absolute: bool) -> bool {
    !path.as_os_str().is_empty()
        && path.is_absolute() == absolute
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::RootDir))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
        && !path.as_os_str().as_encoded_bytes().contains(&0)
}

impl Receipt {
    pub(crate) fn ensure_source_absent(&self, context: &CliContext) -> Result<(), CliError> {
        // The general scan skips directories without a session document.
        match std::fs::symlink_metadata(crate::session_dir(context, &self.source_id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(unknown()),
        }
    }

    pub(super) fn rollout_cwd(&self) -> Result<PathBuf, CliError> {
        if self.cwd.canonicalize().map_err(|_| unknown())? != self.cwd {
            return Err(unknown());
        }
        let (rollout, cwd) =
            Rollout::discover(&self.provider_root, &self.cwd, &self.conversation_id)
                .ok_or_else(unknown)?;
        if rollout.relative_path != self.rollout_path
            || rollout.bytes != self.rollout_bytes
            || rollout.sha256 != self.rollout_sha256
        {
            return Err(unknown());
        }
        Ok(cwd)
    }

    fn valid(&self) -> bool {
        let identity = |id: &TmuxRuntimeIdentity, prior| {
            id.launch_id.as_deref() == Some(self.incarnation.as_str())
                && id.has_valid_persisted_structure(prior)
        };
        self.schema_version == VERSION
            && uuid(&self.receipt_id)
            && self.deleted_at_epoch > 0
            && self
                .expires_at_epoch
                .checked_sub(self.deleted_at_epoch)
                .is_some_and(|age| (1..=LIFETIME).contains(&age))
            && digest(&self.boot_digest)
            && self.provider == "codex"
            && uuid(&self.conversation_id)
            && crate::validate_id(&self.source_id).is_ok()
            && self.incarnation.len() <= 255
            && crate::validate_id(&self.incarnation).is_ok()
            && self.generation > 0
            && codex_account::validate_account(&self.account).is_ok()
            && self.revision > 0
            && normalized(&self.provider_root, true)
            && normalized(&self.cwd, true)
            && !self.tmux_session.is_empty()
            && !self.tmux_session.contains(char::is_control)
            && identity(&self.current, false)
            && self.prior.iter().all(|id| identity(id, true))
            && normalized(&self.rollout_path, false)
            && self.rollout_bytes > 0
            && digest(&self.rollout_sha256)
    }

    pub(crate) fn check_time(&self, moment: &Moment) -> Result<(), CliError> {
        if !(self.deleted_at_epoch..self.expires_at_epoch).contains(&moment.now)
            || self.boot_digest != moment.boot_digest()?
        {
            return Err(unknown());
        }
        Ok(())
    }
}

/// Only the staging writer can construct this handle. Publishing consumes it.
pub(crate) struct Staged {
    id: String,
    digest: String,
}

impl Staged {
    pub(crate) fn read(self, context: &CliContext) -> Result<(Receipt, String), CliError> {
        Ok((storage::read(context, &self.id, &self.digest)?, self.digest))
    }
}

pub(crate) fn stage(
    context: &CliContext,
    record: &SessionRecord,
    stopped: VerifiedStoppedRuntime,
    rollout: Rollout,
    moment: &Moment,
) -> Result<Staged, CliError> {
    let (resume, agent) = crate::validate_resume_metadata(record).map_err(|_| unknown())?;
    if agent != crate::AgentKind::Codex
        || !matches!(
            codex_account::next_transition_state(record),
            codex_account::NextTransitionState::Absent
        )
    {
        return Err(unknown());
    }
    let (account, revision) =
        codex_account::resume_source_binding(record).map_err(|_| unknown())?;
    let runtime = record.runtime.as_ref().ok_or_else(unknown)?;
    let (current, prior) = stopped.into();
    let receipt = Receipt {
        schema_version: VERSION.into(),
        receipt_id: uuid::Uuid::new_v4().to_string(),
        deleted_at_epoch: moment.now,
        expires_at_epoch: moment.now.checked_add(LIFETIME).ok_or_else(unknown)?,
        boot_digest: moment.boot_digest()?,
        provider: resume.provider.clone(),
        conversation_id: resume.session_id.clone(),
        source_id: record.id.clone(),
        incarnation: runtime.launch_id.clone(),
        generation: runtime.generation,
        account,
        revision,
        provider_root: rollout
            .provider_root
            .canonicalize()
            .map_err(|_| unknown())?,
        cwd: std::fs::canonicalize(&record.cwd).map_err(|_| unknown())?,
        tmux_session: record.tmux_session.clone(),
        current,
        prior,
        rollout_path: rollout.relative_path,
        rollout_bytes: rollout.bytes,
        rollout_sha256: rollout.sha256,
    };
    storage::write(context, receipt)
}
