//! Versioned display-only session notices and guarded CLI delivery.
pub(crate) mod batch;
mod envelope;
pub(crate) mod generated;
pub mod labels;
pub(crate) mod launch;
pub(crate) mod start;
mod start_delivery;
pub(crate) mod terminal;
pub(crate) use start_delivery::paste_start;
mod summary;
pub use batch::BatchArgs;
pub use envelope::{NoticeEnvelope, NoticeError, ParsedNotice, parse_notice};
pub(crate) use summary::render_summary;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::{Args, ValueHint};
use nils_common::cli_contract::OutputFormat;

use crate::{CliContext, CliError, cli, send_guard};

pub(crate) fn release_start(
    context: &CliContext,
    notice: &StartNoticeArgs,
    record: &crate::SessionRecord,
    kind: crate::LaunchKind,
) -> Result<(), CliError> {
    if notice.notice_kind.is_some()
        && (record.provider_resume.as_ref().is_some_and(|p| {
            p.provider == "claude" && p.capture_method == "claude-explicit-session-id"
        }) || (record.agent == "codex" && record.provider_resume.is_none()))
    {
        let text =
            std::fs::read_to_string(record.prompt_file.as_deref().unwrap_or("")).map_err(|_| {
                CliError::runtime(
                    "launch-notice-unavailable",
                    "initial notice binding unavailable",
                    None,
                )
            })?;
        launch::save(context, record, &text)?;
    }
    crate::release_held_runtime(context, record, kind)
}

/// Explicit rollout gate; unset, empty and all values except `1` keep writers off.
pub const WRITERS_ENV: &str = "AGENT_SESSION_NOTICE_WRITERS";

#[derive(Debug, Args)]
pub struct NoticeArgs {
    /// Session id or unambiguous prefix.
    pub session: String,
    /// Generic event kind, for example schedule.tick.
    #[arg(long)]
    pub kind: String,
    /// Self-asserted producer label; never a verified identity.
    #[arg(long)]
    pub source: String,
    /// Display identifier; independent of the transport idempotency key.
    #[arg(long)]
    pub id: Option<String>,
    /// One line of 1..70 Unicode scalars, rendered after the kind label.
    #[arg(long)]
    pub summary: Option<String>,
    /// UTF-8 body file; bytes are retained exactly.
    #[arg(
        long,
        required_unless_present = "text_stdin",
        conflicts_with = "text_stdin",
        value_hint = ValueHint::FilePath
    )]
    pub body_file: Option<PathBuf>,
    #[arg(long, required_unless_present = "body_file")]
    pub text_stdin: bool,
    /// Wait for a busy runtime to become idle before submitting the notice.
    #[arg(long)]
    pub queue: bool,
    #[command(flatten)]
    pub guards: send_guard::GuardArgs,
    #[arg(long, value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Default, Args, serde::Deserialize, serde::Serialize)]
pub struct StartNoticeArgs {
    /// Mark this initial prompt as a notice (requires the notice writer rollout gate).
    #[arg(long, requires = "notice_source")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_kind: Option<String>,
    #[arg(long, requires = "notice_kind")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_source: Option<String>,
    #[arg(long, requires = "notice_kind")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_id: Option<String>,
}

fn error(error: NoticeError) -> CliError {
    let code = match error {
        NoticeError::InvalidField(_) => "invalid-notice-field",
        NoticeError::EmptyBody => "empty-notice-body",
        NoticeError::DoubleHeader => "double-notice-header",
    };
    CliError::usage(code, error.to_string(), None)
}

fn require_enabled() -> Result<(), CliError> {
    if writers_enabled() {
        return Ok(());
    }
    Err(CliError::runtime(
        "notice-writers-disabled",
        "notice writers are disabled; deploy compatible readers before setting AGENT_SESSION_NOTICE_WRITERS=1",
        None,
    ))
}

pub(crate) fn writers_enabled() -> bool {
    std::env::var(WRITERS_ENV).as_deref() == Ok("1")
}

