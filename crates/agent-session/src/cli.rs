pub(crate) mod archive;
pub(crate) mod auth_alert;
pub mod broker_proof;
mod delete;
pub(crate) mod dispatch;
pub(crate) mod drafts;
pub(crate) mod lifecycle_decide;
mod message_audit;
mod message_defer_wake;
mod message_send;
pub(crate) mod message_transfer;
pub(crate) mod operator_rules;
pub(crate) mod permission;
pub mod resume_move;
pub(crate) mod send_key;
mod service_mailbox;

pub use delete::DeleteArgs;
pub(crate) use delete::DeleteRequest;
pub use message_audit::MessageAuditArgs;
pub use message_defer_wake::MessageDeferWakeArgs;
pub use message_send::MessageSendArgs;
pub use service_mailbox::{
    MessageServiceAckArgs, MessageServiceInboxArgs, MessageServiceShowArgs,
    ServiceMailboxCredential,
};

use std::path::PathBuf;

use crate::SessionTitleState;

use clap::{
    Args, Parser, Subcommand, ValueEnum, ValueHint,
    builder::{PossibleValue, PossibleValuesParser, TypedValueParser},
};
use nils_common::cli_contract::OutputFormat;
use serde::{Deserialize, Serialize};

/// Default delay before pasting the initial prompt (ms). Shared by `start`'s
/// `--paste-delay-ms` default and the serve create endpoint.
pub const DEFAULT_PASTE_DELAY_MS: u64 = 1200;
/// Default number of pane lines captured by `glance` (CLI and serve).
pub const DEFAULT_GLANCE_TAIL: usize = 40;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[value(rename_all = "kebab-case")]
pub enum CoordinationMode {
    /// Warn about overlapping managed sessions without blocking work.
    #[default]
    Advisory,
    /// Require authenticated claims and mutation admission leases.
    Enforce,
    /// Disable agent-session collision warnings and admission.
    Off,
}

impl CoordinationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Advisory => "advisory",
            Self::Enforce => "enforce",
            Self::Off => "off",
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = crate::command_identity::executable(),
    version,
    long_version = nils_build_info::long_version(env!("CARGO_PKG_VERSION")),
    about = "Start and manage tmux-backed Codex and Claude Code sessions.",
    long_about = "Start and manage tmux-backed Codex and Claude Code sessions for mobile handoff workflows.",
    disable_help_subcommand = true,
    after_help = format!("EXAMPLES:\n  {binary} start --agent codex --cwd ~/Project/app --prompt-file prompt.md\n  {binary} list\n  {binary} glance <id> --tail 40\n  {binary} send <id> --text yes --key enter\n  {binary} send <id> --key c-c\n  {binary} resume <id>\n  {binary} restart <id> --format json\n  {binary} metadata attach <id> --request-file metadata.json --if-revision 0 --idempotency-key attach-001 --format json\n  {binary} metadata show <id> --label acceptance.synthetic --format json\n  {binary} command <id>\n  {binary} attach <id>\n  {binary} delete <id>\n\nENVIRONMENT:\n  AGENT_SESSION_HOST       Hostname used in generated ssh attach commands.\n  AGENT_SESSION_STATE_DIR  Default state directory override.\n  AGENT_SESSION_TMUX_BIN   tmux binary override.\n  AGENT_SESSION_CODEX_BIN  codex binary override.\n  AGENT_SESSION_CLAUDE_BIN claude binary override.\n\nEXIT CODES:\n  0   success\n  1   runtime error\n  20  start --via-console: session created, a later step failed\n  64  command-line usage error", binary = crate::command_identity::executable())
)]
pub struct Cli {
    /// State directory. Defaults to AGENT_SESSION_STATE_DIR, XDG_STATE_HOME/agent-session, or ~/.local/state/agent-session.
    #[arg(long = "state-dir", global = true, value_name = "PATH", value_hint = ValueHint::DirPath)]
    pub state_dir: Option<PathBuf>,

    /// Hostname used in generated ssh attach commands.
    #[arg(long, global = true, value_name = "HOST")]
    pub host: Option<String>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Consume and acknowledge independent authentication alerts.
    AuthAlert(auth_alert::Args),
    /// Import provider transcripts into the conversation archive and close its months.
    Archive(archive::Args),
    /// Show or validate the shared operator rules file.
    Rules(operator_rules::RulesArgs),
    /// Preview lifecycle decisions from a read-only JSON batch. No decision grants write authority.
    LifecycleDecide(lifecycle_decide::Args),
    /// Start an interactive tmux-backed agent session.
    Start(Box<StartArgs>),
    /// Run a one-shot agent task in a tmux session and write output to a log file.
    Run(RunArgs),
    /// Inspect or opt a session into daemon-owned automatic recovery.
    AutoResume(AutoResumeArgs),
    /// List recorded agent sessions.
    List(ListArgs),
    /// Print one session's `last_prompt` and History START/LATEST preview rows,
    /// read locally from the same projection `serve` uses (no daemon or token).
    Previews(PreviewsArgs),
    /// Show which sessions exist, where they run, and what they are doing,
    /// including recently closed ones (session board v1).
    Board(BoardArgs),
    /// Print the attach command for a session.
    #[command(name = "command")]
    Show(SessionRefArgs),
    /// Print current context tokens or unavailable without refreshing session state.
    ContextUsage(SessionRefArgs),
    /// Attach to a tmux session from the current terminal.
    Attach(AttachArgs),
    /// Print captured tmux pane output or a one-shot run log.
    Logs(LogsArgs),
    /// Print the redacted control-plane diagnostic bundle.
    Diagnose(DiagnoseArgs),
    /// Classify input delivered to the calling session.
    Input(crate::send::input_origin::Args),
    /// Send input (literal text and/or special keys) to a live session.
    Send(SendArgs),
    /// Read or recover a keyed guarded-send or notice attempt.
    Attempt(crate::send::attempt::AttemptArgs),
    /// Inspect and explicitly answer Claude permission hooks.
    Permission(permission::Args),
    /// Submit a display-only notice through guarded native delivery.
    Notice(crate::notice::NoticeArgs),
    /// Submit several display-only notices as one guarded wake (`notice-batch-v1`).
    NoticeBatch(crate::notice::BatchArgs),
    /// Verify retained native notice archives and the authenticated checkpoint.
    NoticeStore(crate::send::claude_notice::store::audit::Args),
    /// Discard saved user drafts.
    Drafts(drafts::Args),
    /// Capture the recent pane tail plus live status as a dashboard glance.
    Glance(GlanceArgs),
    /// Mark currently running sessions for recovery after a planned reboot.
    PrepareShutdown(crate::runtime_environment::boot_recovery::PrepareShutdownArgs),
    /// Recreate a missing tmux runtime from exact provider resume metadata.
    Resume(ResumeArgs),
    /// Inspect and manage the retained source of a cross-host provider resume.
    ResumeMove(resume_move::MoveArgs),
    /// Relaunch a running session in place on the installed provider binary.
    Restart(RestartArgs),
    /// Clear an idle conversation in place and verify its new provider identity.
    Clear(ClearArgs),
    /// Recover an idle session by rebinding its live provider conversation.
    Rebind(ConversationArgs),
    /// Show or switch the provider account of one session.
    Account(AccountArgs),
    /// Re-read one session's model, reasoning effort and title from live state.
    Refresh(SessionRefArgs),
    /// Pin a session title or resume generated topics with authenticated authority.
    Title(crate::session_title::TitleArgs),
    /// Inspect or ingest metadata-only agent turn lifecycle events.
    Activity(ActivityArgs),
    /// Manage authenticated structured work context and mutation leases.
    #[command(name = "work-context")]
    WorkContext(WorkContextArgs),
    /// Inspect or recover the per-session coordination broker.
    Broker(BrokerArgs),
    /// Authenticate the current managed session and its runtime-issued checkpoint.
    Readiness(ReadinessArgs),
    /// Mint or revoke scoped credentials for supervised workers.
    Delegation(crate::coordination::delegation::Args),
    /// Exchange bounded private coordination mailbox messages.
    Message(MessageArgs),
    /// Attach and inspect bounded public metadata for one managed session.
    Metadata(MetadataArgs),
    /// Assign a public workspace to a session.
    Workspace(crate::origin::WorkspaceArgs),
    /// Change a session's parent or migrate lineage records (session lineage v2).
    Lineage(LineageArgs),
    /// Change a session's program and issue references (session lineage v2).
    Work(WorkArgs),
    /// Serve the control plane (HTTP) and PTY attach (WebSocket) over loopback.
    Serve(ServeArgs),
    /// Internal metadata-only bridge for a managed Codex remote TUI.
    #[command(name = "codex-app-server-proxy", hide = true)]
    CodexAppServerProxy(CodexAppServerProxyArgs),
    /// Internal ACP bridge bound to a managed agy launch.
    #[command(hide = true)]
    AgyAcpBridge {
        #[arg(long)]
        id: String,
    },
    /// Delete session state and kill the tmux session if it is still alive.
    Delete(DeleteArgs),
    /// Manage the per-session `TMPDIR` directories under `AGENT_HOME/tmp`.
    Tmp(TmpArgs),
    /// Print shell completion script.
    Completion(CompletionArgs),
}

