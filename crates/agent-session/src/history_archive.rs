//! The history archive record written when a session is archived.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{AgentKind, CliContext, CliError, SessionRecord, display_metadata, provider_history};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ArchivedSession {
    #[serde(default, skip_serializing_if = "ArchivedAccount::is_unknown")]
    pub(crate) account: ArchivedAccount,
    #[serde(default)]
    pub(crate) title_mode: crate::display_metadata::TitleMode,
    pub(crate) schema_version: String,
    pub(crate) history_id: String,
    /// Only the private archive file may contain the verified launch home.
    #[serde(skip_serializing)]
    pub(crate) agy_acp_home: Option<PathBuf>,
    pub(crate) provider: String,
    pub(crate) provider_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) agent_profile: Option<String>,
    /// The managed session id the archive removed, so a later history resume
    /// can restore it. Absent in archives written before it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    /// The model the archived conversation selected and this host verified, so
    /// an exact-ID resume inherits the owner's choice instead of the provider
    /// default, together with the source record's timestamp. The history key is
    /// shared across a conversation's records, so an older conversation
    /// archived last must not replace a newer verified choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agy_acp_model: Option<ArchivedAgyModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) title_state: Option<crate::SessionTitleState>,
    pub(crate) cwd: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) archived_at: String,
    #[serde(default, flatten)]
    pub(crate) hierarchy: crate::lineage::ArchivedLineage,
}

/// A verified agy model choice paired with the timestamp of the source record
/// that selected it, so replacements of a shared history file can compare the
/// choices by when the conversation actually ran under them.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ArchivedAgyModel {
    pub(crate) model: String,
    pub(crate) created_at: String,
}

/// An unbound session is known to use the host login. Missing metadata
/// cannot establish which account the session used.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArchivedAccount {
    #[default]
    Unknown,
    Default,
    Named(String),
}

impl ArchivedAccount {
    pub(crate) fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }

    fn of(record: &SessionRecord) -> Result<Self, CliError> {
        let account = match record.agent.as_str() {
            "agy" => crate::agy::bound(record).map(str::to_owned),
            "claude" => crate::claude_account::account_for_archive(record)?,
            "codex" => crate::codex_account::account_for_archive(record)?,
            _ => return Ok(Self::Unknown),
        };
        Ok(account.map_or(Self::Default, Self::Named))
    }
}

pub(crate) fn prepare_session_archive(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<provider_history::PendingArchive, CliError> {
    let provider_resume = record.provider_resume.as_ref().ok_or_else(|| {
        CliError::data(
            "provider-session-unavailable",
            "session does not have a captured provider session id",
            Some(json!({ "id": record.id })),
        )
    })?;
    let agent_profile = crate::session_agent_profile(record).map(str::to_string);
    let archive = ArchivedSession {
        account: ArchivedAccount::of(record)?,
        title_mode: display_metadata::title_mode(record),
        schema_version: "agent-session.history-archive.v1".to_string(),
        agy_acp_home: provider_history::agy::binding(record).map(|(_, home)| home.to_owned()),
        history_id: provider_history::stable_history_id(
            &provider_resume.provider,
            agent_profile.as_deref(),
            &provider_resume.session_id,
        ),
        provider: provider_resume.provider.clone(),
        provider_session_id: provider_resume.session_id.clone(),
        agent_profile,
        session_id: Some(record.id.clone()),
        title: record.title.clone(),
        // Only a model this launch selected and the host verified counts. The
        // shared settings also hold the model the provider reports running when
        // the owner selected none; inheriting that would report a default as
        // the owner's own choice, and refuse the resume once the host retires
        // it (#5681).
        agy_acp_model: crate::agy::recorded_model(record).map(|model| ArchivedAgyModel {
            model: model.to_owned(),
            created_at: record.created_at.clone(),
        }),
        title_state: record.title_state.clone(),
        cwd: record.cwd.clone(),
        created_at: record.created_at.clone(),
        updated_at: record.updated_at.clone(),
        archived_at: jiff::Timestamp::now().to_string(),
        hierarchy: crate::lineage::ArchivedLineage::of(record),
    };
    provider_history::write_archive(
        &provider_history::archive_root(&context.state_dir),
        &archive,
    )
    .map_err(|_| {
        CliError::runtime(
            "history-archive-write-failed",
            "failed to write session archive metadata",
            Some(json!({ "id": record.id })),
        )
    })
}

/// Broker state is resolved on the destination host and never serialized.
pub(crate) enum ResumeAccount {
    Claude(String, PathBuf),
    Codex(String),
}

impl ResumeAccount {
    pub(crate) fn prepare(
        agent: AgentKind,
        account: ArchivedAccount,
        profile_dir: Option<&Path>,
    ) -> Result<Option<Self>, CliError> {
        let ArchivedAccount::Named(name) = account else {
            return Ok(None);
        };
        let unavailable = || {
            CliError::unavailable(
                "history-resume-account-unavailable",
                "the archived account is unavailable on this machine",
                None,
            )
        };
        match agent {
            AgentKind::Claude => {
                let inventory =
                    crate::claude_account::list_accounts().map_err(|_| unavailable())?;
                if !inventory.accounts.iter().any(|entry| entry.account == name) {
                    return Err(unavailable());
                }
                let dir = crate::claude_account::materialize(&name).map_err(|_| unavailable())?;
                if profile_dir.is_some_and(|profile| profile != dir) {
                    return Err(unavailable());
                }
                Ok(Some(Self::Claude(name, dir)))
            }
            AgentKind::Codex => {
                crate::codex_account::ensure_listed(&name).map_err(|_| unavailable())?;
                Ok(Some(Self::Codex(name)))
            }
            _ => Err(unavailable()),
        }
    }

    pub(crate) fn claude_dir(&self) -> Option<&Path> {
        match self {
            Self::Claude(_, dir) => Some(dir),
            Self::Codex(_) => None,
        }
    }

    pub(crate) fn bind(self, record: &mut SessionRecord) -> Result<(), CliError> {
        match self {
            Self::Claude(name, dir) => {
                crate::claude_account::bind_prepared_initial(record, &name, "explicit", &dir)
            }
            Self::Codex(name) => crate::codex_account::set_initial_binding_with_source(
                record,
                Some(&name),
                Some("explicit"),
            ),
        }
    }
}
