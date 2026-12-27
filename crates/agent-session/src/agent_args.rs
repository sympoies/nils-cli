//! Validation for caller-supplied provider options.
use super::*;

pub(super) enum Invocation {
    Interactive,
    Run,
}

const CODEX_OPTIONS_ONLY: &str = "Codex agent arguments accept only options and their values. Use agent-session start --resume <PROVIDER_SESSION_ID> to resume a session.";

pub(super) fn codex_options_error() -> CliError {
    CliError::usage(
        "reserved-agent-arg",
        CODEX_OPTIONS_ONLY,
        Some(json!({"session_created":false,"safe_to_retry":false})),
    )
}

// Codex CLI 0.177.3 (interactive, resume and exec). Only exact, known
// options take separate values. Codex checks required values and their syntax.
fn validate_codex_agent_args(args: &[String], invocation: Invocation) -> Result<(), CliError> {
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(option) = args.next() {
        let takes_value = match option {
            "-i" | "--image" => {
                while args.next_if(|arg| !arg.starts_with('-')).is_some() {}
                continue;
            }
            "-c"
            | "--config"
            | "--enable"
            | "--disable"
            | "--remote"
            | "--remote-auth-token-env"
            | "--env"
            | "-m"
            | "--model"
            | "--local-provider"
            | "-p"
            | "--profile"
            | "-s"
            | "--sandbox"
            | "-C"
            | "--cd"
            | "--add-dir" => true,
            "-a" | "--ask-for-approval" => matches!(invocation, Invocation::Interactive),
            "--thread-source"
            | "--cyber-access-program"
            | "--output-schema"
            | "--color"
            | "-o"
            | "--output-last-message" => matches!(invocation, Invocation::Run),
            _ => match option.as_bytes() {
                [b'-', b'-', first, ..] | [b'-', first, ..] if first.is_ascii_alphanumeric() => {
                    false
                }
                _ => return Err(codex_options_error()),
            },
        };
        if takes_value {
            args.next_if(|arg| !arg.starts_with('-'));
        }
    }
    Ok(())
}

pub(super) fn validate_agent_args(
    agent: AgentKind,
    args: &[String],
    invocation: Invocation,
) -> Result<(), CliError> {
    if agent == AgentKind::Codex {
        return validate_codex_agent_args(args, invocation);
    }
    if agent != AgentKind::Claude {
        return Ok(());
    }
    for arg in args {
        if let Some(flag) = reserved_claude_resume_arg(arg) {
            return Err(CliError::usage(
                "reserved-agent-arg",
                format!(
                    "{flag} is managed by agent-session for durable Claude resume; do not pass it via --agent-arg"
                ),
                Some(json!({ "agent": agent.as_str(), "flag": flag })),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_stored_agent_args(
    record: &SessionRecord,
    agent: AgentKind,
) -> Result<(), CliError> {
    launch_env::from_record(record)?;
    if agent == AgentKind::Codex {
        validate_codex_agent_args(&record.agent_args, Invocation::Interactive).map_err(|_| {
            CliError::data(
                "session-not-resumable",
                format!("Cannot resume with the stored arguments. {CODEX_OPTIONS_ONLY}"),
                None,
            )
        })?;
    }
    let flag = match agent {
        AgentKind::Codex => record
            .agent_args
            .iter()
            .find_map(|arg| reserved_codex_resume_arg(arg)),
        AgentKind::Claude => record
            .agent_args
            .iter()
            .find_map(|arg| reserved_claude_resume_arg(arg)),
        AgentKind::Agy | AgentKind::Dsh => None,
    };
    if let Some(flag) = flag {
        return Err(CliError::data(
            "session-not-resumable",
            "session provider arguments conflict with durable resume identity",
            Some(json!({
                "id": record.id.clone(),
                "agent": record.agent.clone(),
                "flag": flag,
            })),
        ));
    }
    Ok(())
}
