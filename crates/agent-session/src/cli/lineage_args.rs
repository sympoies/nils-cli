//! Clap argument types for `agent-session lineage`.

use clap::{Args, Subcommand};

#[derive(Debug, Args)]
pub struct LineageArgs {
    #[command(subcommand)]
    pub command: LineageCommand,
}

#[derive(Debug, Subcommand)]
pub enum LineageCommand {
    /// Change a session's parent; the session that opened it is kept.
    SetParent(crate::lineage::SetParentArgs),
    /// Convert v1 lineage records in this state directory to v2.
    Migrate(crate::lineage::MigrateArgs),
}
