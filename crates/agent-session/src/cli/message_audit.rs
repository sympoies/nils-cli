use clap::Args;
use nils_common::cli_contract::OutputFormat;

#[derive(Debug, Args)]
pub struct MessageAuditArgs {
    /// Unread or queued age threshold in seconds (strictly older).
    #[arg(long, default_value_t = 300)]
    pub older_than: u64,
    /// Maximum metadata records per page (1..=100).
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    /// Resume a page with the same filters.
    #[arg(long)]
    pub cursor: Option<String>,
    /// Include healthy metadata for joining source and destination observations.
    #[arg(long)]
    pub include_healthy: bool,
    /// Filter records by projected mailbox state: unread, read, acknowledged, expired, transferred.
    #[arg(long)]
    pub mailbox_state: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}
