//! Shared host operations and bridge machinery for structured sessions.
#[cfg(test)]
pub(crate) mod contract_tests;
pub(crate) mod control;
mod host;
pub(crate) mod send;
pub(crate) mod startup_settle;
pub(crate) mod turn;
pub(crate) mod wake;

pub(crate) use host::{Runtime, SendPreparation, StructuredRuntime, configure, for_record};
pub(crate) use turn::{Readiness, Refusal, SendRefusal};
