//! Clap argument types for `agent-session lineage`.

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueHint};
use nils_common::cli_contract::OutputFormat;

#[derive(Debug, Args)]
pub struct LineageArgs {
    #[command(subcommand)]
    pub command: LineageCommand,
}

#[derive(Debug, Subcommand)]
pub enum LineageCommand {
    /// Change a session's parent; the session that opened it is kept.
    Adopt(LineageAdoptArgs),
    /// Convert v1 lineage records in this state directory to v2.
    Migrate(crate::lineage::MigrateArgs),
}

#[derive(Debug, Args)]
pub struct LineageAdoptArgs {
    /// Session to adopt.
    #[arg(value_name = "CHILD")]
    pub child: String,

    /// The steward session. Inside a managed session it must be that session.
    #[arg(long, value_name = "SESSION", required_unless_present = "clear")]
    pub by: Option<String>,

    /// The steward's machine, for a steward on another machine. Requires
    /// --by-created-at.
    #[arg(long, value_name = "MACHINE", requires_all = ["by", "by_created_at"])]
    pub by_machine: Option<String>,

    /// The steward's creation time, for a steward on another machine.
    /// Requires --by-machine.
    #[arg(long, value_name = "TIMESTAMP", requires_all = ["by", "by_machine"])]
    pub by_created_at: Option<String>,

    /// Remove the parent; the session becomes a root.
    #[arg(long, conflicts_with = "by")]
    pub clear: bool,

    /// Expected current parent revision (0 when the parent never changed).
    #[arg(long)]
    pub if_revision: Option<u64>,

    /// Private capability file; defaults to AGENT_SESSION_CAPABILITY_FILE.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}
