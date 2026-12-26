//! Argument structs for the provider writes covered by the write guards.

use super::*;

/// Shared opt-out for the configured repository language check.
#[derive(Args, Debug, Clone, Default)]
pub struct LanguageGuardArgs {
    /// Let this one write through a language mismatch. The reason is shown in
    /// the output and recorded privately, never sent to the provider.
    #[arg(long = "allow-language-mismatch", value_name = "REASON")]
    pub allow_language_mismatch: Option<String>,
}

/// Shared override for the user-global `[private_terms]` check.
#[derive(Args, Debug, Clone, Default)]
pub struct PrivateTermsArgs {
    /// Let this one write name private terms in a public repository. The
    /// reason is recorded privately, never sent to the provider.
    #[arg(long = "allow-private-terms", value_name = "REASON")]
    pub allow_private_terms: Option<String>,
}

/// `pr edit` arguments. Maps to
/// `forge-cli-ops-v1.yaml::operations.pr.edit` inputs.
#[derive(Args, Debug, Clone)]
pub struct PrEditArgs {
    /// Numeric PR / MR id.
    pub id: u64,
    /// Replace the title (revalidates `title_length`).
    #[arg(long)]
    pub title: Option<String>,
    /// Replace the body / description (revalidates body sections).
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Read replacement body from a file. Use `-` for stdin.
    #[arg(long = "body-file", value_name = "PATH")]
    pub body_file: Option<String>,
    /// Re-target the PR / MR to this base branch.
    #[arg(long)]
    pub base: Option<String>,
    /// Add a label (repeatable).
    #[arg(long = "add-label", value_name = "LABEL")]
    pub add_labels: Vec<String>,
    /// Remove a label (repeatable).
    #[arg(long = "remove-label", value_name = "LABEL")]
    pub remove_labels: Vec<String>,
    /// Add a reviewer (repeatable).
    #[arg(long = "add-reviewer", value_name = "USER")]
    pub add_reviewers: Vec<String>,
    #[command(flatten)]
    pub language: LanguageGuardArgs,
    #[command(flatten)]
    pub private_terms: PrivateTermsArgs,
}

/// `pr comment` arguments. Maps to
/// `forge-cli-ops-v1.yaml::operations.pr.comment` inputs.
#[derive(Args, Debug, Clone)]
pub struct PrCommentArgs {
    /// Numeric PR / MR id.
    pub id: u64,
    /// Comment body. Mutually exclusive with `--body-file`.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Read comment body from a file. Use `-` for stdin.
    #[arg(long = "body-file", value_name = "PATH")]
    pub body_file: Option<String>,
    #[command(flatten)]
    pub language: LanguageGuardArgs,
    #[command(flatten)]
    pub private_terms: PrivateTermsArgs,
}

/// `issue create` arguments.
#[derive(Args, Debug, Clone)]
pub struct IssueCreateArgs {
    /// Issue title (≤70 chars per `title_length` rule).
    #[arg(long)]
    pub title: String,
    /// Issue body (inline). Mutually exclusive with `--body-file`.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Read body from a file. Use `-` for stdin.
    #[arg(long = "body-file")]
    pub body_file: Option<String>,
    /// Add a label. Repeat to apply multiple labels.
    #[arg(long = "label", value_name = "NAME")]
    pub labels: Vec<String>,
    /// Assign a user. Repeat to assign multiple.
    #[arg(long = "assignee", value_name = "LOGIN")]
    pub assignees: Vec<String>,
    #[command(flatten)]
    pub language: LanguageGuardArgs,
    #[command(flatten)]
    pub private_terms: PrivateTermsArgs,
}

/// `issue edit` arguments.
#[derive(Args, Debug, Clone)]
pub struct IssueEditArgs {
    /// Numeric issue id.
    pub id: u64,
    /// New title (re-validated against `title_length`).
    #[arg(long)]
    pub title: Option<String>,
    /// New body. Mutually exclusive with `--body-file`.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Read body from a file. Use `-` for stdin.
    #[arg(long = "body-file")]
    pub body_file: Option<String>,
    /// Add a label. Repeat to add multiple. Accepts `--label` as a shorthand
    /// matching `issue create --label`.
    #[arg(long = "add-label", alias = "label", value_name = "NAME")]
    pub add_label: Vec<String>,
    /// Remove a label. Repeat to remove multiple.
    #[arg(long = "remove-label", value_name = "NAME")]
    pub remove_label: Vec<String>,
    /// Add an assignee. Repeat to assign multiple.
    #[arg(long = "add-assignee", value_name = "LOGIN")]
    pub add_assignee: Vec<String>,
    #[command(flatten)]
    pub language: LanguageGuardArgs,
    #[command(flatten)]
    pub private_terms: PrivateTermsArgs,
}

/// `issue comment` arguments.
#[derive(Args, Debug, Clone)]
pub struct IssueCommentArgs {
    /// Numeric issue id.
    pub id: u64,
    /// Comment body. Mutually exclusive with `--body-file`.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Read body from a file. Use `-` for stdin.
    #[arg(long = "body-file")]
    pub body_file: Option<String>,
    #[command(flatten)]
    pub language: LanguageGuardArgs,
    #[command(flatten)]
    pub private_terms: PrivateTermsArgs,
}
