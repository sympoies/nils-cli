use super::{AgentKind, Args, CoordinationMode, OutputFormat, PathBuf, ValueHint};

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Canonical UUIDv7 for a start. Supply the same value when retrying.
    #[arg(long, value_name = "UUID")]
    pub operation_id: Option<String>,
    #[command(flatten)]
    pub lifecycle: crate::lifecycle::writer::start::Creation,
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
