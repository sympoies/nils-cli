//! Read one usage projection without session-view enrichment or reconciliation.
use serde::Serialize;

use super::{ContextUsage, binding, projection};
use crate::{
    CliContext, CliError, OutputFormat, cli::SessionRefArgs, conversation,
    ensure_same_session_identity, load_session_record, render_error, render_single_success,
    runtime_environment::provider_facts,
};

const COMMAND: &str = "context-usage";

#[derive(Debug, Serialize)]
struct UsageView {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_usage: Option<ContextUsage>,
}

pub(crate) fn run(context: &CliContext, args: SessionRefArgs) -> i32 {
    match read(context, &args.id, || {}) {
        Ok(view) => render_single_success(COMMAND, args.format, &view, |view| {
            match view
                .context_usage
                .as_ref()
                .and_then(|usage| usage.used_tokens)
            {
                Some(count) => format!("{count}\n"),
                None => "unavailable\n".into(),
            }
        }),
        Err(err) => error(args.format, err),
    }
}

pub(crate) fn error(format: OutputFormat, mut err: CliError) -> i32 {
    // Loader diagnostics can contain paths, record values and provider identities.
    err.0.message = format!("cannot read context usage ({})", err.code());
    err.0.details = None;
    err.0.hint = None;
    render_error(COMMAND, format, err)
}

fn read(
    context: &CliContext,
    id: &str,
    after_projection: impl FnOnce(),
) -> Result<UsageView, CliError> {
    let record = load_session_record(context, id)?;
    crate::claude_structured::refuse(&record)?;
    if record.provider_resume.is_none() {
        return Ok(UsageView {
            id: record.id,
            context_usage: None,
        });
    }
    let original = binding(&record);
    let context_usage = projection(context, &record);
    after_projection();

    // Resolve a prefix once. A native conversation switch may precede the
    // session record update, so also check live evidence before returning.
    let changed = || CliError::runtime("session-runtime-changed", "session binding changed", None);
    let current = load_session_record(context, &record.id).map_err(|_| changed())?;
    ensure_same_session_identity(&record, &current)?;
    if original != binding(&current)
        || (record.agent == "claude"
            && provider_facts::claude_window(&record) != provider_facts::claude_window(&current))
        || !conversation::binding_is_current(context, &current)
    {
        return Err(changed());
    }
    Ok(UsageView {
        id: record.id,
        context_usage,
    })
}

#[cfg(test)]
mod tests;
