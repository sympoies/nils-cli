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
    #[allow(dead_code)] // Guarded deletion and admission supply fresh observations in #5315.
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

#[derive(Deserialize, Serialize)]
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

fn uuid(value: &str) -> bool {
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

#[allow(dead_code)] // Called only after guarded stop verification in the deletion slice of #5315.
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
