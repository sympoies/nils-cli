//! Conversation archive v1: an append-only record of what the user said and
//! what the agent finally answered, per turn.
//!
//! The contract lives in `docs/specs/conversation-archive-v1.md`. This crate
//! owns the row schema, the dedup key, the redacting append-only writer with a
//! fail-open spool, hook-payload capture, the reader and the monthly close.

pub mod batch;
pub mod capture;
pub mod close;
pub mod config;
pub mod key;
mod lock;
pub mod read;
pub mod redaction;
pub mod removed;
pub mod row;
pub mod transcript_import;
pub mod writer;
mod zstd;

pub use capture::SessionContext;
pub use config::ArchiveConfig;
pub use row::{Cls, Row, Source, Speaker};
pub use writer::{Archive, Outcome};