#[derive(Debug, Args)]
pub struct AutoResumeArgs {
    /// Session id or unambiguous id prefix.
    pub id: String,
    /// Enable automatic recovery for this session.
    #[arg(long, conflicts_with = "disable")]
    pub enable: bool,
    /// Disable automatic recovery and clear pending recovery state.
    #[arg(long, conflicts_with = "policy")]
    pub disable: bool,
    /// Recovery policy; requires --enable. Defaults to wait_for_reset.
    #[arg(long, requires = "enable", value_parser = [
        crate::auto_resume::WAIT_FOR_RESET_POLICY,
        crate::auto_resume::NEXT_ACCOUNT_THEN_RESUME_POLICY,
    ])]
    pub policy: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

mod provider_runtime;
pub use provider_runtime::{CodexAppServerProxyArgs, ReadinessArgs};
mod lineage_args;
pub use lineage_args::{LineageArgs, LineageCommand};

#[derive(Debug, Args)]
pub struct StartArgs {
    /// Internal: saved nickname whose isolated home a fresh agy session runs under.
    #[arg(skip)]
    pub agy_account: Option<String>,
    /// Select a listed model for a fresh agy start, overriding AGENT_SESSION_AGY_MODEL.
    #[arg(long, value_name = "ID")]
    pub model: Option<String>,
    /// Resume this exact provider conversation in a new managed record.
    #[arg(long, value_name = "PROVIDER_SESSION_ID")]
    pub resume: Option<String>,
    /// Exact cross-host move ID for a verified provider resume.
    #[arg(long, requires = "resume", value_name = "UUID")]
    pub move_id: Option<String>,
    /// Check resume admission without creating a record, runtime, prompt or operation.
    #[arg(long, requires = "resume", conflicts_with = "reconcile")]
    pub check_resume: bool,
    /// Internal: original account-selection consent, independent of a resolved pin.
    #[arg(skip)]
    pub initial_resume_account_explicit: Option<bool>,
    /// Public workspace slug; inherits the managed parent workspace when omitted.
    #[arg(long, value_name = "SLUG")]
    pub workspace: Option<String>,
    /// Internal: the serve daemon owns the Codex app-server control connection.
    #[arg(skip)]
    pub app_server_managed: bool,

    /// Internal: account nickname selected by the serve daemon.
    #[arg(skip)]
    pub initial_codex_account: Option<String>,

    /// Internal: provenance for the daemon-selected initial Codex account.
    #[arg(skip)]
    pub initial_codex_account_source: Option<String>,

    /// Internal: structured title provenance supplied by the serve daemon.
    #[arg(skip)]
    pub initial_title_state: Option<SessionTitleState>,

    /// Internal: server-owned launch profile id selected by the serve daemon.
    #[arg(skip)]
    pub initial_agent_profile: Option<String>,

    /// Internal: provider config root owned by the selected launch profile.
    #[arg(skip)]
    pub initial_provider_config_dir: Option<PathBuf>,

    /// Internal: provider config root materialized for the initial Claude
    /// account binding. The binding owns this directory for the life of the
    /// session, so it never travels in the launch-profile field above.
    #[arg(skip)]
    pub initial_claude_account_dir: Option<PathBuf>,

    /// Internal: whether the selected profile has authoritative auto-resume usage.
    #[arg(skip)]
    pub initial_profile_auto_resume_supported: Option<bool>,

    /// Internal: bounded graceful shutdown mode owned by the selected profile.
    #[arg(skip)]
    pub initial_profile_graceful_shutdown: Option<String>,

    /// Internal: authoritative Codex usage account nickname for a `claude`
    /// launch profile that actually runs on a Codex/GPT backend. When set, the
    /// auto-resume loop keys off this Codex account's rate limits instead of
    /// native Claude usage.
    #[arg(skip)]
    pub initial_codex_usage_account: Option<String>,

    /// Internal: lineage and work resolved by the caller. A plain CLI start
    /// resolves them from the calling managed session.
    #[arg(skip)]
    pub initial_lineage: Option<crate::InitialLineage>,

