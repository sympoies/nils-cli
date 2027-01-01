//! `repo` subtree argument types (settings, freeze, lifecycle, list, bootstrap
//! value enums).
use clap::{ArgAction, Args, Subcommand, ValueEnum};

use super::{RepoBootstrapArgs, RepoHookArgs, RepoPushDefaultArgs};

/// `repo` subtree.
#[derive(Subcommand, Debug)]
pub enum RepoCommand {
    /// Resolve the repo slug, default branch, and supported merge methods.
    View,
    /// List GitHub organization repositories.
    List(RepoListArgs),
    /// Create or adopt an empty GitHub repository, or create a private Forgejo repository.
    Bootstrap(RepoBootstrapArgs),
    /// Deliver one signed commit to the default branch with a normal fast-forward push.
    PushDefault(RepoPushDefaultArgs),
    /// Start, end, or report a GitHub merge freeze (an open `merge-freeze` issue).
    Freeze(RepoFreezeArgs),
    /// List GitHub repository webhooks or switch one's URL safely.
    Hook(RepoHookArgs),
    /// Archive a repository (read-back reports the observed archive flag).
    Archive(RepoLifecycleArgs),
    /// Unarchive a repository (read-back reports the observed archive flag).
    Unarchive(RepoLifecycleArgs),
    /// Delete a repository; requires --confirm and refuses non-archived
    /// repositories without --allow-unarchived. Never prompted.
    Delete(RepoDeleteArgs),
    /// Inspect GitHub branch protection rules by GraphQL node ID.
    #[command(subcommand)]
    BranchProtection(BranchProtectionCommand),
    /// Inspect GitHub repository and inherited rulesets.
    #[command(subcommand)]
    Ruleset(RulesetCommand),
    /// View, diff, or apply a declarative repository settings baseline.
    Settings(RepoSettingsArgs),
}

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

/// Visibility choice for `repo bootstrap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, serde::Serialize, serde::Deserialize)]
#[clap(rename_all = "lower")]
#[serde(rename_all = "lowercase")]
pub enum RepoBootstrapVisibility {
    Private,
    Public,
}

/// Owner kind for `repo bootstrap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, serde::Serialize, serde::Deserialize)]
#[clap(rename_all = "lower")]
#[serde(rename_all = "lowercase")]
pub enum RepoBootstrapOwnerKind {
    User,
    Org,
}

/// `repo settings` arguments.
#[derive(Args, Debug, Clone)]
pub struct RepoSettingsArgs {
    #[command(subcommand)]
    pub command: RepoSettingsCommand,
}

/// `repo settings` subcommands.
#[derive(Subcommand, Debug, Clone)]
pub enum RepoSettingsCommand {
    /// Print the current values of every baseline key for one repository.
    View(RepoSettingsViewArgs),
    /// Show the drift between a baseline file and the current settings.
    Diff(RepoSettingsDiffArgs),
    /// Write only the baseline keys that differ, then read them back.
    Apply(RepoSettingsApplyArgs),
}

/// `repo settings view` arguments.
#[derive(Args, Debug, Clone)]
pub struct RepoSettingsViewArgs {
    /// Repository to inspect (`owner/repo` or `group/path`). Falls back to the
    /// resolved checkout repository or `--repo` when omitted.
    #[arg(value_name = "REPO")]
    pub target: Option<String>,
}

/// `repo settings diff` arguments.
#[derive(Args, Debug, Clone)]
#[command(after_help = "\
EXIT CODES:
  0   no drift
  1   runtime error
  10  drift found
  64  command-line usage error
  65  invalid baseline or input
  69  provider or backend unavailable
  70  internal error")]
pub struct RepoSettingsDiffArgs {
    /// Repository to inspect (`owner/repo` or `group/path`). Falls back to the
    /// resolved checkout repository or `--repo` when omitted.
    #[arg(value_name = "REPO")]
    pub target: Option<String>,
    /// Baseline TOML file to compare against.
    #[arg(long, value_name = "FILE")]
    pub baseline: String,
    /// Scan every non-archived, non-fork repository in this organization
    /// instead of a single repository.
    #[arg(long, value_name = "ORG")]
    pub org: Option<String>,
}

/// `repo settings apply` arguments.
#[derive(Args, Debug, Clone)]
pub struct RepoSettingsApplyArgs {
    /// Repository to apply to (`owner/repo` or `group/path`). Falls back to the
    /// resolved checkout repository or `--repo` when omitted.
    #[arg(value_name = "REPO")]
    pub target: Option<String>,
    /// Baseline TOML file to apply.
    #[arg(long, value_name = "FILE")]
    pub baseline: String,
}

/// Repository ruleset operations.
#[derive(Subcommand, Debug, Clone)]
pub enum RulesetCommand {
    /// List all applicable rulesets and their sources.
    List,
    /// Show the ruleset and its current digest.
    Get {
        #[arg(value_parser=clap::value_parser!(u64).range(1..))]
        id: u64,
    },
    /// Replace an existing repository ruleset from a complete JSON file.
    Replace {
        #[arg(value_parser=clap::value_parser!(u64).range(1..))]
        id: u64,
        #[command(flatten)]
        input: ProtectionInput,
    },
}

#[derive(Args, Debug, Clone)]
pub struct ProtectionInput {
    /// Complete replacement JSON. Preview with --dry-run.
    #[arg(long)]
    pub file: String,
    /// Current digest from get or --dry-run. Required to apply.
    #[arg(long)]
    pub expected_digest: Option<String>,
}
impl RulesetCommand {
    pub(crate) fn operation(&self) -> &'static str {
        match self {
            Self::List => "repo.ruleset.list",
            Self::Get { .. } => "repo.ruleset.get",
            Self::Replace { .. } => "repo.ruleset.replace",
        }
    }
}

#[derive(Subcommand, Debug, Clone)]
pub enum BranchProtectionCommand {
    /// List rule IDs and patterns, including wildcards.
    List,
    /// Show one rule, its complete actor lists and current digest.
    Get {
        #[arg(value_name = "RULE_ID")]
        id: String,
    },
    /// Replace a rule from complete get output (data.rule), keeping its pattern.
    Replace {
        #[arg(value_name = "RULE_ID")]
        id: String,
        #[command(flatten)]
        input: ProtectionInput,
    },
}
impl BranchProtectionCommand {
    pub(crate) fn operation(&self) -> &'static str {
        match self {
            Self::List => "repo.branch-protection.list",
            Self::Get { .. } => "repo.branch-protection.get",
            Self::Replace { .. } => "repo.branch-protection.replace",
        }
    }
}
