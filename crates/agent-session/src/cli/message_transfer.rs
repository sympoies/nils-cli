//! Arguments for `message transfer`.
use std::path::PathBuf;

use clap::{Args, ValueHint};
use nils_common::cli_contract::OutputFormat;

#[derive(Debug, Args)]
pub struct MessageTransferArgs {
    /// Exact id of the stopped source session.
    #[arg(long)]
    pub from: String,
    /// Exact runtime incarnation of the stopped source.
    #[arg(long, value_name = "INCARNATION")]
    pub from_incarnation: String,
    /// Exact id of the live successor session.
    #[arg(long)]
    pub to: String,
    /// Exact runtime incarnation of the successor.
    #[arg(long, value_name = "INCARNATION")]
    pub to_incarnation: String,
    /// Successor machine, when it is not this one. The local daemon delivers.
    #[arg(long)]
    pub to_machine: Option<String>,
    /// Override the tmux executable used to prove the source stopped.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,
    /// Persist the copies. Without this flag the command only previews.
    #[arg(long)]
    pub apply: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}
