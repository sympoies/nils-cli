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
    /// Inspect and replay writes that were queued after a provider rate limit.
    Queue(IdentityQueueArgs),
}
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum IdentityOperation {
    ApiRead,
    ApiWrite,
    ProtectionWrite,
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
            Self::ProtectionWrite => O::ProtectionWrite,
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

#[derive(Args, Debug)]
pub struct IdentityQueueArgs {
    #[command(subcommand)]
    pub command: IdentityQueueCommand,
}

#[derive(Subcommand, Debug)]
pub enum IdentityQueueCommand {
    /// List queued write jobs and their state.
    List,
    /// Show one queued write job and its outcome.
    Show {
        /// Job id, as returned by the `write_queued` error.
        id: String,
    },
    /// Send the queued writes that are due, once each, as the principal they were queued under.
    Run {
        /// Replay only this job.
        #[arg(long)]
        id: Option<String>,
    },
}
