mod crew;
mod interrupt;
mod transport;

use std::borrow::Cow;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum, ValueHint, error::ErrorKind};
use clap_complete::Shell;
use nils_common::cli_contract::{
    Envelope, EnvelopeError, OutputFormat, emit_parse_error, exit, schema_version_for,
};
use serde::Serialize;

use transport::{EndReason, Termination};

const BINARY: &str = "remote-cli";
const EXAMPLES: &str = r#"Examples:
  remote-cli exec server --cwd '~/project' -- git status --short
  remote-cli exec server --sudo -- id -u
  remote-cli exec server -- printf '%s\n' 'a b' '$HOME' ''
  remote-cli shell server --script-file ./check.sh"#;

#[derive(Parser)]
#[command(
    name = BINARY,
    version,
    long_version = nils_build_info::long_version(env!("CARGO_PKG_VERSION")),
    about = "Run commands and scripts through OpenSSH",
    after_help = EXAMPLES
)]
struct Cli {
    /// Output format.
    #[arg(long, global = true, default_value = "text", value_enum)]
    format: OutputFormat,

    #[command(subcommand)]
    command: Subcommands,
}

#[derive(Subcommand)]
enum Subcommands {
    /// Run a remote command with literal arguments.
    Exec {
        #[command(flatten)]
        remote: Remote,

        /// Run sudo as this user (requires --sudo).
        #[arg(long, requires = "sudo")]
        sudo_user: Option<String>,

        /// Send this local file to the remote command on stdin.
        #[arg(long, value_hint = ValueHint::FilePath)]
        stdin_file: Option<PathBuf>,

        /// Remote program and literal arguments, after --.
        #[arg(last = true, required = true, num_args = 1.., value_hint = ValueHint::CommandWithArguments)]
        argv: Vec<String>,
    },
    /// Run a local script on the remote host through stdin.
    Shell {
        #[command(flatten)]
        remote: Remote,

        /// Local script file to send on stdin.
        #[arg(long, value_hint = ValueHint::FilePath)]
        script_file: PathBuf,
    },
    /// Crew-routed ssh helpers.
    Crew {
        #[command(subcommand)]
        command: CrewCommand,
    },
    /// Print a shell completion script.
    Completion {
        #[arg(value_enum)]
        shell: CompletionShell,
    },
}

#[derive(Subcommand)]
enum CrewCommand {
    /// Resolve a target through crew without starting ssh (read-only).
    Resolve {
        /// Host alias to look up in the crew host list.
        #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
        target: String,
    },
}

#[derive(Clone, ValueEnum)]
enum CompletionShell {
    Bash,
    Zsh,
}

#[derive(Clone, Copy, ValueEnum)]
enum Via {
    /// Route the host through the crew ssh service with a verified host key.
    Crew,
}

#[derive(Args)]
struct Remote {
    /// OpenSSH host alias or user@host (a crew host alias with --via crew).
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    host: String,

    /// Resolve the host through crew and run ssh with its verified config.
    #[arg(long, value_enum)]
    via: Option<Via>,

    /// Remote working directory (defaults to remote home).
    #[arg(long, value_name = "DIR")]
    cwd: Option<String>,

    /// Run the command via non-interactive sudo.
    #[arg(long)]
    sudo: bool,

    /// Wall-clock timeout in seconds (0 disables the deadline).
    #[arg(long, value_name = "S", default_value_t = 40)]
    timeout: u32,

    /// OpenSSH connect timeout in seconds (crew config sets it with --via crew).
    #[arg(long, value_name = "S", default_value_t = 6, conflicts_with = "via", value_parser = clap::value_parser!(u32).range(..=i32::MAX as i64))]
    connect_timeout: u32,

    /// Remote shell executable (defaults to the remote login shell).
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    shell: Option<String>,
}

enum Work<'a> {
    Exec {
        argv: &'a [String],
        stdin_file: Option<&'a Path>,
        sudo_user: Option<&'a str>,
    },
    Shell {
        script_file: &'a Path,
    },
}

