//! Reviewed consumer prompt hooks behind the trusted Codex dispatcher.
//!
//! Codex trusts a hook by its event, matcher, command text and timeout, never by
//! the executable's content (verified on codex-cli 0.162.1 and 0.180.0). The
//! dispatcher therefore keeps its native trust while this module owns a separate
//! approval for each consumer, and rechecks it before every run. Ordinary setup,
//! repair and doctor never read or write these approvals.

mod delivery;
mod registry;
mod setup;

pub(crate) use delivery::deliver;
pub(crate) use setup::{Request, run as setup};