    /// Agent to run; not used when reconciling a Console operation.
    #[arg(
        long,
        value_parser = start_agent_value_parser(),
        required = false,
        required_unless_present = "reconcile",
        default_value_if("reconcile", "true", "codex")
    )]
    pub agent: AgentKind,

    /// Working directory for the agent session. Defaults to the current directory.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
    pub cwd: Option<PathBuf>,

    /// Human-readable session title.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,

    /// Full local session ID to replace at capacity. The caller closes it after cutover.
    #[arg(long, value_name = "ID", conflicts_with_all = ["reconcile", "check_resume", "move_id"])]
    pub replaces: Option<String>,

    /// Short explicit session id. Usually auto-generated.
    #[arg(long, value_name = "ID")]
    pub id: Option<String>,

    /// Prompt text. Prefer --prompt-file or --prompt-stdin for long prompts.
    #[arg(long, value_name = "TEXT")]
    pub prompt: Option<String>,

    /// Prompt file path, or '-' to read stdin.
    #[arg(long = "prompt-file", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub prompt_file: Option<PathBuf>,

    /// Read prompt from stdin.
    #[arg(long)]
    pub prompt_stdin: bool,

    #[command(flatten)]
    pub notice: crate::notice::StartNoticeArgs,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Agent binary override.
    #[arg(long = "agent-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub agent_bin: Option<PathBuf>,

    /// Extra argument passed to the underlying agent command.
    ///
    /// Codex accepts only options and their values. Repeat --agent-arg for each
    /// option and separate value. Use agent-session start --resume to resume a session.
    #[arg(long = "agent-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub agent_args: Vec<String>,

    /// Public non-secret runtime switch, restricted to the launch env allowlist.
    #[arg(long = "env", value_name = "KEY=VALUE")]
    pub launch_env: Vec<String>,

    /// Session collision coordination mode.
    #[arg(long, value_enum, default_value_t = CoordinationMode::Advisory)]
    pub coordination_mode: CoordinationMode,

    /// How the harness runs: terminal or structured (Claude and agy only).
    /// Omitted uses the default of the host that creates the session.
    #[arg(long, value_name = "MODE")]
    pub session_mode: Option<String>,

    /// Delay before pasting the initial prompt into the tmux pane.
    #[arg(long = "paste-delay-ms", default_value_t = DEFAULT_PASTE_DELAY_MS)]
    pub paste_delay_ms: u64,

    /// Start the session through Agent Console, owned by the Console owner of
    /// the managed session this command runs in. Requires AGENT_SESSION_ID, its
    /// capability, and a daemon with federation configured.
    #[arg(
        long = "via-console",
        conflicts_with_all = ["id", "tmux_bin", "agent_bin", "paste_delay_ms", "coordination_mode"]
    )]
    pub via_console: bool,

    #[command(flatten)]
    pub console_operation: crate::coordination::console_start::OperationArgs,

    /// Target machine for --via-console, as Agent Console names it. Defaults
    /// to this daemon's machine.
    #[arg(long, value_name = "MACHINE", requires = "via_console")]
    pub machine: Option<String>,

    /// Account for a fresh agy start, --via-console or --resume. Resume defaults
    /// to the unique original account and cannot switch accounts.
    #[arg(long, value_name = "NAME")]
    pub account: Option<String>,

    /// Launch profile for --via-console, as the target daemon advertises it.
    /// A profile owns its launch command, so Agent Console ignores --agent-arg
    /// with it.
    #[arg(long = "agent-profile", value_name = "ID", requires = "via_console")]
    pub agent_profile: Option<String>,

    /// Start a new lineage root. Launch origin still records the caller.
    #[arg(long)]
    pub no_parent: bool,

    #[command(flatten)]
    pub parent: crate::lineage::ParentArgs,

    /// Configurable launch role; stored once and never inherited. A coordinator requires a root.
    #[arg(long, value_name = "ROLE")]
    pub role: Option<String>,

    /// Auto mode may replace a supplied title with a generated topic.
    /// Use --title-mode pinned to keep it (default: auto).
    #[arg(long, default_value = "auto", value_parser = ["auto", "pinned"])]
    pub title_mode: String,

    /// Operator-only configured initiator for forge identity binding. Managed children inherit it.
    #[arg(long, value_name = "ID", conflicts_with = "via_console")]
    pub forge_initiator: Option<String>,

    /// Operator-only attestation of this session's role; never inherited by children.
    #[arg(long, requires_all = ["forge_initiator", "role"], conflicts_with = "resume")]
    pub attest_role: bool,

    /// Work-mode program tracker issue this session belongs to, as
    /// OWNER/REPO#N or gitlab:GROUP[/SUBGROUP...]/PROJECT#N. Replaces the inherited program.
    #[arg(long, value_name = "REF")]
    pub program: Option<String>,

    /// Issue this session works on, as OWNER/REPO#N or gitlab:GROUP[/SUBGROUP...]/PROJECT#N. Repeatable, at most 4;
    /// replaces the inherited issues.
    #[arg(long = "issue", value_name = "REF")]
    pub issues: Vec<String>,

    /// Do not inherit the parent session's program and issues.
    #[arg(long)]
    pub no_inherit_work: bool,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Agent to run.
    #[arg(long, value_enum)]
    pub agent: AgentKind,

    /// Working directory for the agent session. Defaults to the current directory.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::DirPath)]
    pub cwd: Option<PathBuf>,

    /// Human-readable session title.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,

    /// Short explicit session id. Usually auto-generated.
    #[arg(long, value_name = "ID")]
    pub id: Option<String>,

    /// Prompt text. Prefer --prompt-file or --prompt-stdin for long prompts.
    #[arg(long, value_name = "TEXT")]
    pub prompt: Option<String>,

    /// Prompt file path, or '-' to read stdin.
    #[arg(long = "prompt-file", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub prompt_file: Option<PathBuf>,

    /// Read prompt from stdin.
    #[arg(long)]
    pub prompt_stdin: bool,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Agent binary override.
    #[arg(long = "agent-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub agent_bin: Option<PathBuf>,

    /// Extra argument passed to the underlying agent command.
    ///
    /// Codex accepts only options and their values. Repeat --agent-arg for each
    /// option and separate value. Use agent-session start --resume to resume a session.
    #[arg(long = "agent-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub agent_args: Vec<String>,

    /// Session collision coordination mode.
    #[arg(long, value_enum, default_value_t = CoordinationMode::Advisory)]
    pub coordination_mode: CoordinationMode,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct PreviewsArgs {
    /// Session id or unambiguous id prefix.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Maximum History rows to return from each end (START and LATEST).
    #[arg(long, value_name = "N", default_value_t = 50)]
    pub rows: usize,

    /// Request the `parts` History row shape served by `?parts=v1`.
    #[arg(long, value_enum, value_name = "VERSION")]
    pub parts: Option<HistoryParts>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum HistoryParts {
    V1,
}

#[derive(Debug, Args)]
pub struct BoardArgs {
    /// Service ID admitted by the owning daemon.
    #[arg(long, requires_all = ["service_generation", "credential_file"])]
    pub service: Option<String>,
    /// Exact admitted service generation.
    #[arg(long, requires = "service")]
    pub service_generation: Option<String>,
    /// Private service credential reference.
    #[arg(long, requires = "service", value_name = "PATH")]
    pub credential_file: Option<PathBuf>,

    /// Only records in this state: live, stopped, closed, or all.
    #[arg(long, value_name = "STATE", default_value = "all")]
    pub state: String,

    /// Only stopped rows updated, and closed rows closed, within this window
    /// (`<n>` with unit m, h, d, w, or mo). Defaults to, and is clamped to, the
    /// source's retention.
    #[arg(long, value_name = "DURATION")]
    pub since: Option<String>,

    /// Only records whose repository name matches exactly.
    #[arg(long, value_name = "NAME")]
    pub repo: Option<String>,

    /// Only records from this machine.
    #[arg(long, value_name = "NAME")]
    pub machine: Option<String>,

    /// Only the session tree of this root session id: the root itself and
    /// every session whose lineage names it as root.
    #[arg(long, value_name = "SESSION_ID")]
    pub root: Option<String>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextArgs {
    #[command(subcommand)]
    pub command: WorkContextCommand,
}

#[derive(Debug, Subcommand)]
pub enum WorkContextCommand {
    /// Show automatic presence, mode, and the optional declared context for this session.
    Status(WorkContextStatusArgs),
    /// Declare or replace this session's optional context using inferred identity and repository data.
    Set(WorkContextSetArgs),
    /// Clear this session's optional declared context.
    Clear(WorkContextClearArgs),
    /// Evaluate privacy-safe managed-session overlap without blocking work.
    Advise(WorkContextAdviseArgs),
    /// Suppress repeated advisory warnings for a bounded period.
    Acknowledge(WorkContextAcknowledgeArgs),
    /// Atomically evaluate conflicts and acquire a structured work claim.
    Claim(WorkContextClaimArgs),
    /// Show the authenticated session's current public work context.
    Show(WorkContextShowArgs),
    /// Evaluate a candidate or the authenticated session without acquiring.
    Check(WorkContextCheckArgs),
    /// Renew an active work claim using revision compare-and-swap.
    Renew(WorkContextRenewArgs),
    /// Release an active work claim using revision compare-and-swap.
    Release(WorkContextReleaseArgs),
    /// Admit one mutation operation whose targets are covered by the claim.
    Admit(WorkContextAdmitArgs),
    /// Complete an admitted mutation operation.
    Complete(WorkContextCompleteArgs),
    /// Reconcile a missed operation completion from bounded proof.
    Reconcile(WorkContextReconcileArgs),
}

#[derive(Debug, Args)]
pub struct WorkContextStatusArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextSetArgs {
    /// Preserve an existing active declaration and create this context only when none exists.
    /// An exact Linux runtime owner can also recover its absent canonical capability.
    #[arg(long)]
    pub if_absent: bool,
    /// Short public description of the current work.
    #[arg(long, value_name = "TEXT")]
    pub summary: Option<String>,
    /// Work intent label.
    #[arg(long, default_value = "implementation")]
    pub intent: String,
    /// Tracking work mode: direct, issue, program, or program/dispatch.
    #[arg(long, default_value = "direct")]
    pub tier: String,
    /// Full repository path including any subgroups. Defaults to the current checkout's origin.
    #[arg(long, value_name = "REPOSITORY")]
    pub repository: Option<String>,
    /// Repository-relative exact or prefix path to declare. Repeatable.
    #[arg(long = "path", value_name = "PATH")]
    pub paths: Vec<String>,
    /// Issue number in the inferred repository. Repeatable.
    #[arg(long, value_name = "NUMBER")]
    pub issue: Vec<u64>,
    /// Pull/merge request number in the inferred repository. Repeatable.
    #[arg(long, value_name = "NUMBER")]
    pub pr: Vec<u64>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextClearArgs {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextAdviseArgs {
    /// Optional operation-targets JSON used to refine this advisory check.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub targets_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextAcknowledgeArgs {
    /// Bounded suppression duration such as 30m or 2h (maximum 8h).
    #[arg(long = "for", default_value = "30m", value_name = "DURATION")]
    pub duration: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextClaimArgs {
    /// Managed session id that owns the claim.
    #[arg(long)]
    pub session: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub file: PathBuf,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long)]
    pub if_revision: Option<u64>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextShowArgs {
    /// Managed session id whose authenticated context is shown.
    #[arg(long)]
    pub session: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextCheckArgs {
    /// Existing managed session id selected for the advisory check.
    #[arg(long)]
    pub session: Option<String>,
    #[arg(long = "self")]
    pub self_selector: bool,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub candidate: Option<PathBuf>,
    #[arg(long)]
    pub allow_incomplete: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextRenewArgs {
    /// Managed session id that owns the claim.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub claim: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextReleaseArgs {
    /// Managed session id that owns the claim.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub claim: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextAdmitArgs {
    /// Managed session id that owns the operation.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub claim: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub targets_file: PathBuf,
    #[arg(long)]
    pub operation: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub execution_token_file: PathBuf,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub enum OperationOutcome {
    Pass,
    Fail,
}

impl OperationOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
        }
    }
}

#[derive(Debug, Args)]
pub struct WorkContextCompleteArgs {
    /// Managed session id that owns the operation.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub lease: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub execution_token_file: PathBuf,
    #[arg(long, value_enum)]
    pub outcome: OperationOutcome,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkContextReconcileArgs {
    /// Managed session id that owns the operation.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub lease: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub proof_file: PathBuf,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct BrokerArgs {
    #[command(subcommand)]
    pub command: BrokerCommand,
}

#[derive(Debug, Subcommand)]
pub enum BrokerCommand {
    /// Prepare an exact digest selector without admitting or replaying an operation.
    PrepareAdmissionProof(broker_proof::PrepareAdmissionProofArgs),
    /// Inspect a bounded batch of authenticated exact admission and operation proofs.
    Proof(broker_proof::BrokerProofArgs),
    /// Show privacy-safe broker readiness and claim/operation summaries.
    Status(BrokerStatusArgs),
    /// Authenticate and project the immutable forge launch binding (no credential access).
    Identity(BrokerStatusArgs),
    /// Adopt an unchanged live runtime after validating recovery proof.
    Adopt(BrokerRecoveryArgs),
    /// Reconcile broker and registry state from validated recovery proof.
    Reconcile(BrokerRecoveryArgs),
    /// Preview or retire an exact runtime stopped outside agent-session.
    RetireStopped(BrokerRetireStoppedArgs),
    #[command(hide = true)]
    Stop(BrokerStopArgs),
    #[command(hide = true)]
    Heartbeat(BrokerHeartbeatArgs),
}

#[derive(Debug, Args)]
pub struct BrokerStatusArgs {
    /// Managed session id whose broker status is shown.
    #[arg(long)]
    pub session: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    /// Require the capability to authenticate the exact broker incarnation.
    #[arg(long, hide = true)]
    pub authenticated: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct BrokerRecoveryArgs {
    /// Managed session id whose broker is being recovered.
    #[arg(long)]
    pub session: String,
    /// Exact incarnation-bound controller capability. Defaults to
    /// AGENT_SESSION_CAPABILITY_FILE only inside the authenticated runtime.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub proof_file: PathBuf,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long)]
    pub operation: Option<String>,
    #[arg(long)]
    pub if_revision: Option<u64>,
    #[arg(long)]
    pub attest_inactive: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct BrokerRetireStoppedArgs {
    /// Session id; unique prefixes resolve to the canonical id under the lifecycle lock.
    #[arg(long)]
    pub session: String,
    /// Exact persisted runtime incarnation (launch id).
    #[arg(long)]
    pub incarnation: String,
    /// Exact persisted runtime generation.
    #[arg(long)]
    pub generation: u64,
    /// Stable key for replaying the atomic retirement receipt.
    #[arg(long)]
    pub idempotency_key: String,
    /// Required heartbeat age in seconds; minimum 60, maximum 86400.
    #[arg(long, default_value_t = 600, value_parser = clap::value_parser!(u64).range(60..=86400))]
    pub stale_after: u64,
    /// Commit retirement after every proof passes. Without this flag, preview only.
    #[arg(long, conflicts_with = "dry_run")]
    pub apply: bool,
    /// Explicit read-only preview (also the default).
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct BrokerStopArgs {
    /// Exit status observed by the owning runtime wrapper.
    #[arg(long, hide = true)]
    pub exit_code: Option<i32>,
    /// Managed session id whose broker is being stopped.
    #[arg(long)]
    pub session: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct BrokerHeartbeatArgs {
    /// Managed session id owned by this heartbeat sidecar.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub incarnation: String,
    #[arg(long)]
    pub generation: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: PathBuf,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessageArgs {
    #[command(subcommand)]
    pub command: MessageCommand,
}

#[derive(Debug, Subcommand)]
pub enum MessageCommand {
    /// Audit owner mailbox metadata across inbox incarnations and source deliveries.
    Audit(MessageAuditArgs),
    /// Discover authorized remote mailbox recipients through the local daemon.
    Peers(MessagePeersArgs),
    /// Inspect the delivery state of a local or federated message.
    Delivery(MessageDeliveryArgs),
    /// Hold mailbox wakes for a bounded interval or release one hold (operator only).
    DeferWake(MessageDeferWakeArgs),
    /// Send one bounded private message and schedule an eventual fixed notification.
    ///
    /// Default: notify all categories. The destination operator owns the private
    /// coordination/notification-policy.json in its configured state directory;
    /// selected progress/report mail stays readable without a wake. Senders
    /// cannot set policy. Inbox/show expose notification_suppressed and created_at.
    Send(MessageSendArgs),
    /// Submit one message to the companion inbox through the daemon.
    ///
    /// If the outcome is ambiguous, check the companion inbox before submitting again.
    SendCompanion(MessageSendCompanionArgs),
    /// Forward one received message without reading or acknowledging its source.
    Forward(MessageForwardArgs),
    /// Move unread mail from a stopped session to its successor (operator only).
    ///
    /// Previews by default; --apply moves. Both sessions are named by exact id
    /// and incarnation. Refused inside a managed session.
    Transfer(message_transfer::MessageTransferArgs),
    /// Submit a body-file through the owning daemon as an explicitly admitted local service.
    ServiceSend(MessageServiceSendArgs),
    /// Poll metadata for the exact admitted mailbox service.
    ServiceInbox(MessageServiceInboxArgs),
    /// Read one reply as the admitted mailbox service.
    ServiceShow(MessageServiceShowArgs),
    /// Acknowledge one reply as the admitted mailbox service.
    ServiceAck(MessageServiceAckArgs),
    /// List bounded private mailbox metadata for the authenticated recipient.
    Inbox(MessageInboxArgs),
    /// Read one private message body as its authenticated recipient.
    Show(MessageShowArgs),
    /// Acknowledge one private message using revision compare-and-swap.
    Ack(MessageAckArgs),
    /// Reply to one private message and schedule an eventual fixed notification.
    ///
    /// The destination operator may suppress progress/report notifications;
    /// the reply remains readable and acknowledgeable in the mailbox.
    Reply(MessageReplyArgs),
    /// Wait for a message revision or for any unread message metadata.
    Wait(MessageWaitArgs),
    /// Claim the authenticated recipient's pending fixed mailbox reminder once.
    Reminder(MessageReminderArgs),
}

#[derive(Debug, Args)]
pub struct MessageSendCompanionArgs {
    /// UTF-8 message file, at most 4,096 bytes.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub body_file: PathBuf,
    /// Optional RGB color in #RRGGBB form.
    #[arg(long, value_name = "COLOR")]
    pub color: Option<String>,
    /// Mark the message urgent.
    #[arg(long)]
    pub urgent: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessageReminderArgs {
    /// Authenticated recipient session id.
    #[arg(long)]
    pub session: String,
    /// Private capability file; defaults to AGENT_SESSION_CAPABILITY_FILE.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessageServiceSendArgs {
    /// Service ID explicitly admitted by the owning daemon.
    #[arg(long)]
    pub service: String,
    /// Current admitted service generation.
    #[arg(long)]
    pub service_generation: String,
    /// Private service credential reference; never a session capability.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub credential_file: PathBuf,
    /// Full managed recipient session ID.
    #[arg(long = "to")]
    pub to_session: String,
    /// Destination machine; omitted uses the owning daemon's machine.
    #[arg(long)]
    pub to_machine: Option<String>,
    /// UTF-8 message body file, at most 16 KiB.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub body_file: PathBuf,
    /// Stable operation key reused for an identical retry.
    #[arg(long)]
    pub idempotency_key: String,
    /// Message lifetime: 24 hours by default, at most 7 days.
    #[arg(long, value_name = "DURATION")]
    pub expires_in: Option<String>,
    /// Optional recipient fence; discovery never redirects a queued submission.
    #[arg(long)]
    pub expected_recipient_incarnation: Option<String>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Sender-declared category; omitted means uncategorized.
    #[arg(long, value_enum)]
    pub category: Option<MessageCategory>,
}

/// Sender-declared routing metadata; categories never grant work authority.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    serde::Deserialize,
    serde::Serialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum MessageCategory {
    #[default]
    Uncategorized,
    Progress,
    Handoff,
    Blocker,
    Decision,
    Report,
}

#[derive(Debug, Args)]
pub struct MessageForwardArgs {
    /// Authenticated recipient forwarding its own received message.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub message: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long = "to")]
    pub to_session: String,
    #[arg(long)]
    pub to_machine: Option<String>,
    /// Source-category guard (repeatable OR); the copy retains its category.
    #[arg(long = "category", value_enum)]
    pub categories: Vec<MessageCategory>,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessagePeersArgs {
    /// Authenticated source session id.
    #[arg(long)]
    pub session: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessageDeliveryArgs {
    /// Authenticated source session id.
    #[arg(long)]
    pub session: String,
    /// Remote message id returned by send or reply.
    #[arg(long)]
    pub message: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessageInboxArgs {
    /// Authenticated recipient session id; defaults to AGENT_SESSION_ID.
    #[arg(long)]
    pub session: Option<String>,
    /// Private capability file; defaults to AGENT_SESSION_CAPABILITY_FILE.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub state: Option<String>,
    #[arg(long)]
    pub cursor: Option<String>,
    #[arg(long)]
    pub limit: Option<usize>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Match any selected category (repeatable); combine with --state.
    #[arg(long = "category", value_enum)]
    pub categories: Vec<MessageCategory>,
}

#[derive(Debug, Args)]
pub struct MessageShowArgs {
    /// Authenticated recipient session id.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub message: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessageAckArgs {
    /// Authenticated recipient session id.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub message: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MessageReplyArgs {
    /// Authenticated recipient session id sending the reply.
    #[arg(long)]
    pub session: String,
    #[arg(long)]
    pub message: String,
    #[arg(long)]
    pub if_revision: u64,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub body_file: PathBuf,
    /// Private capability file; defaults to AGENT_SESSION_CAPABILITY_FILE.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long)]
    pub idempotency_key: String,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Sender-declared category; omitted means uncategorized.
    #[arg(long, value_enum)]
    pub category: Option<MessageCategory>,
}

#[derive(Debug, Args)]
pub struct MessageWaitArgs {
    /// Authenticated recipient session id.
    #[arg(long)]
    pub session: String,
    /// Wait for one known message to change revision.
    #[arg(long, requires = "if_revision", conflicts_with_all = ["any_unread", "newer_than"])]
    pub message: Option<String>,
    /// Expected revision of the known message.
    #[arg(long, requires = "message", conflicts_with_all = ["any_unread", "newer_than"])]
    pub if_revision: Option<u64>,
    /// Wait for unread messages and return metadata only (exit 0 on arrival, 69 on timeout).
    #[arg(long, conflicts_with = "message")]
    pub any_unread: bool,
    /// Opaque cursor from a prior --any-unread result for this recipient incarnation.
    #[arg(long, requires = "any_unread")]
    pub newer_than: Option<String>,
    #[arg(long, value_name = "DURATION")]
    pub timeout: String,
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct TmpArgs {
    #[command(subcommand)]
    pub command: TmpCommand,
}

#[derive(Debug, Subcommand)]
pub enum TmpCommand {
    /// Remove per-session tmp directories of stopped sessions past the grace
    /// period and of deleted session records; a live session is never touched.
    Sweep(TmpSweepArgs),
}

#[derive(Debug, Args)]
pub struct TmpSweepArgs {
    /// Grace period after a session stops, in seconds. Defaults to
    /// AGENT_SESSION_TMP_GRACE_SECS, or 86400 (24 hours).
    #[arg(long, value_name = "SECONDS")]
    pub grace_secs: Option<u64>,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MetadataArgs {
    #[command(subcommand)]
    pub command: MetadataCommand,
}

#[derive(Debug, Subcommand)]
pub enum MetadataCommand {
    /// Attach one revision-fenced, idempotent public label.
    Attach(MetadataAttachArgs),
    /// Read the bounded public metadata projection for one session.
    Show(MetadataShowArgs),
    /// Set or rotate a local session's delivery label.
    SetLabel(MetadataSetLabelArgs),
}

#[derive(Debug, Args)]
pub struct MetadataSetLabelArgs {
    /// Exact canonical session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Non-secret workflow label assignment.
    #[arg(value_name = "KEY=VALUE")]
    pub label: String,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MetadataAttachArgs {
    /// Exact canonical session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Owner-private agent-session.metadata-attachment.request.v1 JSON file.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub request_file: PathBuf,

    /// Expected current public metadata revision.
    #[arg(long)]
    pub if_revision: u64,

    /// Caller-selected replay key, retained only as a digest.
    #[arg(long)]
    pub idempotency_key: String,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct MetadataShowArgs {
    /// Exact canonical session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Return only the exact public metadata label.
    #[arg(long, value_name = "LABEL")]
    pub label: Option<String>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct WorkArgs {
    #[command(subcommand)]
    pub command: WorkCommand,
}

#[derive(Debug, Subcommand)]
pub enum WorkCommand {
    /// Replace the program or issues of a session, fenced by its revision.
    Set(WorkSetArgs),
}

#[derive(Debug, Args)]
pub struct WorkSetArgs {
    /// Session id. Inside a managed session it must be that session.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Program tracker issue as OWNER/REPO#N or gitlab:GROUP[/SUBGROUP...]/PROJECT#N.
    #[arg(long, value_name = "REF", conflicts_with = "clear_program")]
    pub program: Option<String>,

    /// Issue as OWNER/REPO#N or gitlab:GROUP[/SUBGROUP...]/PROJECT#N. Repeatable, at most 4; replaces the issues.
    #[arg(long = "issue", value_name = "REF", conflicts_with = "clear_issues")]
    pub issues: Vec<String>,

    /// Remove the program.
    #[arg(long)]
    pub clear_program: bool,

    /// Remove every issue.
    #[arg(long)]
    pub clear_issues: bool,

    /// Expected current work revision (0 when the session has no work).
    #[arg(long)]
    pub if_revision: u64,

    /// Private capability file; defaults to AGENT_SESSION_CAPABILITY_FILE.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub capability_file: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct SessionRefArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct AttachArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Read bounded lifecycle records instead of terminal content; works after delete.
    #[arg(long)]
    pub lifecycle: bool,
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Number of lines to capture from the tmux pane.
    #[arg(long, default_value_t = 120)]
    pub tail: usize,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Read-only control-plane diagnostics.
///
/// This reads only the local observation spool and coordination projection, so it
/// stays usable when `agent-session serve` is down — which is one of the states
/// it exists to diagnose.
#[derive(Debug, Args)]
pub struct DiagnoseArgs {
    /// Number of recent observation events to include (default 20, maximum 200).
    #[arg(long, value_name = "COUNT")]
    pub limit: Option<usize>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct SendArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Literal text to type into the session. Applied before any --key. Prefer
    /// --text-stdin for secrets (--text is visible in this process's arguments).
    #[arg(long, value_name = "TEXT")]
    pub text: Option<String>,

    /// Read the literal text to type from stdin (secret-safe; never echoed).
    #[arg(long = "text-stdin")]
    pub text_stdin: bool,

    /// Named key or one printable character to press (repeatable). Printable
    /// keys require verified idle activity; applied in order after any text.
    #[arg(long = "key", value_parser = send_key::Parser, value_name = "KEY")]
    pub keys: Vec<SpecialKey>,

    /// Type literal text into a provider question or supported terminal dialog.
    /// Claude approvals require permission answer; this flag cannot bypass it.
    #[arg(long = "allow-blocked")]
    pub allow_blocked: bool,

    /// Sender label for the conversation archive (1-64 ASCII letters, digits, dots, underscores or hyphens).
    #[arg(long, value_name = "LABEL")]
    pub sender: Option<String>,

    #[arg(skip)]
    pub(crate) origin: Option<agent_memory::capture::Origin>,

    /// Require a matching destination label before delivering input.
    #[arg(long, value_name = "KEY=VALUE")]
    pub expect_label: Option<String>,

    #[command(flatten)]
    pub guards: crate::send_guard::GuardArgs,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct GlanceArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Number of pane lines to capture for the glance tail.
    #[arg(long, default_value_t = DEFAULT_GLANCE_TAIL)]
    pub tail: usize,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ClearArgs {
    #[command(flatten)]
    pub conversation: ConversationArgs,
    #[command(flatten)]
    pub options: ClearOptions,
}

#[derive(Debug, Default, Args)]
pub struct ClearOptions {
    /// Allow clear when the session has unread mailbox messages.
    #[arg(long)]
    pub allow_unread_mail: bool,
    /// Wait up to this many seconds for verified idle and an empty composer.
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=120))]
    pub wait_idle: Option<u64>,
    /// Submit this UTF-8 prompt once after verifying the new conversation.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub initial_prompt_file: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ConversationArgs {
    /// Managed session id.
    #[arg(value_name = "ID")]
    pub id: String,
    /// Assert idle admission (both operations always require idle).
    #[arg(long)]
    pub expect_idle: bool,
    /// Bound the wait for provider-native clear confirmation, in seconds.
    #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=120))]
    pub timeout: u64,
    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ResumeArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Require this recorded session incarnation under the lifecycle lock.
    #[arg(long, value_name = "ID")]
    pub expected_incarnation: Option<String>,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct RestartArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Require this recorded session incarnation under the lifecycle lock.
    #[arg(long, value_name = "ID")]
    pub expected_incarnation: Option<String>,

    /// Restart a session that is not verified idle; one that cannot take the
    /// provider's exit command is terminated instead.
    #[arg(long)]
    pub force: bool,

    /// Bound the wait for the provider to exit, in seconds.
    #[arg(long, default_value_t = crate::restart::DEFAULT_STOP_TIMEOUT_SECS, value_parser = clap::value_parser!(u64).range(1..=600))]
    pub stop_timeout: u64,

    /// Bound the wait for the relaunched provider's ready prompt, in seconds.
    #[arg(long, default_value_t = crate::restart::DEFAULT_READY_TIMEOUT_SECS, value_parser = clap::value_parser!(u64).range(1..=600))]
    pub ready_timeout: u64,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct AccountArgs {
    #[command(subcommand)]
    pub command: AccountCommand,
}

#[derive(Debug, Subcommand)]
pub enum AccountCommand {
    /// Show the session's current provider account and any queued next account.
    Show(AccountShowArgs),
    /// Switch the session's provider account, like serve's
    /// `PUT /sessions/{id}/account`. Codex binds the account for the next
    /// prompt; Claude queues it, then at idle preflights it, stops the session
    /// and resumes the same conversation under it (busy keeps it queued).
    Switch(AccountSwitchArgs),
}

#[derive(Debug, Args)]
pub struct AccountShowArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct AccountSwitchArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Account nickname listed by the provider's account broker.
    #[arg(long, value_name = "NICKNAME")]
    pub account: String,

    /// Runtime launch id the switch is fenced to. Defaults to the session's
    /// current runtime.
    #[arg(long = "expected-incarnation", value_name = "ID")]
    pub expected_incarnation: Option<String>,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ActivityArgs {
    #[command(subcommand)]
    pub command: ActivityCommand,
}

#[derive(Debug, Subcommand)]
pub enum ActivityCommand {
    /// Ingest one normalized metadata-only lifecycle event from stdin.
    Event(ActivityEventArgs),
    /// Inspect the durable turn-state snapshot for one session.
    Status(ActivityStatusArgs),
    /// Translate one provider hook payload into a safe normalized event.
    #[command(hide = true)]
    Hook(ActivityHookArgs),
    /// Translate one provider notification payload into a safe normalized event.
    #[command(hide = true)]
    Notify(ActivityNotifyArgs),
    /// Report provider support, version, configuration, and repair guidance.
    Doctor(ActivityDoctorArgs),
    /// Preview or apply additive provider lifecycle configuration.
    Setup(ActivitySetupArgs),
}

#[derive(Debug, Args)]
pub struct ActivityEventArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Read the JSON event from stdin.
    #[arg(long, required = true)]
    pub stdin: bool,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ActivityStatusArgs {
    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ActivityHookArgs {
    /// Provider whose hook payload is on stdin.
    #[arg(long, value_parser = activity_provider_value_parser())]
    pub agent: AgentKind,

    /// Provider event name when the raw payload does not carry one.
    #[arg(long, hide = true)]
    pub event: Option<String>,

    /// Transport: write the session state directory, or report to the local
    /// serve daemon's loopback activity ingress with the session capability.
    #[arg(long, value_enum, default_value_t = ActivityHookVia::File)]
    pub via: ActivityHookVia,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum ActivityHookVia {
    File,
    Http,
}

#[derive(Debug, Args)]
pub struct ActivityNotifyArgs {
    /// Provider whose notification payload is supplied as the final argument.
    #[arg(long, value_parser = activity_provider_value_parser())]
    pub agent: AgentKind,

    /// JSON argv for an existing singular notifier composed by activity setup.
    #[arg(long, hide = true, value_name = "JSON")]
    pub forward_notify_argv_json: Option<String>,

    /// Provider-authored JSON passed by Codex in argv; content is discarded
    /// after parsing but is transiently visible to same-host process inspection.
    #[arg(value_name = "PAYLOAD")]
    pub payload: String,
}

#[derive(Debug, Args)]
pub struct ActivityDoctorArgs {
    /// Limit diagnostics to one provider.
    #[arg(long, value_enum)]
    pub agent: Option<AgentKind>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ActivitySetupArgs {
    /// Provider to configure.
    #[arg(long, value_enum)]
    pub agent: AgentKind,

    /// Preview a Codex-only repair plan when combined with --repair; otherwise
    /// preview the exact additive change without writing it.
    #[arg(
        long,
        required_unless_present_any = ["apply", "remove", "repair"],
        conflicts_with_all = ["apply", "remove"]
    )]
    pub dry_run: bool,

    /// Apply the additive provider integration.
    #[arg(long, conflicts_with_all = ["dry_run", "remove", "repair"])]
    pub apply: bool,

    /// Remove only agent-session-owned provider lifecycle entries, including
    /// the exact Codex notify argv.
    #[arg(long, conflicts_with_all = ["dry_run", "apply", "repair"])]
    pub remove: bool,

    /// Restore missing agent-session-owned entries without replacing others.
    #[arg(long, conflicts_with_all = ["apply", "remove"])]
    pub repair: bool,

    /// Digest returned by the reviewed Codex repair preview. Required when
    /// applying Codex repair and rejected if either planned file changed.
    #[arg(
        long,
        value_name = "SHA256",
        requires = "repair",
        conflicts_with = "dry_run"
    )]
    pub expected_preview_digest: Option<String>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Versioned work-context (`work-context/v1`) and mailbox (`messages/v1`)
    /// routes share the same loopback control plane and library contracts.
    /// Address to bind. Defaults to loopback; a non-loopback address is refused
    /// unless --allow-non-loopback is passed (it exposes a remote shell).
    #[arg(long, value_name = "ADDR", default_value = "127.0.0.1:8781")]
    pub bind: String,

    /// Bearer token required on activity streaming, write, and attach endpoints.
    /// Falls back to AGENT_SESSION_TOKEN. When unset, activity streaming,
    /// writes, and attach are disabled (session reads still work on loopback).
    #[arg(long, value_name = "TOKEN")]
    pub token: Option<String>,

    /// Read the bearer token once from stdin instead of process arguments.
    #[arg(long = "token-stdin", conflicts_with = "token")]
    pub token_stdin: bool,

    /// Private, reference-only service mailbox admission document. Disabled when omitted.
    /// Falls back to AGENT_SESSION_MAILBOX_SERVICES_FILE. Re-read on each submission.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub mailbox_services_file: Option<PathBuf>,

    /// Private, reference-only Console-start service admission document. Disabled when omitted.
    /// Falls back to AGENT_SESSION_CONSOLE_START_SERVICES_FILE. Re-read on each request.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub console_start_services_file: Option<PathBuf>,

    /// Machine identity reported in responses. Falls back to
    /// AGENT_SESSION_MACHINE, then --host, then the short hostname.
    #[arg(long, value_name = "NAME")]
    pub machine: Option<String>,

    /// Deliberately allow binding a non-loopback address. Without this, a
    /// non-loopback --bind is refused because it exposes a remote shell.
    #[arg(long = "allow-non-loopback")]
    pub allow_non_loopback: bool,

    /// Serve the operator-authenticated session board routes. Also enabled
    /// by AGENT_SESSION_BOARD=1; otherwise they answer `board-disabled`.
    #[arg(long)]
    pub board: bool,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Versioned serve config (TOML or JSON by extension) holding launch
    /// profiles, retitle, the Codex account broker, and extra PATH entries.
    /// Non-empty environment variables take precedence over the file.
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub config: Option<PathBuf>,

    /// Validate operator rules and, when supplied, --config; exit without serving.
    #[arg(long)]
    pub check: bool,

    /// Output format for --check results and --config errors.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Args)]
pub struct CompletionArgs {
    /// Shell to generate completion script for.
    #[arg(value_enum)]
    pub shell: crate::completion::CompletionShell,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub enum AgentKind {
    Codex,
    Claude,
    #[value(skip)]
    Agy,
    /// Retained for reading existing session records; no new launch accepts it.
    #[value(skip)]
    Dsh,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
            Self::Dsh => "dsh",
        }
    }

    /// Parse an agent name (as accepted by `--agent` / emitted by `as_str`).
    /// Used by the serve create endpoint to map a JSON `agent` field.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            "agy" => Some(Self::Agy),
            "dsh" => Some(Self::Dsh),
            _ => None,
        }
    }
}

fn start_agent_value_parser() -> impl TypedValueParser<Value = AgentKind> {
    PossibleValuesParser::new(["codex", "claude", "agy"])
        .map(|value: String| AgentKind::from_name(&value).expect("validated start agent"))
}

fn activity_provider_value_parser() -> impl TypedValueParser<Value = AgentKind> {
    PossibleValuesParser::new([
        PossibleValue::new("codex"),
        PossibleValue::new("claude"),
        PossibleValue::new("dsh").hide(true),
    ])
    .map(|value: String| {
        AgentKind::from_name(&value).expect("activity provider parser validates provider values")
    })
}

/// Named terminal keys and CLI-only printable characters.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
#[value(rename_all = "kebab-case")]
pub enum SpecialKey {
    #[value(skip)]
    Printable(send_key::PrintableKey),
    Enter,
    Escape,
    Backspace,
    #[value(name = "c-c")]
    CtrlC,
    Up,
    Down,
    Left,
    ShiftLeft,
    Right,
    Tab,
}

impl SpecialKey {
    /// Canonical key label, including the explicit printable key in CLI receipts.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Printable(key) => key.as_str(),
            Self::Enter => "enter",
            Self::Escape => "escape",
            Self::Backspace => "backspace",
            Self::CtrlC => "c-c",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::ShiftLeft => "shift-left",
            Self::Right => "right",
            Self::Tab => "tab",
        }
    }

    /// Parse a canonical key name (as accepted by `--key` / emitted by `as_str`).
    /// Used by the serve WebSocket protocol to map client key names to keys.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "enter" => Some(Self::Enter),
            "escape" => Some(Self::Escape),
            "backspace" => Some(Self::Backspace),
            "c-c" => Some(Self::CtrlC),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "shift-left" => Some(Self::ShiftLeft),
            "right" => Some(Self::Right),
            "tab" => Some(Self::Tab),
            _ => None,
        }
    }

    /// tmux `send-keys` key name.
    pub fn tmux_key(&self) -> &str {
        match self {
            // tmux splits argv on semicolons before parsing send-keys flags.
            Self::Printable(key) if key.as_str() == ";" => "\\;",
            Self::Printable(key) => key.as_str(),
            Self::Enter => "Enter",
            Self::Escape => "Escape",
            Self::Backspace => "BSpace",
            Self::CtrlC => "C-c",
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Left => "Left",
            Self::ShiftLeft => "S-Left",
            Self::Right => "Right",
            Self::Tab => "Tab",
        }
    }
}
