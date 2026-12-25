use super::*;
use crate::startup::resume_metrics::{self, FinishOutcome, Sample};

/// Route a primary Claude session hook to the model observer and, for a
/// SessionStart(startup|resume), to the provider-idle readiness projection.
/// Returns whether the hook was consumed here.
pub(super) fn observe(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    raw_event_name: Option<&str>,
    raw: &Value,
) -> Result<bool, CliError> {
    if !matches!(
        raw_event_name,
        Some("SessionStart" | "PostModelSwitch" | "ModelSettings")
    ) || raw.get("agent_id").is_some()
    {
        return Ok(false);
    }
    let Some(provider_session) = raw
        .get("session_id")
        .or_else(|| raw.get("session_key"))
        .and_then(Value::as_str)
    else {
        return Ok(false);
    };
    let session_start = raw_event_name == Some("SessionStart");
    let resumed = session_start && raw.get("source").and_then(Value::as_str) == Some("resume");
    // An in-provider `/resume` moves the binding first, so the readiness and
    // the settings below belong to the conversation the provider now shows.
    let followed = if resumed {
        observe_resume(context, id, runtime_id, provider_session)
    } else {
        Ok(())
    };
    // Readiness is the resumed runtime's only idle signal and takes no record
    // lock, so it settles before best-effort model persistence can contend.
    let ready = if session_start
        && matches!(
            raw.get("source").and_then(Value::as_str),
            Some("startup" | "resume")
        ) {
        let observed = resumed.then(Sample::now);
        observe_session_ready(context, id, runtime_id, provider_session, observed)
    } else {
        Ok(())
    };
    let _ = crate::session_model::observe_claude_hook(
        context,
        id,
        runtime_id,
        provider_session,
        raw,
        session_start,
    );
    followed.and(ready).map(|()| true)
}

fn observe_resume(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    provider_session: &str,
) -> Result<(), CliError> {
    let record = load_session_record(context, id)?;
    if record.agent != AgentKind::Claude.as_str()
        || record
            .runtime
            .as_ref()
            .is_none_or(|runtime| runtime.launch_id != runtime_id)
    {
        return Ok(());
    }
    crate::conversation::observe_resume_hook(context, &record, provider_session)
}

/// Claude reports SessionStart(startup|resume) once its composer accepts
/// input, but no turn event follows a resume without a prompt. Only a fresh
/// `starting` projection of this exact runtime and bound conversation becomes
/// provider-reported idle; any turn or attention evidence already wins.
fn observe_session_ready(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    provider_session: &str,
    observed: Option<Sample>,
) -> Result<(), CliError> {
    let record = load_session_record(context, id)?;
    let Some(_) = record
        .runtime
        .as_ref()
        .filter(|runtime| runtime.launch_id == runtime_id)
    else {
        return Ok(());
    };
    // agent-hook forwards a runtime-scoped projection, not the raw id.
    if record.agent != AgentKind::Claude.as_str()
        || !crate::session_model::provider_session_matches(&record, provider_session)
    {
        return Ok(());
    }
    if let Some(observed) = observed {
        resume_metrics::finish(context, &record, FinishOutcome::Succeeded, observed);
    }
    settle_starting(context, &record, None).map(|_| ())
}
