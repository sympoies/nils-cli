//! `identity` subcommand arguments.
use clap::{Args, Subcommand, ValueEnum};

#[derive(Args, Debug)]
pub struct IdentityArgs {
    #[command(subcommand)]
    pub command: IdentityCommand,
}
#[derive(Subcommand, Debug)]
pub enum IdentityCommand {
    /// Explain selection without reading credentials or contacting the forge.
    Explain {
        #[arg(long, value_enum, default_value = "api-read")]
        operation: IdentityOperation,
    },
    /// Verify the selected credential actor and local signing key.
    Doctor {
        #[arg(long, value_enum, default_value = "api-read")]
        operation: IdentityOperation,
    },
    /// Summarize audited provider calls by principal and caller label over a time window.
    Usage(IdentityUsageArgs),
}
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum IdentityOperation {
    ApiRead,
    ApiWrite,
    GitRead,
    GitPush,
    Commit,
}
impl IdentityOperation {
    pub fn operation(self) -> nils_common::forge_identity::Operation {
        use nils_common::forge_identity::Operation as O;
        match self {
            Self::ApiRead => O::ApiRead,
            Self::ApiWrite => O::ApiWrite,
            Self::GitRead => O::GitRead,
            Self::GitPush => O::GitPush,
            Self::Commit => O::Commit,
        }
    }
}

#[derive(Args, Debug)]
pub struct IdentityUsageArgs {
    /// Window start: an RFC 3339 timestamp or a relative age such as 30m, 24h or 7d.
    #[arg(long, value_name = "WHEN", default_value = "24h")]
    pub since: String,
    /// Window end (exclusive): an RFC 3339 timestamp or a relative age. Defaults to now.
    #[arg(long, value_name = "WHEN")]
    pub until: Option<String>,
}
