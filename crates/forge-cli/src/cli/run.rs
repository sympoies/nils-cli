use clap::{Args, Subcommand};

#[derive(Args, Debug)]
pub struct RunArgs {
    #[command(subcommand)]
    pub command: RunCommand,
}
#[derive(Subcommand, Debug)]
pub enum RunCommand {
    /// Request exactly one rerun, then read its attempt and job receipt.
    Rerun(RunRerunArgs),
    /// Approve a workflow run awaiting approval at the reviewed head.
    Approve(RunApproveArgs),
    /// Request cancellation of a PR run or a superseded merge group.
    ///
    /// Use --pr with the current PR head, or --merge-group with the group
    /// commit. Live entries and incomplete queue reads are always refused.
    /// A pending receipt confirms the request only.
    Cancel(RunCancelArgs),
    /// Start one manual job of an existing GitLab pipeline at the expected commit.
    StartJob(RunStartJobArgs),
}
#[derive(Args, Debug)]
pub struct RunRerunArgs {
    /// Existing workflow run database id.
    pub run_id: u64,
    /// Rerun this job and its dependent jobs; must belong to this run attempt.
    #[arg(long, conflicts_with = "failed_only")]
    pub job: Option<u64>,
    /// Rerun only failed jobs and their dependent jobs.
    #[arg(long)]
    pub failed_only: bool,
    /// Exact full run SHA, also checked against each associated current PR head.
    #[arg(long)]
    pub expected_head: String,
    /// Bound receipt reads after the single write; zero performs one receipt probe.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(0..=60))]
    pub receipt_timeout_secs: u64,
}

#[derive(Args, Debug)]
pub struct RunApproveArgs {
    /// Workflow run database id.
    pub run_id: u64,
    /// Exact full SHA of the reviewed pull request head.
    #[arg(long)]
    pub expected_head: String,
    /// Pull request associated with the run.
    #[arg(long)]
    pub pr: u64,
    /// File containing the approval reason; do not include secrets.
    #[arg(long)]
    pub reason_file: String,
}

#[derive(Args, Debug)]
pub struct RunCancelArgs {
    /// Existing workflow run database id.
    pub run_id: u64,
    /// Pull request the run must belong to.
    #[arg(
        long,
        required_unless_present = "merge_group",
        conflicts_with = "merge_group"
    )]
    pub pr: Option<u64>,
    /// Cancel only a merge_group run whose commit is absent from the live queue.
    #[arg(long, conflicts_with_all = ["current_head", "reason", "force_running"])]
    pub merge_group: bool,
    /// Full SHA of the group commit or current PR head. PR runs must be
    /// superseded unless `--current-head` is given.
    #[arg(long)]
    pub expected_head: String,
    /// Cancel a run at the current head instead of a superseded one; requires `--reason`.
    #[arg(long, requires = "reason")]
    pub current_head: bool,
    /// Why the current-head run is cancelled; posted as a comment on the pull request.
    #[arg(long, requires = "current_head")]
    pub reason: Option<String>,
    /// Also allow cancelling a current-head run that is already in progress.
    #[arg(long, requires = "current_head")]
    pub force_running: bool,
    /// Bound receipt reads after the single write; zero performs one receipt probe.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(0..=60))]
    pub receipt_timeout_secs: u64,
}

#[derive(Args, Debug)]
#[command(group = clap::ArgGroup::new("selector").required(true).args(["job_name", "job"]))]
pub struct RunStartJobArgs {
    /// Existing pipeline id.
    pub pipeline_id: u64,
    /// Exact name of the manual job; must match one job of the pipeline.
    #[arg(long)]
    pub job_name: Option<String>,
    /// Id of the manual job; must belong to the pipeline.
    #[arg(long)]
    pub job: Option<u64>,
    /// Exact full commit SHA of the pipeline; required unless `--dry-run` is given.
    #[arg(long)]
    pub expected_head: Option<String>,
}
