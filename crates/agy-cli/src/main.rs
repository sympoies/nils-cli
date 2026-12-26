mod account;
mod diag;
mod prompt_segment;
mod remote;
mod store;
mod usage;

use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use nils_common::bounded_process::{ProcessOutputError, output_with_limits};

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use nils_common::cli_contract::{Envelope, EnvelopeError, OutputFormat, emit_parse_error};
use nils_common::rate_limits::schema::{RateLimitResult, RateLimitWindow, TargetIdentity};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "agy-cli",
    version,
    about = "Read-only Antigravity CLI companion"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}
#[derive(Subcommand)]
enum Commands {
    /// Report installation and login state.
    Auth {
        #[command(subcommand)]
        command: Auth,
    },
    /// List models reported by agy.
    Models {
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
    /// Report account usage.
    Usage {
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
    /// Show the active account's rate limits as one prompt line.
    PromptSegment(PromptSegmentArgs),
    /// Read rate limits for every saved profile.
    Diag {
        #[command(subcommand)]
        command: DiagCommand,
    },
    /// Generate shell completion.
    Completion {
        #[arg(value_enum)]
        shell: Shell,
    },
}
#[derive(Subcommand)]
enum DiagCommand {
    /// Read usage or check a saved nickname for exhaustion.
    RateLimits {
        /// Read every saved profile and the live login
        #[arg(long, required_unless_present = "name", conflicts_with = "name")]
        all: bool,
        /// Check exhaustion for exactly one saved nickname without renewing
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
}
#[derive(Subcommand)]
enum Auth {
    /// Report installation and login state.
    Status {
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
    /// Save the live login as a named profile in AGY_SECRET_DIR.
    Save {
        /// Overwrite an existing profile without asking
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
        name: String,
    },
    /// Install a saved profile (name, name.json, email or email local part).
    Use {
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
        target: String,
    },
    /// Remove a saved profile.
    Remove {
        /// Remove the profile without asking
        #[arg(short = 'y', long)]
        yes: bool,
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
        name: String,
    },
    /// Report which saved profile the live login matches.
    Current {
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
    /// Distribute the login access-only over SSH.
    Remote {
        #[command(subcommand)]
        command: RemoteCommand,
    },
}

#[derive(Subcommand)]
enum RemoteCommand {
    /// Pull an access-only login over SSH into a live or isolated HOME.
    Pull {
        /// SSH destination of the token authority
        #[arg(long, value_name = "host")]
        ssh: String,
        /// Required: never transfer a refresh token
        #[arg(long)]
        access_only: bool,
        /// Install under DIR/NAME as an isolated HOME
        #[arg(long, requires = "name", conflicts_with = "write_active")]
        into: Option<std::path::PathBuf>,
        /// Fetch exactly this saved nickname
        #[arg(long, requires = "into")]
        name: Option<String>,
        /// Write the pulled login as the live login
        #[arg(long)]
        write_active: bool,
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
    /// Print the selected login's access-only payload for SSH transport.
    Export {
        /// Select a saved nickname instead of the live login
        #[arg(long)]
        name: Option<String>,
        /// Required: never print a refresh token
        #[arg(long)]
        access_only: bool,
        /// Refresh, or refuse, a token that expires within this many seconds
        #[arg(long, value_name = "seconds", default_value_t = remote::DEFAULT_MARGIN_SECONDS)]
        margin: i64,
    },
}

#[derive(Args)]
struct PromptSegmentArgs {
    #[command(subcommand)]
    command: Option<PromptSegmentCommand>,
    /// Hide the 5h window output
    #[arg(long = "no-5h")]
    no_5h: bool,
    /// Cache TTL
    #[arg(long)]
    ttl: Option<String>,
    /// Reset time format (local time)
    #[arg(long)]
    time_format: Option<String>,
    /// Show timezone offset in the default reset time display
    #[arg(long)]
    show_timezone: bool,
    /// Force a blocking refresh
    #[arg(long)]
    refresh: bool,
    /// Exit 0 if prompt-segment output is enabled and the active login is usable
    #[arg(long, hide = true)]
    is_enabled: bool,
}

#[derive(Subcommand)]
enum PromptSegmentCommand {
    /// Exit 0 when Starship should run the prompt segment
    Check,
    /// Report prompt-segment readiness without exposing secrets
    Status {
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
}
#[derive(Clone, Copy, ValueEnum)]
enum Shell {
    Bash,
    Zsh,
}

fn main() {
    if std::env::args_os().nth(1).is_none() {
        Cli::command().print_help().expect("print help");
        println!();
        return;
    }
    if std::env::args_os().skip(1).collect::<Vec<_>>() == ["auth"] {
        Cli::command()
            .try_get_matches_from(["agy-cli", "auth", "--help"])
            .unwrap_err()
            .print()
            .expect("print help");
        return;
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            if !err.use_stderr() {
                let _ = err.print();
                std::process::exit(0);
            }
            let args: Vec<String> = std::env::args().collect();
            let json = args.windows(2).any(|pair| pair == ["--format", "json"])
                || args.iter().any(|arg| arg == "--format=json");
            let format = if json {
                OutputFormat::Json
            } else {
                OutputFormat::Text
            };
            let message = err.to_string();
            let message = message
                .lines()
                .next()
                .unwrap_or("invalid arguments")
                .trim_start_matches("error: ")
                .trim();
            let code = if err.kind() == clap::error::ErrorKind::InvalidSubcommand {
                "unknown-subcommand"
            } else {
                "parse-error"
            };
            std::process::exit(emit_parse_error("agy-cli", format, code, message));
        }
    };
    let (name, format, result) = match cli.command {
        Commands::Auth {
            command: Auth::Status { format },
        } => ("auth.status", format, auth()),
        Commands::Auth { command } => std::process::exit(run_account(command)),
        Commands::PromptSegment(args) => std::process::exit(run_prompt_segment(args)),
        Commands::Diag {
            command: DiagCommand::RateLimits { format, name, .. },
        } => std::process::exit(match name {
            Some(name) => remote::probe(&name, format.is_json()).unwrap_or(1),
            None => diag::run_all(format),
        }),
        Commands::Models { format } => ("models", format, models()),
        Commands::Usage { format } => ("usage", format, usage()),
        Commands::Completion { shell } => {
            let shell = match shell {
                Shell::Bash => clap_complete::Shell::Bash,
                Shell::Zsh => clap_complete::Shell::Zsh,
            };
            if matches!(shell, clap_complete::Shell::Bash) {
                let mut output = Vec::new();
                clap_complete::generate(shell, &mut Cli::command(), "agy-cli", &mut output);
                let script = String::from_utf8(output).expect("completion is UTF-8");
                std::io::stdout()
                    .write_all(script.replace("__subcmd__", "__").as_bytes())
                    .expect("write completion");
            } else {
                clap_complete::generate(
                    shell,
                    &mut Cli::command(),
                    "agy-cli",
                    &mut std::io::stdout(),
                );
            }
            return;
        }
    };
    let schema = format!("cli.agy-cli.{name}.v1");
    match result {
        Ok(value) => {
            if format.is_json() {
                let unknown_usage =
                    name == "usage" && value["unknown_windows"].as_u64().is_some_and(|n| n > 0);
                let unknown_models = name == "models"
                    && value["unparsed_lines"]
                        .as_array()
                        .is_some_and(|lines| !lines.is_empty());
                let unknown_all_models = value["models"].is_null();
                let mut envelope = Envelope::success(schema, value);
                if unknown_usage {
                    envelope = envelope.with_warning("Some usage windows are unknown.");
                }
                if unknown_models {
                    envelope = envelope.with_warning(if unknown_all_models {
                        "The model list is unknown because the output was not recognized."
                    } else {
                        "Some model lines were not recognized."
                    });
                }
                println!("{}", serde_json::to_string(&envelope).unwrap());
            } else {
                print_text(name, &value);
            }
        }
        Err((code, message, status)) => {
            if format.is_json() {
                println!(
                    "{}",
                    serde_json::to_string(&Envelope::<Value>::failure(
                        schema,
                        EnvelopeError::new(code, message)
                    ))
                    .unwrap()
                );
            } else {
                eprintln!("agy-cli: {message}");
            }
            std::process::exit(status);
        }
    }
}

fn run_account(command: Auth) -> i32 {
    let result = match command {
        Auth::Status { .. } => unreachable!("handled before dispatch"),
        Auth::Save { yes, format, name } => account::save(&name, yes, format.is_json()),
        Auth::Use { format, target } => account::use_profile(&target, format.is_json()),
        Auth::Remove { yes, format, name } => account::remove(&name, yes, format.is_json()),
        Auth::Current { format } => account::current(format.is_json()),
        Auth::Remote {
            command:
                RemoteCommand::Export {
                    access_only,
                    margin,
                    name,
                },
        } => Ok(remote::export(access_only, margin, name.as_deref())),
        Auth::Remote {
            command:
                RemoteCommand::Pull {
                    ssh,
                    access_only,
                    write_active,
                    name,
                    into,
                    format,
                },
        } => remote::pull(
            &ssh,
            access_only,
            write_active,
            format.is_json(),
            name.as_deref().zip(into.as_deref()),
        ),
    };
    result.unwrap_or_else(|error| {
        eprintln!("agy-cli: {error}");
        1
    })
}

fn run_prompt_segment(args: PromptSegmentArgs) -> i32 {
    if args.is_enabled {
        return prompt_segment::check();
    }
    match args.command {
        Some(PromptSegmentCommand::Check) => prompt_segment::check(),
        Some(PromptSegmentCommand::Status { format }) => prompt_segment::status(format.is_json()),
        None => prompt_segment::run(&prompt_segment::PromptSegmentOptions {
            no_5h: args.no_5h,
            ttl: args.ttl,
            time_format: args.time_format,
            show_timezone: args.show_timezone,
            refresh: args.refresh,
        }),
    }
}

/// Makes agy keep its login in the token file instead of the macOS Keychain.
/// Source: the agy 1.5.30 binary. A live check on a Linux host saw agy log the
/// forced file storage; macOS is unverified until its live check.
pub(crate) const FILE_TOKEN_STORAGE_ENV: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";

const DEADLINE: Duration = Duration::from_secs(3);
const TIMEOUT: (&str, &str, i32) = ("upstream-timeout", "agy exceeded the deadline", 1);

/// The limit for all usage reads of one command. A read asks the provider over
/// the network, which takes longer on a busy host. Callers such as
/// `agent-session` stop waiting for the command after 30 seconds.
pub(crate) const USAGE_DEADLINE: Duration = Duration::from_secs(20);

type ResultValue = Result<Value, (&'static str, &'static str, i32)>;
pub(crate) fn invoke(args: &[&str]) -> Result<Output, (&'static str, &'static str, i32)> {
    invoke_within(args, DEADLINE)
}

pub(crate) fn invoke_within(
    args: &[&str],
    deadline: Duration,
) -> Result<Output, (&'static str, &'static str, i32)> {
    invoke_in(args, deadline, None)
}

/// Runs agy with `home` as its HOME, or the caller's HOME when `None`.
pub(crate) fn invoke_in(
    args: &[&str],
    deadline: Duration,
    home: Option<&std::path::Path>,
) -> Result<Output, (&'static str, &'static str, i32)> {
    if deadline.is_zero() {
        return Err(TIMEOUT); // Do not start agy only to stop it at once.
    }
    let bin = std::env::var_os("AGY_CLI_BIN")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "agy".into());
    let mut command = Command::new(bin);
    command
        .args(args)
        .env(FILE_TOKEN_STORAGE_ENV, "1")
        .stdin(Stdio::null());
    if let Some(home) = home {
        command.env("HOME", home).env_remove("AGY_UNIFIED_LOGIN");
    }
    output_with_limits(&mut command, deadline, 64 * 1024).map_err(|e| match e {
        ProcessOutputError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => {
            ("not-installed", "agy is not installed", 69)
        }
        ProcessOutputError::Io(_) => ("provider-failed", "could not start agy", 1),
        ProcessOutputError::Timeout => TIMEOUT,
        ProcessOutputError::OutputLimit => {
            ("output-too-large", "agy output exceeded the limit", 65)
        }
    })
}

fn checked(
    args: &[&str],
    deadline: Duration,
    home: Option<&std::path::Path>,
) -> Result<Output, (&'static str, &'static str, i32)> {
    let output = invoke_in(args, deadline, home)?;
    if output.status.success() {
        return Ok(output);
    }
    if String::from_utf8_lossy(&output.stderr).contains("Please sign in")
        || String::from_utf8_lossy(&output.stdout).contains("Please sign in")
    {
        return Err(("logged-out", "agy is not signed in", 1));
    }
    Err(("provider-failed", "agy command failed", 1))
}
fn parse_usage(output: &Output) -> Result<Value, (&'static str, &'static str, i32)> {
    let value: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| ("invalid-output", "agy returned malformed usage JSON", 65))?;
    if !value.is_object() {
        return Err(("invalid-output", "agy usage must return a JSON object", 65));
    }
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return Err(("invalid-output", "agy usage returned an error object", 65));
    }
    Ok(value)
}
fn auth() -> ResultValue {
    let version = match invoke(&["--version"]) {
        Err(("not-installed", _, _)) => {
            return Ok(
                json!({"installed": false, "version": null, "logged_in": null, "login_state": null, "email": null, "provider": null}),
            );
        }
        result => result?,
    };
    if !version.status.success() {
        return Err(("provider-failed", "agy version command failed", 1));
    }
    let version = std::str::from_utf8(&version.stdout)
        .map_err(|_| ("invalid-output", "agy returned an invalid version", 65))?
        .trim();
    if version.is_empty() || version.lines().count() != 1 {
        return Err(("invalid-output", "agy returned an invalid version", 65));
    }
    let usage = invoke_within(&["usage", "--json"], USAGE_DEADLINE)?;
    if !usage.status.success() {
        if !combined_text(&usage).contains("Please sign in") {
            return Err(("provider-failed", "agy command failed", 1));
        }
        return Ok(auth_value(version, Some(false), "logged-out", None));
    }
    parse_usage(&usage)?;
    // `agy login --status` reports the account; the token file is never opened.
    let account = invoke(&["login", "--status"])
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| parse_signed_in(&combined_text(&output)));
    Ok(auth_value(version, Some(true), "logged-in", account))
}
fn auth_value(
    version: &str,
    logged_in: Option<bool>,
    state: &str,
    account: Option<(String, String)>,
) -> Value {
    let (email, provider) = account.unzip();
    json!({"installed": true, "version": version, "logged_in": logged_in, "login_state": state,
        "email": email, "provider": provider})
}
pub(crate) fn combined_text(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
/// The email and provider of the `Signed in as <email> (<provider>).` line.
/// Other lines, such as glog-style `W<MMDD> ...` keyring warnings, are ignored.
pub(crate) fn parse_signed_in(text: &str) -> Option<(String, String)> {
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("Signed in as ")?;
        let (email, provider) = rest.split_once(" (")?;
        let provider = provider.trim_end().strip_suffix(").")?;
        (email.contains('@') && !email.contains(char::is_whitespace) && !provider.is_empty())
            .then(|| (email.to_string(), provider.to_string()))
    })
}
fn models() -> ResultValue {
    let output = checked(&["models"], DEADLINE, None)?;
    let text = std::str::from_utf8(&output.stdout)
        .map_err(|_| ("invalid-output", "agy returned invalid model text", 65))?;
    let mut models = Vec::new();
    let mut raw = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if let Some((id, name)) = line.trim().split_once('\t')
            && !id.trim().is_empty()
            && !name.trim().is_empty()
        {
            models.push(json!({"id":id.trim(), "display_name":name.trim()}));
            continue;
        }
        raw.push(line);
    }
    let models = if models.is_empty() && !raw.is_empty() {
        Value::Null
    } else {
        json!(models)
    };
    Ok(json!({"models": models, "unparsed_lines": raw}))
}
pub(crate) fn usage() -> ResultValue {
    usage_with(None, USAGE_DEADLINE)
}

