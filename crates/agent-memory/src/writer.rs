//! The append-only, fail-open writer.

use crate::config::ArchiveConfig;
use crate::row::Row;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Written,
    Duplicate,
    Spooled,
    Disabled,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Archive {
    pub config: ArchiveConfig,
}

impl Archive {
    pub fn new(config: ArchiveConfig) -> Self {
        Self { config }
    }

    /// Redact, then append `row`. Never fails the caller.
    pub fn append(&self, _row: Row) -> Outcome {
        Outcome::Failed
    }

    /// Append every spooled row. Returns the number drained.
    pub fn drain_spool(&self) -> usize {
        0
    }
}
