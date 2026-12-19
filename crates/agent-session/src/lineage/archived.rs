//! The lineage and role a history archive keeps, so a history resume restores
//! them (`session-lineage-work-v2`, "Resume").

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
        super::require_root_for_role(self.role.as_deref(), parent.is_some())?;
        Ok(crate::InitialLineage {
            seed: LineageSeed::restored(machine, opener, parent),
            origin: crate::origin::Fields::default(),
            work: None,
            role: self.role.clone(),
        })
    }
}