/// Reads usage for the login under `home`, or the caller's HOME when `None`.
pub(crate) fn usage_with(home: Option<&std::path::Path>, deadline: Duration) -> ResultValue {
    let mut raw = parse_usage(&checked(&["usage", "--json"], deadline, home)?)?;
    let mut windows = Vec::new();
    let mut unknown = 0_u64;
    // The agy 1.5.22 fixtures supply both percentages in structured windows.
    if let Some(items) = raw
        .get("windows")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        for item in items {
            let (Some(label), Some(used), Some(remaining)) = (
                item.get("label").and_then(Value::as_str),
                item.get("used_percent")
                    .and_then(Value::as_f64)
                    .filter(|x| (0.0..=100.0).contains(x)),
                item.get("remaining_percent")
                    .and_then(Value::as_f64)
                    .filter(|x| (0.0..=100.0).contains(x)),
            ) else {
                unknown += 1;
                continue;
            };
            let reset = item
                .get("reset_at")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                .map(|t| t.as_second())
                .or_else(|| item.get("reset_at_epoch").and_then(Value::as_i64));
            windows.push(RateLimitWindow {
                label: label.into(),
                window_minutes: item.get("window_minutes").and_then(Value::as_i64),
                used_percent: nils_common::rate_limits::schema::percent_i64(used),
                remaining_percent: nils_common::rate_limits::schema::percent_i64(remaining),
                reset_at_epoch: reset,
                kind: None,
                model: None,
                allowance_percent_of_weekly: None,
            });
        }
    } else if let Some(response) = raw["response"].as_str() {
        for line in response.lines().filter(|line| !line.trim().is_empty()) {
            if let Some(window) = usage::response_window(line) {
                windows.push(window);
            } else {
                unknown += 1;
            }
        }
    }
    let summary = usage::summary(&windows).ok_or((
        "invalid-output",
        "agy returned no recognizable usage windows",
        65,
    ))?;
    redact(&mut raw);
    let identity = TargetIdentity {
        provider: "agy".into(),
        name: "current".into(),
        target_file: String::new(),
    };
    let mut result = RateLimitResult::ok(identity, "agy", summary, windows);
    result.raw_usage = Some(raw);
    let mut value = serde_json::to_value(result).unwrap();
    value["unknown_windows"] = json!(unknown);
    Ok(value)
}
fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let key: String = key
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .collect();
                if (key == "tokens" && (value.is_array() || value.is_string()))
                    || [
                        "token",
                        "tokenvalue",
                        "apikey",
                        "secret",
                        "secretkey",
                        "password",
                        "authorization",
                        "cookie",
                    ]
                    .iter()
                    .any(|suffix| key.ends_with(suffix))
                    || matches!(
                        key.as_str(),
                        "privatekey"
                            | "sessionid"
                            | "secretaccesskey"
                            | "credential"
                            | "credentials"
                            | "bearer"
                            | "passwd"
                            | "passphrase"
                            | "jwt"
                            | "sessionkey"
                            | "cookies"
                            | "authorizationcode"
                            | "codeverifier"
                            | "devicecode"
                    )
                {
                    *value = Value::String("[REDACTED]".into());
                } else {
                    redact(value);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact(item);
            }
        }
        _ => {}
    }
}

