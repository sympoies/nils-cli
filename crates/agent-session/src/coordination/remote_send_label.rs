//! Label expectation carried by a federated send and compared by the destination daemon.
use serde::{Deserialize, Serialize};

use crate::metadata::send_labels::Label;
use crate::{CliError, SessionRecord};

/// Owned wire form of a send label precondition.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Expectation {
    key: String,
    value: String,
}

impl Expectation {
    /// Only a first-hand session send carries a precondition.
    pub(super) fn sendable(&self, session_origin: bool, derived: bool) -> bool {
        session_origin && !derived && Label::from_parts(&self.key, &self.value).is_ok()
    }

    /// The caller holds the destination record lock until the registry save commits.
    /// The recipient must be the exact session the label writer locks.
    pub(super) fn admit(&self, record: &SessionRecord, exact_id: &str) -> Result<(), CliError> {
        if record.id != exact_id {
            return Err(CliError::data(
                "message-not-found",
                "label-guarded recipient requires an exact session id",
                None,
            ));
        }
        Label::from_parts(&self.key, &self.value)?.check(record)
    }
}
