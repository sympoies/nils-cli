//! Arguments of the `pr review-threads` group.
use super::*;

/// `pr review-threads` arguments. Maps to
/// `forge-cli-ops-v1.yaml::operations.pr.review-threads` inputs.
///
/// `pr review-threads` is a clean subcommand group: `list <id>` reads, while
/// `resolve` / `reply` are the GitHub-first write surfaces. A subcommand is
/// required — there is no bare positional, so clap's zsh completion routes the
/// subcommand at `$line[1]` (the workspace completion-parity audit assumes a
/// clean group; a leading positional would shift it to `$line[2]`).
#[derive(Args, Debug, Clone)]
pub struct PrReviewThreadsArgs {
    #[command(subcommand)]
    pub command: ReviewThreadsCommand,
}

/// Resolved list arguments handed to the read op (`pr review-threads list`
/// read surface).
#[derive(Debug, Clone)]
pub struct PrReviewThreadsListArgs {
    /// Numeric PR / MR id.
    pub id: u64,
}

/// `pr review-threads` subtree: read (`list`) plus the GitHub-first write
/// surfaces (`resolve`, `reply`).
#[derive(Subcommand, Debug, Clone)]
pub enum ReviewThreadsCommand {
    /// List review threads attached to a PR / MR with their resolved state.
    List {
        /// Numeric PR / MR id.
        id: u64,
    },
    /// Resolve a review thread, optionally posting a reply first (GitHub).
    Resolve(PrReviewThreadResolveArgs),
    /// Reply to a review thread without resolving it (GitHub).
    Reply(PrReviewThreadReplyArgs),
}

/// `pr review-threads resolve` arguments. Maps to
/// `forge-cli-ops-v1.yaml::operations.pr.review-threads.resolve` inputs.
#[derive(Args, Debug, Clone)]
pub struct PrReviewThreadResolveArgs {
    /// Numeric PR / MR id.
    pub id: u64,
    /// Thread node id to resolve (GitHub `PRRT_...`).
    #[arg(long, value_name = "THREAD_ID")]
    pub thread: String,
    /// Optional reply body posted before resolving. Mutually exclusive with
    /// `--note-file`.
    #[arg(long, conflicts_with = "note_file")]
    pub note: Option<String>,
    /// Read the optional reply body from a file. Use `-` for stdin.
    #[arg(long = "note-file", value_name = "PATH")]
    pub note_file: Option<String>,
    #[command(flatten)]
    pub private_terms: PrivateTermsArgs,
}

/// `pr review-threads reply` arguments. Maps to
/// `forge-cli-ops-v1.yaml::operations.pr.review-threads.reply` inputs.
#[derive(Args, Debug, Clone)]
pub struct PrReviewThreadReplyArgs {
    /// Numeric PR / MR id.
    pub id: u64,
    /// Thread node id to reply to (GitHub `PRRT_...`).
    #[arg(long, value_name = "THREAD_ID")]
    pub thread: String,
    /// Reply body. Mutually exclusive with `--body-file`.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,
    /// Read the reply body from a file. Use `-` for stdin.
    #[arg(long = "body-file", value_name = "PATH")]
    pub body_file: Option<String>,
    #[command(flatten)]
    pub private_terms: PrivateTermsArgs,
}
