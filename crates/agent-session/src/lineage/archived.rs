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

    pub(crate) fn role(&self) -> Option<&str> {
        self.role.as_deref()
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
/// session in its signed stop proof. Every proof carries it; all three are
/// `null` for a root without a role.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MovedLineage {
    opener: Option<SessionRef>,
    parent: Option<SessionRef>,
    role: Option<String>,
}

impl MovedLineage {
    /// What `record` passes on to the session that continues it on another
    /// host.
    pub(crate) fn of(record: &SessionRecord) -> Self {
        let lineage = record.lineage.as_ref();
        Self {
            opener: lineage.and_then(|lineage| lineage.opener.clone()),
            parent: lineage.and_then(|lineage| lineage.parent.clone()),
            role: record.role.clone(),
        }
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

/// The lineage of a moved session: the source's opener, parent and role
/// (`moved`) replace the start's, while the work and launch origin stay as the
/// start resolved them. A Console-relayed move resolves none.
pub(crate) fn moved_start(
    moved: crate::InitialLineage,
    started: Option<crate::InitialLineage>,
) -> crate::InitialLineage {
    match started {
        Some(started) => crate::InitialLineage {
            seed: moved.seed,
            role: moved.role,
            ..started
        },
        None => moved,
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

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn moved(value: serde_json::Value) -> MovedLineage {
        serde_json::from_value(value).unwrap()
    }

    fn reference() -> serde_json::Value {
        json!({"machine": "host-a", "session_id": "lead", "session_created_at": "2026-01-01T00:00:00Z"})
    }

    #[test]
    fn a_moved_lineage_validates_its_references_and_role() {
        let bad_time = moved(json!({"opener": null, "role": null, "parent":
            {"machine": "host-a", "session_id": "lead", "session_created_at": "yesterday"}}));
        assert_eq!(
            bad_time.restore("host-b").unwrap_err().into_inner().code,
            "lineage-invalid"
        );
        let bad_id = moved(
            json!({"opener": {"machine": "host-a", "session_id": "../escape",
            "session_created_at": "2026-01-01T00:00:00Z"}, "parent": null, "role": null}),
        );
        assert_eq!(
            bad_id.restore("host-b").unwrap_err().into_inner().code,
            "lineage-invalid"
        );
        let bad_role = moved(json!({"opener": null, "parent": null, "role": "not a role"}));
        assert_eq!(
            bad_role.restore("host-b").unwrap_err().into_inner().code,
            "role-invalid"
        );
        // A plain root moves as a root.
        let root = MovedLineage::default().restore("host-b").unwrap();
        assert_eq!(root.seed.parent(), None);
        assert_eq!(root.role, None);
    }

    #[test]
    fn a_moved_lineage_replaces_only_the_starts_parent_opener_and_role() {
        let moved =
            moved(json!({"opener": reference(), "parent": reference(), "role": "reviewer"}))
                .restore("host-b")
                .unwrap();
        // A Console-relayed move resolved nothing of its own.
        assert_eq!(moved_start(moved.clone(), None), moved);
        let work = crate::lineage::WorkRequest::from_flags(None, &["example/repo#7".into()], false)
            .unwrap()
            .resolve(None);
        let started = crate::InitialLineage {
            seed: LineageSeed::root(
                "host-b",
                super::super::STARTER_OPERATOR,
                super::super::VIA_CLI,
            ),
            origin: crate::origin::Fields::default(),
            work: work.clone(),
            role: None,
        };
        let merged = moved_start(moved.clone(), Some(started));
        assert_eq!(merged.seed, moved.seed);
        assert_eq!(merged.role.as_deref(), Some("reviewer"));
        assert_eq!(merged.work, work);
    }
}
