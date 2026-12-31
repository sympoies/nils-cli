//! Activity admission and an optional post-admission Claude display update.
use crate::{
    ACTIVITY_EVENT_COMMAND, AgentKind, CliContext, activity, cli, render_activity_text,
    render_error, render_single_success,
};
#[cfg(target_os = "linux")]
use agent_hook::session_metadata::{DISPLAY_CHANNEL, display_result, request_display};

pub(super) fn run(context: &CliContext, args: cli::ActivityEventArgs) -> i32 {
    let retry_agent = std::env::var(activity::ACTIVITY_RETRY_PROVIDER_ENV)
        .ok()
        .and_then(|provider| AgentKind::from_name(&provider));
    let mut bytes = Vec::new();
    #[cfg(target_os = "linux")]
    let mut display = None;
    let result = activity::read_event_from_stdin(&mut bytes).and_then(|event| {
        if retry_agent.is_some() {
            return activity::ingest_event_retry(context, &args.id, event);
        }
        #[cfg(target_os = "linux")]
        if args.format == nils_common::cli_contract::OutputFormat::Json
            && event.provider == "claude"
            && std::env::var(DISPLAY_CHANNEL).as_deref() == Ok("1")
            && let Some((id, runtime)) = activity::provider_hook_runtime_from_env()
            && id == args.id
            && runtime == event.runtime_id
            && let Some(session) = &event.provider_session_id
        {
            display = Some((runtime, session.clone()));
        }
        activity::ingest_event(context, &args.id, event)
    });
    if let Some(agent) = retry_agent {
        match &result {
            Ok(_) => activity::clear_hook_diagnostic(context, agent),
            Err(error) => activity::record_hook_diagnostic(context, agent, error.code()),
        }
    }
    let result = match result {
        Ok(result) => result,
        Err(err) => return render_error(ACTIVITY_EVENT_COMMAND, args.format, err),
    };
    let status = render_single_success(
        ACTIVITY_EVENT_COMMAND,
        args.format,
        &result,
        render_activity_text,
    );
    #[cfg(target_os = "linux")]
    if status == crate::exit::SUCCESS
        && let Some((runtime, session)) = display
    {
        let result = display_result(&args.id, &bytes, status);
        let _ = receive_display(context, &args.id, &runtime, &session, &result);
    }
    status
}

#[cfg(target_os = "linux")]
fn receive_display(
    context: &CliContext,
    id: &str,
    runtime: &str,
    session: &str,
    result: &[u8; 36],
) -> Option<()> {
    let socket = request_display(result)?;
    // One projected label (128 bytes), effort, session digest and JSON keys.
    // Reject truncation and never let the sender select another hook operation.
    let mut bytes = [0; 513];
    let n = socket.recv(&mut bytes).ok()?;
    if n == bytes.len() {
        return None;
    }
    let payload = &bytes[..n];
    let data: serde_json::Value = serde_json::from_slice(payload).ok()?;
    if data["hook_event_name"] != "ModelSettings"
        || data["session_id"] != session
        || data.as_object()?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "hook_event_name" | "session_id" | "model" | "to_model" | "reasoning_effort"
            )
        })
    {
        return None;
    }
    let agent = AgentKind::Claude;
    let input = activity::ProviderHookInput {
        id,
        runtime_id: runtime,
        payload,
        attention_authority: None,
    };
    match activity::ingest_provider_hook_input(context, agent, Some("ModelSettings"), input) {
        Ok(true) => activity::clear_hook_diagnostic(context, agent),
        Ok(false) => {}
        Err(error) => activity::record_hook_diagnostic(context, agent, error.code()),
    }
    Some(())
}