fn print_text(name: &str, value: &Value) {
    match name {
        "auth.status" => {
            println!(
                "Installed: {}",
                if value["installed"] == true {
                    "yes"
                } else {
                    "no"
                }
            );
            println!(
                "Version: {}",
                value["version"].as_str().unwrap_or("unknown")
            );
            println!(
                "Logged in: {}",
                match value["logged_in"].as_bool() {
                    Some(true) => "yes",
                    Some(false) => "no",
                    None => "unknown",
                }
            );
            println!("Email: {}", value["email"].as_str().unwrap_or("unknown"));
            if let Some(provider) = value["provider"].as_str() {
                println!("Provider: {provider}");
            }
        }
        "models" => {
            if value["models"].is_null() {
                println!("Model list: unknown");
            } else if value["unparsed_lines"]
                .as_array()
                .is_some_and(|lines| !lines.is_empty())
            {
                println!("Some model lines were not recognized.");
            }
            if value["models"].as_array().is_some_and(Vec::is_empty)
                && value["unparsed_lines"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
            {
                println!("No models reported.");
            }
            for item in value["models"].as_array().into_iter().flatten() {
                println!(
                    "{}: {}",
                    item["id"].as_str().unwrap_or("unknown"),
                    item["display_name"].as_str().unwrap_or("unknown")
                );
            }
            for line in value["unparsed_lines"].as_array().into_iter().flatten() {
                println!("{}", line.as_str().unwrap_or(""));
            }
        }
        "usage" => {
            if let Some(windows) = value["windows"].as_array() {
                for window in windows {
                    if let Some(group) = window["model"].as_str() {
                        print!("{group} ");
                    }
                    println!(
                        "{}: {}% remaining",
                        window["label"].as_str().unwrap_or("unknown"),
                        window["remaining_percent"]
                    );
                }
            }
            if value["unknown_windows"].as_u64().is_some_and(|n| n > 0) {
                println!("Some usage windows are unknown.");
            }
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_in_line_is_parsed_past_the_keyring_warning() {
        let text = "W1214 05:39:23.550393       1 composite_token_storage.go:699] Failed to load stored token from keyring, falling back to file: The name org.freedesktop.secrets was not provided by any .service files\nSigned in as user@example.invalid (Google OAuth).\n";
        assert_eq!(
            parse_signed_in(text),
            Some(("user@example.invalid".into(), "Google OAuth".into()))
        );
        assert_eq!(parse_signed_in("Not signed in\n"), None);
    }
    #[test]
    fn redaction_keeps_usage_counts_and_masks_nested_credentials() {
        let mut value = json!({"token_usage":{"input_tokens":12}, "API-Key":"secret", "nested":[{"Cookie":"secret"}]});
        redact(&mut value);
        assert_eq!(value["token_usage"]["input_tokens"], 12);
        assert_eq!(value["API-Key"], "[REDACTED]");
        assert_eq!(value["nested"][0]["Cookie"], "[REDACTED]");
    }
}
