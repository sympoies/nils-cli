//! Store shapes that no current writer produces are refused by name.
//!
//! A refused store is never skipped, upgraded or rewritten, so no record can be
//! lost silently; the operator sees which shape must be migrated.
use serde_json::json;

use super::{delegation, store_corrupt};
use crate::CliError;

/// A registry written by a release that predates the current fence ladder.
pub(super) const REGISTRY_V2: &str = "agent-session.coordination-registry.v2";
/// A journal written by a release that predates the current schema ladder.
pub(super) const JOURNAL_V1: &str = "agent-session.federation-journal.v1";

pub(super) fn require_supported(version: &str) -> Result<(), CliError> {
    if delegation::registry_version_supported(version) {
        return Ok(());
    }
    if version == REGISTRY_V2 {
        return Err(CliError::runtime(
            "coordination-registry-retired-shape",
            "coordination registry uses a retired schema; it was left untouched and must be migrated before this release can read it",
            Some(json!({"shape": version})),
        ));
    }
    Err(store_corrupt())
}

pub(super) fn retired_journal_error(shape: &str) -> CliError {
    CliError::runtime(
        "federation-journal-retired-shape",
        "federation journal uses a retired schema; it was left untouched and must be migrated before this release can read it",
        Some(json!({"shape": shape})),
    )
}

#[cfg(test)]
#[path = "registry_retired_shape_tests.rs"]
mod registry_tests;
