//! Internal CLI arguments for managed runtime helpers.
use super::*;

pub use crate::agy::LaunchProfile as AgyLaunchProfile;

#[derive(Debug, Args)]
pub struct ReadinessArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct CodexAppServerProxyArgs {
    /// Managed session id whose runtime owns this bridge.
    #[arg(long)]
    pub id: String,

    /// Private app-server Unix socket.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub upstream: PathBuf,

    /// Private Unix socket exposed only to the visible TUI.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub listen: PathBuf,
}
