//! Diagnostic locations are provider-relative patterns, never host paths.
use super::*;

pub(crate) fn missing_history(agent: AgentKind) -> CliError {
    let location = match agent {
        AgentKind::Claude => "projects/*/<id>.jsonl",
        AgentKind::Codex => "sessions/**/*.jsonl",
        _ => return refusal("resume-unsupported"),
    };
    refusal("resume-history-missing").with_hint(format!(
        "Searched {location} under the selected provider configuration directory"
    ))
}

pub(crate) fn root_error(agent: AgentKind, error: io::Error) -> CliError {
    if error.kind() == io::ErrorKind::NotFound {
        missing_history(agent)
    } else {
        refusal("resume-source-unknown")
    }
}

pub(super) fn resolve_history(
    agent: AgentKind,
    id: &str,
    config_dir: Option<&Path>,
) -> Result<ProviderResumeSource, CliError> {
    use nils_provider_resume as provider;
    let (kind, root) = match agent {
        AgentKind::Claude => (
            ResumeProvider::Claude,
            config_dir
                .map(|dir| dir.join("projects"))
                .or_else(provider::claude_projects_root),
        ),
        AgentKind::Codex => (
            ResumeProvider::Codex,
            config_dir
                .map(|dir| dir.join("sessions"))
                .or_else(provider::codex_sessions_root),
        ),
        _ => return Err(refusal("resume-unsupported")),
    };
    let root = root.ok_or_else(|| refusal("resume-source-unknown"))?;
    let source =
        provider::resolve_managed_resume_source_in(kind, &root, id).map_err(
            |error| match error {
                ResumeResolveError::NotFound => missing_history(agent),
                _ => refusal("resume-source-unknown"),
            },
        )?;
    Ok(ProviderResumeSource {
        cwd: source.cwd,
        capture_method: source.capture_method.into(),
    })
}

pub(crate) fn import_source(
    args: &ProviderResumeImportArgs,
) -> Result<ProviderResumeSource, CliError> {
    if args.ordinary_start.is_some() {
        resolve_history(
            args.agent,
            &args.provider_resume_id,
            args.provider_config_dir.as_deref(),
        )
    } else {
        resolve_provider_resume_source(
            args.agent,
            &args.provider_resume_id,
            args.history_account
                .as_ref()
                .and_then(history_archive::ResumeAccount::claude_dir)
                .or(args.provider_config_dir.as_deref()),
            args.agent_profile.as_deref(),
        )
    }
}
