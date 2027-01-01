//! HTTP creation, shared by fresh and account-bound resumed launches.
use super::*;
use axum::extract::{FromRequest, Request};

pub(super) mod attested;

pub(super) async fn create_handler(
    State(state): State<Arc<ServeState>>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let (mut body, attestation) = if attested::selected(&headers) {
        match attested::admit(&state, &headers, request).await {
            Ok((body, verified)) => (body, Some(verified)),
            Err(response) => return response,
        }
    } else {
        match Json::<create_body::CheckedCreateBody>::from_request(request, &state).await {
            Ok(Json(create_body::CheckedCreateBody(body))) => (body, None),
            Err(rejection) => return rejection.into_response(),
        }
    };
    if let Some(response) = deny_unauthorized(&state, &headers) {
        return response;
    }
    if let Some(model) = body.model.take() {
        if body.agent != "agy" || body.resume.is_some() || body.provider_resume_id.is_some() {
            return envelope_err(crate::agy::model_unsupported());
        }
        if body
            .launch_env
            .insert(crate::agy::MODEL_ENV.into(), model)
            .is_some()
        {
            return envelope_err(CliError::usage(
                "launch-env-key-duplicate",
                "select the agy model only once",
                None,
            ));
        }
    }
    if body.resume.is_some() || body.resume_account_explicit.is_some() {
        return envelope_err(crate::start_resume::refusal("resume-unsupported"));
    }
    if AgentKind::from_name(&body.agent) == Some(AgentKind::Codex)
        && body.provider_resume_id.is_none()
        && let Err(error) = crate::validate_agent_args(
            AgentKind::Codex,
            &body.agent_args,
            crate::Invocation::Interactive,
        )
    {
        return envelope_err(error);
    }
    if let Err(error) = crate::launch_env::validate(&body.launch_env) {
        return envelope_err(error);
    }
    if let Err(error) =
        crate::notice::start::validate_prepared(&body.notice, body.prompt.as_deref())
    {
        return envelope_err(error);
    }
    let origin = match body.origin_fields() {
        Ok(origin) => origin,
        Err(error) => return envelope_err(error),
    };
    if let Err(error) = body.admit_session_mode(&state.context).await {
        return envelope_err(error);
    }
    let operation = body.operation();
    let id = match crate::lifecycle::start_id(
        &state.context,
        body.id.as_deref(),
        AgentKind::from_name(&body.agent).unwrap_or(AgentKind::Codex),
        match &body.title {
            CreateTitleInput::Value(title) => Some(title.as_str()),
            _ => None,
        },
    ) {
        Ok(id) => id,
        Err(error) => return envelope_err(error),
    };
    let context = state.context.clone();
    let before = load_session_record(&context, &id).ok();
    let caller = lifecycle_request::authenticated(&state, &headers);
    let is_attested = attestation.is_some();
    let mut response =
        create_handler_inner(State(state), headers, Json(body), origin, attestation).await;
    if is_attested && response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::CREATED;
    }
    crate::lifecycle::response(caller, &context, &id, operation, before, response).await
}

