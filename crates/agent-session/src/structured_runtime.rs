//! Shared host operations and bridge machinery for structured sessions.
#[cfg(test)]
pub(crate) mod contract_tests;
pub(crate) mod control;
pub(crate) mod delivery;
mod host;

pub(crate) fn ensure_terminal_writable(
    record: &crate::SessionRecord,
) -> Result<(), crate::CliError> {
    if crate::claude_structured::is_ours(record) {
        return Err(crate::claude_structured::read_only());
    }
    crate::agy::ensure_terminal_writable(record)
}
pub(crate) mod send;
pub(crate) mod startup_settle;
pub(crate) mod turn;
pub(crate) mod wake;

pub(crate) use host::{Runtime, SendPreparation, StructuredRuntime, configure, for_record};
pub(crate) use turn::{Readiness, Refusal, SendRefusal};
