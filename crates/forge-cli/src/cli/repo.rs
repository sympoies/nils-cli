//! `repo` subtree argument types (freeze, lifecycle, list).
use clap::{ArgAction, Args, Subcommand};

/// `repo freeze` arguments.
#[derive(Args, Debug, Clone)]
pub struct RepoFreezeArgs {
    #[command(subcommand)]
    pub command: RepoFreezeCommand,
}

/// `repo freeze` subcommands.
#[derive(Subcommand, Debug, Clone)]
pub enum RepoFreezeCommand {
    /// Open a merge freeze. `pr merge` refuses to merge while it is open.
    Start {
        /// Why merges are frozen; becomes the freeze issue title.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        reason: String,
        /// Expected end of the freeze, recorded in the issue body.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        until: Option<String>,
    },
    /// End a merge freeze by closing its issue. Without `--issue`, ends the
    /// single active freeze.
    End {
        /// Freeze issue number to close.
        #[arg(long)]
        issue: Option<u64>,
    },
    /// Report the active merge freezes.
    Status,
}

/// GitHub organization repository inventory filters.
#[derive(Args, Debug, Clone)]
pub struct RepoListArgs {
    /// Organization login; this read ignores the checkout repository.
    #[arg(long)]
    pub org: String,
    /// Include only source repositories (exclude forks).
    #[arg(long)]
    pub source: bool,
    /// Exclude archived repositories before applying the limit.
    #[arg(long)]
    pub no_archived: bool,
    /// Maximum matching repositories to return.
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: u32,
}

/// `repo archive` / `repo unarchive` arguments.
#[derive(Args, Debug, Clone)]
pub struct RepoLifecycleArgs {
    /// Repository to act on (`owner/repo` or `group/path`). Falls back to the
    /// resolved checkout repository or `--repo` when omitted.
    #[arg(value_name = "REPO")]
    pub target: Option<String>,
}

/// `repo delete` arguments.
#[derive(Args, Debug, Clone)]
pub struct RepoDeleteArgs {
    /// Repository to delete (`owner/repo` or `group/path`). Falls back to the
    /// resolved checkout repository or `--repo` when omitted.
    #[arg(value_name = "REPO")]
    pub target: Option<String>,
    /// Exact target confirmation. Must equal the resolved repository
    /// (`owner/repo` or `group/path`); deletion is never prompted.
    #[arg(long, value_name = "TARGET")]
    pub confirm: Option<String>,
    /// Allow deleting a repository that is not archived.
    #[arg(long = "allow-unarchived", action = ArgAction::SetTrue)]
    pub allow_unarchived: bool,
}
