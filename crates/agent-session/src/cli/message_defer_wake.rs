use clap::Args;
use nils_common::cli_contract::OutputFormat;

#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("action").required(true).args(["ttl_secs", "release"])))]
pub struct MessageDeferWakeArgs {
    /// Exact local session id.
    #[arg(long)]
    pub session: String,
    /// Expected runtime launch id.
    #[arg(long)]
    pub incarnation: String,
    /// Acquire an independent hold for 1 to 3600 seconds.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=3600))]
    pub ttl_secs: Option<u32>,
    /// Release only the holder returned by acquisition.
    #[arg(long, value_name = "HOLDER")]
    pub release: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}
