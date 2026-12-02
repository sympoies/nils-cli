use std::io::Write;
use std::process::{Command, Output};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use nils_common::cli_contract::{Envelope, EnvelopeError, OutputFormat, emit_parse_error};
use nils_common::rate_limits::schema::{
    RateLimitResult, RateLimitSummary, RateLimitWindow, TargetIdentity,
};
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
    /// Generate shell completion.
    Completion {
        #[arg(value_enum)]
        shell: Shell,
    },
}
#[derive(Subcommand)]
enum Auth {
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
            std::process::exit(emit_parse_error("agy-cli", format, "parse-error", message));
        }
    };
    let (name, format, result) = match cli.command {
        Commands::Auth {
            command: Auth::Status { format },
        } => ("auth.status", format, auth()),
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
                println!(
                    "{}",
                    serde_json::to_string(&Envelope::success(schema, value)).unwrap()
                );
            } else {
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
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

type ResultValue = Result<Value, (&'static str, &'static str, i32)>;
fn invoke(args: &[&str]) -> Result<Output, (&'static str, &'static str, i32)> {
    let bin = std::env::var_os("AGY_CLI_BIN").unwrap_or_else(|| "agy".into());
    Command::new(bin).args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ("not-installed", "agy is not installed", 69)
        } else {
            ("provider-failed", "could not start agy", 1)
        }
    })
}
fn checked(args: &[&str]) -> Result<Output, (&'static str, &'static str, i32)> {
    let output = invoke(args)?;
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
    Ok(value)
}
fn auth() -> ResultValue {
    let version = match invoke(&["--version"]) {
        Err(("not-installed", _, _)) => {
            return Ok(
                json!({"installed": false, "version": null, "logged_in": null, "email": null}),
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
    if version.is_empty() {
        return Err(("invalid-output", "agy returned an invalid version", 65));
    }
    match checked(&["usage", "--json"]) {
        Err(("logged-out", _, _)) => {
            Ok(json!({"installed": true, "version": version, "logged_in": false, "email": null}))
        }
        result => {
            let value = parse_usage(&result?)?;
            let email = value.get("email").and_then(Value::as_str);
            Ok(json!({"installed": true, "version": version, "logged_in": true, "email": email}))
        }
    }
}
fn models() -> ResultValue {
    let output = checked(&["models"])?;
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
    Ok(json!({"models": models, "unparsed_lines": raw}))
}
fn usage() -> ResultValue {
    let mut raw = parse_usage(&checked(&["usage", "--json"])?)?;
    let mut windows = Vec::new();
    if let Some(items) = raw.get("windows").and_then(Value::as_array) {
        for item in items {
            let (Some(label), Some(used), Some(remaining)) = (
                item.get("label").and_then(Value::as_str),
                item.get("used_percent").and_then(Value::as_i64),
                item.get("remaining_percent").and_then(Value::as_i64),
            ) else {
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
                used_percent: used,
                remaining_percent: remaining,
                reset_at_epoch: reset,
                kind: None,
                model: None,
                allowance_percent_of_weekly: None,
            });
        }
    }
    redact(&mut raw);
    let summary = RateLimitSummary {
        non_weekly_label: None,
        non_weekly_remaining: None,
        non_weekly_reset_epoch: None,
        weekly_remaining: None,
        weekly_reset_epoch: None,
        weekly_reset_local: None,
    };
    let identity = TargetIdentity {
        provider: "agy".into(),
        name: "current".into(),
        target_file: String::new(),
    };
    let mut result = RateLimitResult::ok(identity, "agy", summary, windows);
    result.raw_usage = Some(raw);
    Ok(serde_json::to_value(result).unwrap())
}
fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let key = key.to_ascii_lowercase();
                if key.contains("token")
                    || key.contains("secret")
                    || key.contains("password")
                    || key.contains("api_key")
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
