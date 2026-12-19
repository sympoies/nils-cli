//! Internal CLI arguments for managed runtime helpers.
use super::*;

pub use crate::agy::LaunchProfile as AgyLaunchProfile;

/// Local agy launch selection for `start`.
#[derive(Debug, Default, Args)]
pub struct AgyLaunchArgs {
    /// Local agy permission profile. Defaults to restricted.
    #[arg(long, value_enum)]
    pub agy_profile: Option<AgyLaunchProfile>,
    /// Run agy under this saved nickname's access-only environment
    /// (see AGENT_SESSION_AGY_ACCOUNT_ROOT). Never switches accounts.
    #[arg(long, value_name = "NICKNAME")]
    pub agy_account: Option<String>,
}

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
