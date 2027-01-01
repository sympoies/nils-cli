//! Retained Codex sources and private, local-only guarded deletion evidence.
use super::*;

pub(super) fn admit(
    context: &CliContext,
    request: &Request,
    tmux: &Path,
    agent_bin: Option<&Path>,
    origin: Origin,
) -> Result<Admission, CliError> {
    let (records, sources) = matching_sources(context, AgentKind::Codex, &request.resume, None)?;
    let deleted = if records.is_empty() {
        if origin == Origin::Daemon {
            resolve_history(AgentKind::Codex, &request.resume, None)?;
            return Err(deleted_codex::unknown());
        }
        Some(Box::new(deleted_source(context, request, tmux)?))
    } else {
        None
    };
    let mut original = deleted
        .as_ref()
        .map(|r| (r.account.clone(), r.provider_root.clone()));
    for record in &records {
        if !matches!(
            codex_account::next_transition_state(record),
            codex_account::NextTransitionState::Absent
        ) {
            return Err(refusal("resume-source-unknown"));
        }
        let (account, _) = codex_account::resume_source_binding(record)?;
        if request
            .account
            .as_ref()
            .is_some_and(|requested| requested != &account)
        {
            return Err(refusal("resume-account-mismatch"));
        }
        let root = session_provider_config_dir(record)
            .or_else(|| {
                nils_provider_resume::codex_sessions_root()
                    .and_then(|root| root.parent().map(Path::to_path_buf))
            })
            .ok_or_else(|| refusal("resume-source-unknown"))?;
        let root =
            fs::canonicalize(root).map_err(|error| history::root_error(AgentKind::Codex, error))?;
        let binding = (account, root);
        if original
            .as_ref()
            .is_some_and(|original| original != &binding)
        {
            return Err(refusal(if request.account.is_some() {
                "resume-account-mismatch"
            } else {
                "resume-source-unknown"
            }));
        }
        original = Some(binding);
        let mut requested_launch = record.clone();
        requested_launch.agent_args = request.agent_args.clone();
        if !runtime_environment::provider_facts::account_applicable(&requested_launch) {
            return Err(refusal("resume-unsupported"));
        }
    }
    let (account, config_dir) = original.expect("verified Codex source");
    codex_account::validate_account(&account).map_err(|_| refusal("resume-source-unknown"))?;
    let accounts = codex_account::list_accounts().map_err(|_| {
        if deleted.is_some() {
            deleted_codex::unknown()
        } else {
            refusal("resume-unsupported")
        }
    })?;
    if !accounts.iter().any(|entry| entry.account == account) {
        return Err(refusal("resume-account-mismatch"));
    }
    let recorded_cwd = if let Some(receipt) = &deleted {
        // Preserve the provider's spelling for the ordinary import. Discovery
        // has already compared its canonical identity to the receipt.
        receipt.rollout_cwd().or_else(|error| {
            // Only confirmed absence gets the history hint. A best-effort
            // match never overrides failed uniqueness or digest checks.
            resolve_history(AgentKind::Codex, &request.resume, Some(&config_dir))?;
            Err(error)
        })?
    } else {
        resolve_history(AgentKind::Codex, &request.resume, Some(&config_dir))?.cwd
    };
    let cwd = resolve_cwd(Some(&recorded_cwd)).map_err(|_| refusal("resume-unsupported"))?;
    if let Some(requested) = request.cwd.as_deref()
        && resolve_cwd(Some(requested)).map_err(|_| refusal("resume-unsupported"))? != cwd
    {
        return Err(refusal("resume-unsupported"));
    }
    let stop_gaps = observe_sources(context, &records, tmux, &cwd)?;
    if !codex_app_server::resume_transport_supported(&resolve_agent_bin(
        AgentKind::Codex,
        agent_bin,
    )) {
        return Err(refusal("resume-unsupported"));
    }
    Ok(Admission {
        deleted,
        stop_gaps,
        account,
        config_dir,
        cwd,
        history_scope: None,
        abandoned_sources: Vec::new(),
        _sources: sources,
    })
}

fn deleted_source(
    context: &CliContext,
    request: &Request,
    tmux: &Path,
) -> Result<deleted_codex::Receipt, CliError> {
    use deleted_codex::{Moment, unknown};

    let receipt = coordination::deleted_codex::verify(context, &request.resume, &Moment::current())
        .or_else(|error| {
            // Preserve the missing-history diagnostic. History can never
            // substitute for a missing or invalid registry entry.
            resolve_history(AgentKind::Codex, &request.resume, None)?;
            Err(error)
        })?;
    cli::resume_move::destination::ensure_unreserved(
        context,
        cli::resume_move::Provider::Codex,
        &request.resume,
    )
    .map_err(|_| unknown())?;
    // No record matched. Taking the vanished ID's lock here would reverse
    // capped creation's admission -> new record order for a reused ID.
    receipt.ensure_source_absent(context)?;
    if request
        .account
        .as_ref()
        .is_some_and(|account| account != &receipt.account)
    {
        return Err(refusal("resume-account-mismatch"));
    }
    if !runtime_environment::provider_facts::codex_account_applicable(&request.agent_args) {
        return Err(refusal("resume-unsupported"));
    }
    // Even if a boundary predates this boot, its tmux name can be in use.
    match verified_tmux_status_with_timeout(
        tmux,
        &exact_tmux_target(&receipt.tmux_session),
        DELETE_TERMINATION_PROBE_TIMEOUT,
    )
    .as_str()
    {
        "stopped" => {}
        "running" => return Err(refusal("resume-source-live")),
        _ => return Err(unknown()),
    }
    if receipt.current.process_group_id.is_none() && !runtime_is_from_prior_boot(&receipt.current) {
        return Err(unknown());
    }
    verify_stopped_process_runtime(&receipt.current, Duration::ZERO).map_err(|_| unknown())?;
    source_evidence::check_prior(&receipt.prior)?;
    Ok(receipt)
}

/// Start may prepare the ordinary private socket root. Checks never call this.
pub(super) fn prepare(args: &cli::StartArgs, context: &CliContext) -> Result<(), CliError> {
    if !codex_app_server::resume_runtime_ready(
        &resolve_agent_bin(AgentKind::Codex, args.agent_bin.as_deref()),
        &context.state_dir,
    ) {
        return Err(refusal("resume-unsupported"));
    }
    Ok(())
}
