//! The lineage and role a session passes on when another session continues
//! it: a history archive for a history resume, and the signed stop proof of
//! a resume-move (`session-lineage-work-v2`, "Resume").

use serde::{Deserialize, Serialize};

use super::{LineageSeed, SessionRef};
use crate::{CliError, SessionRecord};

/// Flattened into the history archive record: `lineage` and `role`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub(crate) struct ArchivedLineage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lineage: Option<ArchivedRefs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct ArchivedRefs {
    opener: Option<SessionRef>,
    parent: Option<SessionRef>,
}

impl ArchivedLineage {
    /// What `record` passes on to a session that later resumes its history.
    pub(crate) fn of(record: &SessionRecord) -> Self {
        Self {
            lineage: record.lineage.as_ref().map(|lineage| ArchivedRefs {
                opener: lineage.opener.clone(),
                parent: lineage.parent.clone(),
            }),
            role: record.role.clone(),
        }
    }

    /// The lineage of a history resume on `machine`: the archived opener,
    /// parent and role, under the same coordinator rule as a start.
    pub(crate) fn restore(&self, machine: &str) -> Result<crate::InitialLineage, CliError> {
        let (opener, parent) = self
            .lineage
            .clone()
            .map_or((None, None), |refs| (refs.opener, refs.parent));
        restore(machine, super::VIA_HTTP, opener, parent, self.role.clone())
    }
}

/// The parent, opener and role a resume-move carries from the stopped source
/// session in its signed stop proof.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MovedLineage {
    opener: Option<SessionRef>,
    parent: Option<SessionRef>,
    role: Option<String>,
}

impl MovedLineage {
    /// What `record` passes on to the session that continues it on another
    /// host; `None` for a record without lineage or role.
    pub(crate) fn of(record: &SessionRecord) -> Option<Self> {
        let lineage = record.lineage.as_ref();
        (lineage.is_some() || record.role.is_some()).then(|| Self {
            opener: lineage.and_then(|lineage| lineage.opener.clone()),
            parent: lineage.and_then(|lineage| lineage.parent.clone()),
            role: record.role.clone(),
        })
    }

    /// The lineage of the moved session on `machine`. The references and
    /// role are validated as a create body's are.
    pub(crate) fn restore(&self, machine: &str) -> Result<crate::InitialLineage, CliError> {
        let checked =
            |reference: &Option<SessionRef>| reference.clone().map(super::checked_ref).transpose();
        restore(
            machine,
            super::VIA_CLI,
            checked(&self.opener)?,
            checked(&self.parent)?,
            super::role_from_request(self.role.as_deref())?,
        )
    }
}

/// A session that continues another keeps its opener, parent and role, under
/// the same coordinator rule as a start.
fn restore(
    machine: &str,
    via: &str,
    opener: Option<SessionRef>,
    parent: Option<SessionRef>,
    role: Option<String>,
) -> Result<crate::InitialLineage, CliError> {
    super::require_root_for_role(role.as_deref(), parent.is_some())?;
    Ok(crate::InitialLineage {
        seed: LineageSeed::restored(machine, via, opener, parent),
        origin: crate::origin::Fields::default(),
        work: None,
        role,
    })
}