pub(crate) fn prepare_start(args: &mut cli::StartArgs) -> Result<(), CliError> {
    let Some(kind) = args.notice.notice_kind.as_deref() else {
        return Ok(());
    };
    let metadata = NoticeEnvelope::new(
        kind,
        args.notice.notice_source.as_deref().unwrap_or(""),
        args.notice.notice_id.as_deref(),
    )
    .map_err(error)?;
    require_enabled()?;
    let body = crate::read_prompt(&args.prompt, args.prompt_file.as_deref(), args.prompt_stdin)?;
    args.prompt = Some(
        metadata
            .encode(body.as_deref().unwrap_or(""))
            .map_err(error)?,
    );
    args.prompt_file = None;
    args.prompt_stdin = false;
    Ok(())
}

pub(crate) fn run(context: &CliContext, mut args: NoticeArgs) -> i32 {
    let format = args.format;
    let result = (|| {
        // Validate before reading stdin/body files, loading a record or claiming a key.
        let metadata =
            NoticeEnvelope::new(&args.kind, &args.source, args.id.as_deref()).map_err(error)?;
        if let Some(summary) = args.summary.as_deref() {
            summary::validate(summary)?;
        }
        require_enabled()?;
        if args.queue && args.guards.idempotency_key.is_none() {
            return Err(CliError::usage(
                "notice-queue-requires-idempotency-key",
                "queued notices require --idempotency-key for at-most-once delivery",
                None,
            ));
        }
        let body = crate::read_prompt(&None, args.body_file.as_deref(), args.text_stdin)?;
        let body = body.as_deref().unwrap_or("");
        let text = if let Some(summary) = args.summary.as_deref() {
            metadata.encode(&render_summary(&args.kind, summary, body))
        } else {
            // Compatibility fallback for coordinator and monitoring bridge notice CLI integration v1.
            metadata.encode(body)
        }
        .map_err(error)?;
        args.guards.require_idle = true;
        args.guards.require_empty_composer = true;
        args.guards.notice_envelope = true;
        let mut pending_deadline = None;
        loop {
            match crate::send::send_to_session(
                context,
                cli::SendArgs {
                    sender: None,
                    origin: None,
                    id: args.session.clone(),
                    text: Some(text.clone()),
                    text_stdin: false,
                    keys: vec![cli::SpecialKey::Enter],
                    allow_blocked: false,
                    expect_label: None,
                    guards: args.guards.clone(),
                    tmux_bin: args.tmux_bin.clone(),
                    format,
                },
            ) {
                Err(error) if args.queue && queue_retryable(&error) => {
                    const POLL: Duration = Duration::from_millis(250);
                    if error.code() == "send-provider-event-pending" {
                        // The event writer needs the record lock released by send_to_session.
                        // Bound this wait from the first pending refusal, not the busy turn.
                        let deadline = *pending_deadline.get_or_insert_with(|| {
                            Instant::now() + crate::prompt_delivery::provider_event::QUEUE_WAIT
                        });
                        std::thread::sleep(
                            POLL.min(deadline.saturating_duration_since(Instant::now())),
                        );
                        if Instant::now() >= deadline {
                            return Err(error);
                        }
                    } else {
                        std::thread::sleep(POLL);
                    }
                }
                result => return result,
            }
        }
    })();
    match result {
        Ok(result) => {
            crate::render_single_success("notice", format, &result, crate::render_send_text)
        }
        Err(error) => crate::render_error("notice", format, error),
    }
}

fn queue_retryable(error: &CliError) -> bool {
    let Some(details) = error.details() else {
        return false;
    };
    match error.code() {
        "send-session-not-idle"
        | "send-completion-evidence-missing"
        | "send-provider-event-pending" => {
            details["stage"] == "admission"
                && details["safe_to_retry"] == true
                && !crate::send_guard::completion_evidence_stalled(error)
        }
        // The native bridge reports this only before consuming the key or releasing text.
        "notice-native-unavailable" => details["reason"] == "authorization-composer-not-empty",
        _ => false,
    }
}

#[cfg(test)]
mod tests;
