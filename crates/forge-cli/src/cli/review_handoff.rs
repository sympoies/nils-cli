use super::*;
use serde::{Deserialize, Serialize};

/// Explicit designated reviewer ownership and current-head publication gate.
#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffArgs {
    #[command(subcommand)]
    pub command: PrReviewHandoffCommand,
}

#[derive(Subcommand, Debug, Clone)]
pub enum PrReviewHandoffCommand {
    /// Persist or explicitly reassign review ownership with head/tip CAS.
    Assign(PrReviewHandoffAssignArgs),
    /// Read the persisted handoff without revealing mailbox addresses.
    ///
    /// Provider budget: at most FORGE_CLI_MAX_PROVIDER_CALLS (default 2000)
    /// provider calls per run, then exit 69 with provider_call_budget_exhausted.
    /// The free GitHub rate-limit endpoint is read before the first call and
    /// every 50 calls; at or below FORGE_CLI_CORE_MIN_REMAINING (default 1000)
    /// remaining core requests the run stops with provider_rate_limit_low
    /// (exit 69) instead of waiting. An unreadable probe does not block, and
    /// FORGE_CLI_RATE_LIMIT_GATE=off turns the floor off. Once
    /// FORGE_CLI_MAX_PROVIDER_SECONDS (default 90) have elapsed, the next
    /// provider call is refused with provider_time_budget_exhausted (exit 69).
    Inspect(PrReviewHandoffInspectArgs),
    /// Print test-change findings and confirmation digest before any review exists.
    TestChanges(PrReviewHandoffTestChangesArgs),
    /// Require a published current-head passing review and closed ledger.
    ///
    /// Provider budget: at most FORGE_CLI_MAX_PROVIDER_CALLS (default 2000)
    /// provider calls per run, then exit 69 with provider_call_budget_exhausted.
    /// The free GitHub rate-limit endpoint is read before the first call and
    /// every 50 calls; at or below FORGE_CLI_CORE_MIN_REMAINING (default 1000)
    /// remaining core requests the run stops with provider_rate_limit_low
    /// (exit 69) instead of waiting. An unreadable probe does not block, and
    /// FORGE_CLI_RATE_LIMIT_GATE=off turns the floor off. Once
    /// FORGE_CLI_MAX_PROVIDER_SECONDS (default 90) have elapsed, the next
    /// provider call is refused with provider_time_budget_exhausted (exit 69).
    Check(PrReviewHandoffCheckArgs),
    /// Reviewer-owned surrender of the current assignment generation.
    Surrender(PrReviewHandoffSurrenderArgs),
    /// Move one active review to a live coordinator without changing its reviewer or generation.
    ///
    /// Run as the recorded coordinator. Upgrade every ledger reader first.
    /// On a conflict or unverified append, inspect the handoff before taking further action.
    TransferCoordinator(PrReviewHandoffTransferArgs),
    /// Explicit coordinator revocation with a required reason and fresh generation.
    ///
    /// For coordinator-retired, only valid supervisors at the provider base count.
    /// Malformed entries are ignored. Run `forge-cli config check` in the base
    /// checkout to locate invalid entries by index.
    Recover(PrReviewHandoffReturnArgs),
}

#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffTransferArgs {
    pub id: u64,
    /// Exact current provider head SHA.
    #[arg(long)]
    pub expected_head: String,
    /// Exact ledger tip from review-handoff inspect.
    #[arg(long)]
    pub expected_state: String,
    /// Full canonical UUID of a distinct live session other than the reviewer.
    #[arg(long, value_name = "UUID")]
    pub to_coordinator_session: String,
}

#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffTestChangesArgs {
    pub id: u64,
    /// Exact provider head SHA for the immutable comparison.
    #[arg(long)]
    pub expected_head: String,
    /// Print a declaration populated from the detected changes.
    #[arg(long)]
    pub emit_declaration: bool,
}

#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffInspectArgs {
    pub id: u64,
    /// Report ownership without evaluating approval. Ignores AGENT_REVIEWER_SESSION.
    #[arg(long)]
    pub ownership_only: bool,
    /// Exact provider head SHA for this handoff operation.
    #[arg(long)]
    pub expected_head: Option<String>,
    /// Expected public native review author of an existing assignment.
    #[arg(long)]
    pub review_author: Option<String>,
}

#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffSurrenderArgs {
    pub id: u64,
    /// Current provider head, or the assigned head after an unobserved advance.
    #[arg(long)]
    pub expected_head: String,
    /// Exact retained provider ledger tip for the ownership transition.
    #[arg(long)]
    pub expected_state: String,
}

#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffCheckArgs {
    /// Require this approval level in addition to the persisted assignment policy.
    #[arg(long, value_enum)]
    pub approval_policy: Option<ApprovalPolicy>,
    pub id: u64,
    /// Exact provider head SHA for this handoff operation.
    #[arg(long)]
    pub expected_head: String,
}

#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffAssignArgs {
    /// Approval required by check, assigned delivery and merge; defaults to source-pass.
    /// Omission preserves the existing assignment policy during handover or refresh.
    #[arg(long, value_enum)]
    pub approval_policy: Option<ApprovalPolicy>,
    pub id: u64,
    /// Private session selector; only its session digest is published.
    #[arg(long)]
    pub reviewer_session: String,
    /// Expected public author of the native governed or portable review.
    #[arg(long)]
    pub review_author: String,
    /// Exact provider base SHA captured for the assignment.
    #[arg(long)]
    pub base_sha: String,
    /// Exact provider head SHA for this handoff operation.
    #[arg(long)]
    pub expected_head: String,
    /// Exact ledger tip, or none for genesis. Required even for reassignment.
    #[arg(long)]
    pub expected_state: String,
}

#[derive(Args, Debug, Clone)]
pub struct PrReviewHandoffReturnArgs {
    pub id: u64,
    /// Exact provider head SHA for this handoff operation.
    #[arg(long)]
    pub expected_head: String,
    /// Exact retained provider ledger tip for the ownership transition.
    #[arg(long)]
    pub expected_state: String,
    /// Bounded role-based reason; mailbox details stay private.
    #[arg(long, value_parser = ["reviewer-unreachable", "reviewer-closed", "reviewer-declined", "reviewer-timeout", "publisher-unavailable", "coordinator-retired"])]
    pub reason: String,
    /// Recorded coordinator selector; required for coordinator-retired only.
    #[arg(long)]
    pub coordinator_session: Option<String>,
    /// Exact current provider base; required for coordinator-retired only.
    #[arg(long, required_if_eq("reason", "coordinator-retired"))]
    pub base_sha: Option<String>,
    /// Attest that the recorded coordinator's session-board row aged out;
    /// requires `--coordinator-session` and is audited in the ledger.
    #[arg(long, requires = "coordinator_session")]
    pub board_row_aged_out: bool,
}

/// Source closure is the compatibility default; final approval is opt-in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalPolicy {
    #[default]
    SourcePass,
    FinalApproval,
}

impl ApprovalPolicy {
    pub fn is_source_pass(&self) -> bool {
        *self == Self::SourcePass
    }

    pub fn requiring(self, requested: Option<Self>) -> Self {
        if self == Self::FinalApproval || requested == Some(Self::FinalApproval) {
            Self::FinalApproval
        } else {
            Self::SourcePass
        }
    }
}