impl Work<'_> {
    fn name(&self) -> &'static str {
        match self {
            Self::Exec { .. } => "exec",
            Self::Shell { .. } => "shell",
        }
    }

    /// The purpose the crew host list must list for this work. One purpose
    /// does not imply the other.
    fn crew_purpose(&self) -> crew::Purpose {
        match self {
            Self::Exec { .. } => crew::Purpose::Exec,
            Self::Shell { .. } => crew::Purpose::Shell,
        }
    }

    fn input(&self) -> Option<&Path> {
        match self {
            Self::Exec { stdin_file, .. } => *stdin_file,
            Self::Shell { script_file } => Some(script_file),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RemoteOutcome {
    Succeeded,
    Failed,
    Unknown,
}

#[derive(Serialize)]
struct ResultData<'a> {
    host: &'a str,
    requested_cwd: Option<&'a str>,
    argv: Option<&'a [String]>,
    script_file: Option<&'a Path>,
    sudo: bool,
    sudo_user: Option<&'a str>,
    started_at: String,
    elapsed_ms: u128,
    connect_timeout_ms: u64,
    timeout_ms: u64,
    ssh_exit_code: Option<i32>,
    timed_out: bool,
    signal: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupted_by_signal: Option<i32>,
    stdout: std::borrow::Cow<'a, str>,
    stderr: std::borrow::Cow<'a, str>,
    remote_outcome: RemoteOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_termination: Option<Termination>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_alias: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    crew_from: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inventory_pin: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_revision: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Failure {
    exit_code: i32,
    code: &'static str,
    message: Cow<'static, str>,
}

impl Failure {
    const fn new(exit_code: i32, code: &'static str, message: &'static str) -> Self {
        Self {
            exit_code,
            code,
            message: Cow::Borrowed(message),
        }
    }

    /// A failure whose message is assembled at runtime. Two crew refusals use
    /// this, and neither can carry response text or a local path: the expiry
    /// refusal names the list's own expiry timestamp, re-rendered in the
    /// contract's canonical shape, and the identity refusal names the
    /// validated alias.
    fn owned(exit_code: i32, code: &'static str, message: String) -> Self {
        Self {
            exit_code,
            code,
            message: Cow::Owned(message),
        }
    }
}

const DEADLINE_TERMINATED: Failure = Failure::new(
    124,
    "deadline-exceeded",
    "OpenSSH exceeded the local deadline; the remote command's process group was terminated and \
     no remaining descendant was found. \
     For a long command, pass a larger --timeout <N>, or --timeout 0 from a background job",
);
const DEADLINE_UNCONFIRMED: Failure = Failure::new(
    124,
    "deadline-exceeded",
    "OpenSSH exceeded the local deadline; remote termination could not be confirmed, so the \
     remote command may still be running. Check the host before retrying. \
     For a long command, pass a larger --timeout <N>, or --timeout 0 from a background job",
);
const SSH_TRANSPORT: Failure = Failure::new(
    255,
    "ssh-transport",
    "OpenSSH connection or session failed; remote outcome is unknown",
);

fn run(remote: Remote, work: Work<'_>, format: OutputFormat) -> io::Result<i32> {
    let schema = schema_version_for(BINARY, work.name(), 1);
    let crew = match remote.via {
        Some(Via::Crew) => match crew::prepare(&remote.host, work.crew_purpose()) {
            Ok(verified) => Some(verified),
            Err(failure) => return report_refusal(schema, failure, format),
        },
        None => None,
    };
    let capture = match transport::run(&remote, &work, crew.as_ref()) {
        Ok(capture) => capture,
        Err(failure) => return report_refusal(schema, failure, format),
    };

    let (outcome, failure) = match capture.end_reason {
        EndReason::TimedOut => (
            RemoteOutcome::Unknown,
            Some(match capture.termination {
                Some(Termination::Confirmed) => DEADLINE_TERMINATED,
                Some(Termination::Unconfirmed) | None => DEADLINE_UNCONFIRMED,
            }),
        ),
        EndReason::Interrupted(signal) => (
            RemoteOutcome::Unknown,
            Some(Failure::new(
                128 + signal,
                "interrupted",
                "Local execution was interrupted and OpenSSH was stopped; remote outcome is unknown",
            )),
        ),
        EndReason::Completed => match capture.status.code() {
            Some(0) => (RemoteOutcome::Succeeded, None),
            Some(255) if !capture.remote_255 => (RemoteOutcome::Unknown, Some(SSH_TRANSPORT)),
            Some(code) => (
                RemoteOutcome::Failed,
                Some(Failure::new(code, "remote-exit", "Remote command failed")),
            ),
            None => (
                RemoteOutcome::Unknown,
                Some(Failure::new(
                    capture
                        .signal()
                        .map_or(exit::RUNTIME, |signal| 128 + signal),
                    "ssh-signaled",
                    "OpenSSH was terminated by a signal; remote outcome is unknown",
                )),
            ),
        },
    };

    if format.is_json() {
        let (argv, script_file, sudo_user) = match work {
            Work::Exec {
                argv, sudo_user, ..
            } => (Some(argv), None, sudo_user),
            Work::Shell { script_file } => (None, Some(script_file), None),
        };
        let data = ResultData {
            host: &remote.host,
            requested_cwd: remote.cwd.as_deref(),
            argv,
            script_file,
            sudo: remote.sudo,
            sudo_user,
            started_at: capture.started_at.to_string(),
            elapsed_ms: capture.elapsed_ms,
            connect_timeout_ms: u64::from(
                crew.as_ref().map_or(remote.connect_timeout, |verified| {
                    verified.route.settings.connect_timeout
                }),
            ) * 1_000,
            timeout_ms: u64::from(remote.timeout) * 1_000,
            ssh_exit_code: capture.status.code(),
            timed_out: matches!(capture.end_reason, EndReason::TimedOut),
            signal: capture.signal(),
            interrupted_by_signal: match capture.end_reason {
                EndReason::Interrupted(signal) => Some(signal),
                _ => None,
            },
            stdout: String::from_utf8_lossy(&capture.stdout),
            stderr: String::from_utf8_lossy(&capture.stderr),
            remote_outcome: outcome,
            remote_termination: capture.termination,
            route_alias: crew.as_ref().map(|v| v.route.alias.as_str()),
            crew_from: crew.as_ref().map(|v| v.route.from.as_str()),
            inventory_pin: crew.as_ref().map(|v| v.route.inventory_pin.as_str()),
            config_revision: crew.as_ref().map(|v| v.route.config_revision.as_str()),
        };
        let mut envelope = Envelope::success(schema, data);
        if let Some(failure) = &failure {
            envelope.ok = false;
            envelope.error = Some(EnvelopeError::new(failure.code, &*failure.message));
        }
        emit_json(envelope)?;
    } else {
        io::stdout().lock().write_all(&capture.stdout)?;
        let mut stderr = io::stderr().lock();
        stderr.write_all(&capture.stderr)?;
        if let Some(failure) = &failure
            && failure.code != "remote-exit"
        {
            if !capture.stderr.is_empty() && !capture.stderr.ends_with(b"\n") {
                writeln!(stderr)?;
            }
            writeln!(stderr, "error: {}", failure.message)?;
        }
    }
    Ok(failure.map_or(exit::SUCCESS, |failure| failure.exit_code))
}

/// A failure before any remote result exists; ssh was not (or could not be)
/// started.
fn report_refusal(schema: String, failure: Failure, format: OutputFormat) -> io::Result<i32> {
    if format.is_json() {
        emit_json(Envelope::<()>::failure(
            schema,
            EnvelopeError::new(failure.code, &*failure.message),
        ))?;
    } else {
        writeln!(io::stderr().lock(), "error: {}", failure.message)?;
    }
    Ok(failure.exit_code)
}

fn emit_json<T: Serialize>(envelope: Envelope<T>) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &envelope)?;
    writeln!(stdout)
}

