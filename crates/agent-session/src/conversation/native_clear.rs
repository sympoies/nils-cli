//! A Claude `/clear` typed in the provider TUI.
use super::*;
use crate::provider_continuity::Kind;

/// Bind the new conversation of a `SessionStart(source=clear)` hook and record
/// it as a `clear` continuity link, as `agent-session clear` does. The hook
/// must come from the session's own live runtime, so the runtime identity is
/// unchanged and only the provider conversation is new.
pub(crate) fn observe_clear_hook(
    context: &CliContext,
    id: &str,
    runtime_id: &str,
    session_id: &str,
) -> Result<(), CliError> {
    let record = load_session_record(context, id)?;
    if record.agent != "claude"
        || record
            .runtime
            .as_ref()
            .is_none_or(|runtime| runtime.launch_id != runtime_id)
    {
        return Err(CliError::data(
            "provider-hook-runtime-mismatch",
            "provider hook runtime does not match the active session runtime",
            None,
        ));
    }
    observe(context, &record, session_id, Some(Kind::Clear))
}