pub(super) async fn create_handler_inner(
    State(state): State<Arc<ServeState>>,
    headers: HeaderMap,
    Json(mut body): Json<CreateBody>,
    origin: crate::origin::Fields,
    attestation: Option<attested::Verified>,
) -> Response {
    if let Some(resp) = deny_unauthorized(&state, &headers) {
        return resp;
    }
    body.lifecycle.serve = true;
    let replaces = match body
        .replaces
        .as_ref()
        .map(crate::admission::replacement_id)
        .transpose()
    {
        Ok(id) => id.map(str::to_owned),
        Err(error) => return envelope_err(error),
    };
    let Some(agent) = AgentKind::from_name(&body.agent) else {
        return envelope_err(CliError::usage(
            "invalid-agent",
            format!("unknown agent: {}", body.agent),
            None,
        ));
    };
    if agent == AgentKind::Dsh {
        return envelope_err(CliError::usage(
            "unsupported-agent",
            "DSH sessions are no longer supported; create a session with a supported agent",
            Some(json!({ "agent": body.agent })),
        ));
    }
    if agent == AgentKind::Agy && body.agent_profile.is_some() {
        return envelope_err(CliError::usage(
            "agy-launch-overrides-unsupported",
            "agy launch does not accept a provider launch profile",
            None,
        ));
    }
    let resuming = body.resume.is_some();
    let mut agy_account = None;
    if !resuming && let Some(account) = body.account.take() {
        if body.codex_account.is_some() || body.claude_account.is_some() {
            return envelope_err(CliError::usage(
                "invalid-account",
                "account cannot be combined with a provider account",
                None,
            ));
        }
        match agent {
            AgentKind::Agy if body.provider_resume_id.is_some() => {
                return envelope_err(CliError::usage(
                    "agy-account-provider-resume-conflict",
                    "agy account selection requires a fresh session",
                    None,
                ));
            }
            AgentKind::Agy => agy_account = Some(account),
            AgentKind::Codex => body.codex_account = Some(account),
            AgentKind::Claude => body.claude_account = Some(account),
            _ => {
                return envelope_err(CliError::usage(
                    "invalid-account",
                    "account requires Codex, Claude or agy",
                    None,
                ));
            }
        }
    }
    if resuming
        && (body.agent_profile.is_some()
            || body.provider_resume_id.is_some()
            || body.codex_account.is_some()
            || body.claude_account.is_some())
    {
        return envelope_err(crate::start_resume::refusal("resume-unsupported"));
    }
    let launch_profile = match body.agent_profile.as_deref() {
        Some(id) => {
            let Some(profile) = state.launch_profiles.get(id) else {
                return envelope_err(CliError::usage(
                    "unknown-agent-profile",
                    "the requested agent profile is not configured on this machine",
                    Some(json!({ "agent_profile": id })),
                ));
            };
            if profile.agent != agent {
                return envelope_err(CliError::usage(
                    "agent-profile-agent-conflict",
                    "the requested agent profile does not match the base agent",
                    Some(json!({
                        "agent": agent.as_str(),
                        "agent_profile": id,
                    })),
                ));
            }
            let profile = profile.clone();
            // Profiles cannot select broker accounts. Readiness can run the provider.
            if let Err(error) = crate::admission::check_claude_account(&state.context, agent, false)
            {
                return envelope_err(error);
            }
            let readiness_profile = profile.clone();
            let ready =
                match tokio::task::spawn_blocking(move || readiness_profile.is_ready()).await {
                    Ok(ready) => ready,
                    Err(_) => return join_err(),
                };
            if !ready {
                return envelope_err(CliError::runtime(
                    "agent-profile-unavailable",
                    "the requested agent profile is not ready on this machine",
                    Some(json!({ "agent_profile": id })),
                ));
            }
            Some(profile)
        }
        None => None,
    };
    let context = state.context.clone();
    let title_supplied = body.title.is_supplied();
    let title = body.title.into_value();
    let title_state = body.title_state.map(SessionTitleState::from);
    let (title, title_state) = match title_state {
        Some(title_state) => {
            match canonicalize_structured_title_pair(title, title_supplied, title_state) {
                Ok(pair) => pair,
                Err(err) => return envelope_err(err),
            }
        }
        None => (title, None),
    };
    if !resuming
        && let Err(err) = validate_create_accounts(
            agent,
            body.codex_account.is_some(),
            body.claude_account.is_some(),
            launch_profile.is_some(),
            body.provider_resume_id.is_some(),
        )
    {
        return envelope_err(err);
    }
    let mut initial_lineage = match create_body_lineage(
        &state.machine,
        body.lineage.as_ref(),
        body.work.as_ref(),
        body.role.as_ref(),
    ) {
        Ok(initial_lineage) => initial_lineage,
        Err(err) => return envelope_err(err),
    };
    if let Some(verified) = attestation {
        verified.set_lineage(&state.machine, &mut initial_lineage);
    }
    initial_lineage.origin = origin;
    if let Some(provider_resume_id) = body.provider_resume_id {
        if body.cwd.is_some() {
            return envelope_err(CliError::usage(
                "provider-resume-cwd-conflict",
                "provider_resume_id mode resolves cwd from provider history; omit cwd",
                None,
            ));
        }
        if body.prompt.is_some() {
            return envelope_err(CliError::usage(
                "provider-resume-prompt-conflict",
                "provider_resume_id mode imports an existing provider session; omit prompt",
                None,
            ));
        }
        if launch_profile
            .as_ref()
            .is_some_and(|profile| profile.provider_config_dir.is_none())
        {
            return envelope_err(CliError::runtime(
                "agent-profile-provider-root-unavailable",
                "the requested agent profile does not declare a provider configuration root for resume import",
                launch_profile
                    .as_ref()
                    .map(|profile| json!({ "agent_profile": profile.id })),
            ));
        }
        let args = ProviderResumeImportArgs {
            lifecycle: body.lifecycle,
            history_account: None,
            ordinary_start: None,
            replaces,
            launch_env: body.launch_env,
            title_mode: body.title_mode,
            agent,
            provider_resume_id,
            title,
            title_state,
            id: body.id,
            coordination_mode: body.coordination_mode,
            tmux_bin: Some(state.tmux_bin.clone()),
            agent_bin: launch_profile
                .as_ref()
                .map(|profile| profile.agent_bin.clone()),
            agent_profile: launch_profile.as_ref().map(|profile| profile.id.clone()),
            provider_config_dir: launch_profile
                .as_ref()
                .and_then(|profile| profile.provider_config_dir.clone()),
            profile_auto_resume_supported: launch_profile
                .as_ref()
                .map(|profile| profile.auto_resume_supported),
            profile_graceful_shutdown: launch_profile
                .as_ref()
                .and_then(|profile| profile.graceful_shutdown)
                .map(|mode| mode.as_str().to_string()),
            codex_usage_account: launch_profile
                .as_ref()
                .and_then(|profile| profile.codex_usage_account.clone()),
            agent_args: body.agent_args,
            initial_lineage,
            format: nils_common::cli_contract::OutputFormat::Json,
        };
        let mutation = tmux_cache::Mutation(state.tmux_cache.clone());
        return match tokio::task::spawn_blocking(move || {
            let _mutation = mutation;
            let _journal_owner = crate::lifecycle::ServeGuard::enter("create");
            start_provider_resume_session(&context, None, args)
        })
        .await
        {
            Ok(Ok(view)) => {
                envelope_ok(json!({ "machine": state.machine, "session": view.result }))
            }
            Ok(Err(err)) => envelope_err(err),
            Err(_) => join_err(),
        };
    }
    let resume_account_explicit = body
        .resume_account_explicit
        .or_else(|| resuming.then_some(body.account.is_some()));
    let explicit_account = body.codex_account;
    let codex_account_applicable = agent != AgentKind::Codex
        || crate::runtime_environment::provider_facts::codex_account_applicable(&body.agent_args);
    if !resuming && !codex_account_applicable && explicit_account.is_some() {
        return envelope_err(CliError::usage(
            "codex-account-provider-conflict",
            "codex account selection is not applicable for this provider configuration",
            None,
        ));
    }
    let (selected_account, selection_source) = if resuming {
        match super::resume_start::resolve_codex_account(
            &state,
            crate::start_resume::Request {
                agent: body.agent.clone(),
                resume: body.resume.clone().unwrap(),
                cwd: body.cwd.as_ref().map(PathBuf::from),
                account: body.account.clone(),
                agent_profile: body.agent_profile.clone(),
                agent_args: body.agent_args.clone(),
            },
        )
        .await
        {
            Ok(selection) => selection,
            Err(error) => return envelope_err(error),
        }
    } else if !codex_account_applicable {
        (None, None)
    } else {
        match tokio::task::spawn_blocking(move || {
            let _journal_owner = crate::lifecycle::ServeGuard::enter("create");
            resolve_initial_codex_account(agent, explicit_account)
        })
        .await
        {
            Ok(Ok(selection)) => selection,
            Ok(Err(error)) => return envelope_err(error),
            Err(_) => return join_err(),
        }
    };
    // Profiles own their root. A custom endpoint must not borrow the broker
    // default, but an explicit request still goes through account validation.
    let local_claude = agent == AgentKind::Claude
        && launch_profile.is_none()
        && crate::runtime_environment::provider_facts::custom_claude_endpoint(&body.agent_args);
    let claude_account = if !resuming
        && agent == AgentKind::Claude
        && launch_profile.is_none()
        && (!local_claude || body.claude_account.is_some())
    {
        let explicit_claude_account = body.claude_account.clone();
        match tokio::task::spawn_blocking(move || {
            let _journal_owner = crate::lifecycle::ServeGuard::enter("create");
            crate::claude_account::resolve_initial_account(explicit_claude_account)
        })
        .await
        {
            Ok(Ok(_)) if local_claude => {
                return envelope_err(crate::session_config_dir::local_claude::account_conflict());
            }
            Ok(Ok(selection)) => {
                selection.map(|(account, selection_source)| crate::InitialClaudeAccount {
                    account,
                    selection_source,
                })
            }
            Ok(Err(error)) => return envelope_err(error),
            Err(_) => return join_err(),
        }
    } else {
        None
    };
    let prompt = body.prompt;
    let deferred_prompt = selected_account.as_ref().and_then(|_| prompt.clone());
    body.lifecycle.deferred_prompt_digest = deferred_prompt
        .as_deref()
        .map(|text| crate::coordination::digest_bytes(text.as_bytes()));
    body.lifecycle.account = claude_account.as_ref().map(|a| a.account.clone());
    let args = cli::StartArgs {
        lifecycle: body.lifecycle,
        replaces,
        agy_account,
        model: None,
        resume: body.resume,
        move_id: None,
        check_resume: false,
        initial_resume_account_explicit: resume_account_explicit,
        workspace: None,
        title_mode: match body.title_mode {
            crate::display_metadata::TitleMode::Auto => "auto",
            crate::display_metadata::TitleMode::Pinned => "pinned",
        }
        .into(),
        app_server_managed: true,
        initial_codex_account: selected_account.clone(),
        initial_codex_account_source: selection_source,
        initial_title_state: title_state,
        initial_agent_profile: launch_profile.as_ref().map(|profile| profile.id.clone()),
        initial_provider_config_dir: launch_profile
            .as_ref()
            .and_then(|profile| profile.provider_config_dir.clone()),
        initial_claude_account_dir: None,
        initial_profile_auto_resume_supported: launch_profile
            .as_ref()
            .map(|profile| profile.auto_resume_supported),
        initial_profile_graceful_shutdown: launch_profile
            .as_ref()
            .and_then(|profile| profile.graceful_shutdown)
            .map(|mode| mode.as_str().to_string()),
        initial_codex_usage_account: launch_profile
            .as_ref()
            .and_then(|profile| profile.codex_usage_account.clone()),
        initial_lineage: Some(initial_lineage),
        agent,
        cwd: body.cwd.map(PathBuf::from),
        title,
        id: body.id,
        prompt: if selected_account.is_some() {
            None
        } else {
            prompt
        },
        prompt_file: None,
        prompt_stdin: false,
        notice: body.notice,
        tmux_bin: Some(state.tmux_bin.clone()),
        agent_bin: launch_profile
            .as_ref()
            .map(|profile| profile.agent_bin.clone()),
        agent_args: body.agent_args,
        coordination_mode: body.coordination_mode,
        session_mode: body
            .session_mode
            .as_ref()
            .and_then(Value::as_str)
            .map(str::to_string),
        launch_env: body
            .launch_env
            .into_iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect(),
        paste_delay_ms: cli::DEFAULT_PASTE_DELAY_MS,
        via_console: false,
        console_operation: Default::default(),
        machine: None,
        account: if resuming {
            selected_account.clone().or(body.account)
        } else {
            None
        },
        agent_profile: None,
        no_parent: false,
        parent: Default::default(),
        forge_initiator: None,
        attest_role: false,
        role: None,
        program: None,
        issues: Vec::new(),
        no_inherit_work: false,
        format: nils_common::cli_contract::OutputFormat::Json,
    };
    let mutation = tmux_cache::Mutation(state.tmux_cache.clone());
    match tokio::task::spawn_blocking(move || {
        let _mutation = mutation;
        let _journal_owner = crate::lifecycle::ServeGuard::enter("create");
        crate::start_session_with_claude_account(
            &context,
            args,
            StartFailureDisposition::ReturnError,
            claude_account,
        )
    })
    .await
    {
        Ok(Ok(mut view)) => {
            if !view.replayed && selected_account.is_some() {
                let Some(launch_id) = view
                    .result
                    .session_incarnation
                    .as_deref()
                    .map(str::to_string)
                else {
                    return status_json(
                        StatusCode::CONFLICT,
                        "codex-account-unsupported",
                        "created Codex session does not support account binding",
                    );
                };
                let requested_account = selected_account.as_deref().unwrap_or_default();
                let binding = match wait_for_account_binding(
                    &state,
                    &view.result.id,
                    &launch_id,
                    requested_account,
                    1,
                )
                .await
                {
                    Ok(binding) => binding,
                    Err(response) => return response,
                };
                view.result.codex_account = binding;
                let mut acknowledged = true;
                if let Some(prompt) = deferred_prompt {
                    let Some(handle) = wait_for_codex_control_within(
                        &state,
                        &view.result.id,
                        &launch_id,
                        CODEX_CREATE_PROMPT_CONTROL_WAIT,
                    )
                    .await
                    else {
                        return status_json(
                            StatusCode::CONFLICT,
                            "structured-prompt-unavailable",
                            "structured prompt control is not ready for this session",
                        );
                    };
                    match submit_structured_prompt_locked(
                        &state,
                        &view.result.id,
                        &launch_id,
                        StructuredPromptGuards {
                            expected_binding: Some((requested_account, 1)),
                            ..Default::default()
                        },
                        &handle,
                        &prompt,
                    )
                    .await
                    {
                        Ok(acceptance) => acknowledged = acceptance.history_turn_id.is_some(),
                        Err(response) => return response,
                    }
                }
                if let Some(pending) = view.pending_launch.take() {
                    let context = state.context.clone();
                    match tokio::task::spawn_blocking(move || {
                        pending.confirm(&context, acknowledged)
                    })
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => return envelope_err(error.into()),
                        Err(_) => return join_err(),
                    }
                }
            }
            let mut data = view.resume_data();
            data["machine"] = json!(state.machine);
            envelope_ok(data)
        }
        Ok(Err(err)) => envelope_err(err),
        Err(_) => join_err(),
    }
}