fn parse() -> Cli {
    let err = match Cli::try_parse() {
        Ok(cli) => return cli,
        Err(err) => err,
    };
    let kind = err.kind();
    if matches!(
        kind,
        ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) {
        err.exit();
    }
    let mut args = std::env::args_os().skip(1);
    let mut format = OutputFormat::Text;
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if arg == "--format=json" || (arg == "--format" && args.next().is_some_and(|v| v == "json"))
        {
            format = OutputFormat::Json;
        }
    }
    let code = if kind == ErrorKind::InvalidSubcommand {
        "unknown-subcommand"
    } else {
        "parse-error"
    };
    std::process::exit(emit_parse_error(
        BINARY,
        format,
        code,
        "Invalid remote-cli arguments. See --help.",
    ));
}

fn main() {
    let cli = parse();
    let result = match cli.command {
        Subcommands::Exec {
            remote,
            argv,
            stdin_file,
            sudo_user,
        } => run(
            remote,
            Work::Exec {
                argv: &argv,
                stdin_file: stdin_file.as_deref(),
                sudo_user: sudo_user.as_deref(),
            },
            cli.format,
        ),
        Subcommands::Shell {
            remote,
            script_file,
        } => run(
            remote,
            Work::Shell {
                script_file: &script_file,
            },
            cli.format,
        ),
        Subcommands::Crew {
            command: CrewCommand::Resolve { target },
        } => crew::resolve_command(&target, cli.format),
        Subcommands::Completion { shell } => {
            let shell = match shell {
                CompletionShell::Bash => Shell::Bash,
                CompletionShell::Zsh => Shell::Zsh,
            };
            let mut stdout = io::stdout().lock();
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut Cli::command(), BINARY, &mut script);
            if shell == Shell::Bash {
                // clap_complete 4.6.12 puts the subcommand separator in
                // hyphenated binary names in case labels but not dispatch.
                let script = String::from_utf8(script).map_err(io::Error::other);
                script.and_then(|script| {
                    stdout.write_all(script.replace("__subcmd__", "__").as_bytes())
                })
            } else {
                stdout.write_all(&script)
            }
            .map(|()| exit::SUCCESS)
        }
    };
    std::process::exit(result.unwrap_or(exit::RUNTIME));
}
