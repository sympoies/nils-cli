//! `notice-batch-v1`: several display-only notices submitted as one guarded wake.
//!
//! The batch is one ordinary notice envelope (kind `notice.batch`), so the
//! delivery guards, native claims and receipts treat it exactly like a single
//! notice. Its body is a sequence of length-framed items. Each item carries the
//! producer's `created_at` and one complete single-notice text, which history
//! readers hand back verbatim as that item's own row.
use std::collections::HashSet;
use std::path::PathBuf;

use clap::{Args, ValueHint};
use nils_common::cli_contract::OutputFormat;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{NoticeEnvelope, parse_notice};
use crate::{CliContext, CliError, SessionRecord, cli, send, send_guard, send_submit};

mod ledger;

/// Advertised under `notification_capabilities` by `message audit`.
pub(crate) const CAPABILITY: &str = "notice-batch-v1";
/// Most items one submission may carry.
pub(crate) const MAX_ITEMS: usize = 100;

const KIND: &str = "notice.batch";
const SOURCE: &str = "agent-session";
const ITEM_PREFIX: &str = "<!-- agent-notice-item:v1 ";

#[derive(Debug, Args)]
pub struct BatchArgs {
    /// Session id or unambiguous prefix.
    pub session: String,
    /// JSON array of `{id, kind, source, body, created_at}`; `created_at` is epoch seconds.
    #[arg(
        long,
        required_unless_present = "items_stdin",
        conflicts_with = "items_stdin",
        value_hint = ValueHint::FilePath
    )]
    pub items_file: Option<PathBuf>,
    /// Read the JSON items from standard input.
    #[arg(long, required_unless_present = "items_file")]
    pub items_stdin: bool,
    #[command(flatten)]
    pub guards: send_guard::GuardArgs,
    #[arg(long, value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    kind: String,
    source: String,
    body: String,
    created_at: f64,
}

struct Prepared {
    id: String,
    created_at: i64,
    text: String,
}

#[derive(Serialize)]
struct ItemReceipt {
    id: String,
    /// `submitted` now, or `already-recorded` when an earlier batch carried it.
    state: &'static str,
}

#[derive(Serialize)]
struct Receipt {
    #[serde(flatten)]
    send: send::SendResult,
    items: Vec<ItemReceipt>,
}

fn invalid(message: impl Into<String>) -> CliError {
    CliError::usage("invalid-notice-batch-items", message, None)
}

/// Validate every item exactly as a single notice and drop repeated ids.
fn prepare(items: Vec<Item>) -> Result<Vec<Prepared>, CliError> {
    if items.is_empty() {
        return Err(CliError::usage(
            "empty-notice-batch",
            "a notice batch needs at least one item",
            None,
        ));
    }
    if items.len() > MAX_ITEMS {
        return Err(CliError::usage(
            "notice-batch-too-many-items",
            format!("a notice batch carries at most {MAX_ITEMS} items"),
            None,
        ));
    }
    let mut seen = HashSet::new();
    let mut prepared = Vec::new();
    for item in &items {
        let metadata =
            NoticeEnvelope::new(&item.kind, &item.source, Some(&item.id)).map_err(super::error)?;
        let text = metadata.encode(&item.body).map_err(super::error)?;
        let created_at = if item.created_at.is_finite() && item.created_at >= 0.0 {
            item.created_at.floor() as i64
        } else {
            return Err(invalid("created_at must be non-negative epoch seconds"));
        };
        if jiff::Timestamp::from_second(created_at).is_err() {
            return Err(invalid("created_at is out of range"));
        }
        if seen.insert(item.id.as_str()) {
            prepared.push(Prepared {
                id: item.id.clone(),
                created_at,
                text,
            });
        }
    }
    Ok(prepared)
}

fn encode(items: &[&Prepared]) -> Result<String, CliError> {
    let mut body = String::new();
    for item in items {
        body.push_str(&format!(
            "{ITEM_PREFIX}at={} bytes={} -->\n{}\n",
            item.created_at,
            item.text.len(),
            item.text
        ));
    }
    let text = NoticeEnvelope::new(KIND, SOURCE, None)
        .and_then(|metadata| metadata.encode(&body))
        .map_err(super::error)?;
    // Native notice delivery and its history proof accept at most this many
    // bytes of one envelope; a larger batch would be refused on that route.
    if text.len() > crate::provider_prompt::MAX_PROVIDER_PROMPT_BYTES {
        return Err(CliError::usage(
            "notice-batch-too-large",
            "the notice batch is too large for one submission; send fewer items",
            None,
        ));
    }
    Ok(text)
}

/// One item's own history row.
pub(crate) struct Row {
    /// The complete single-notice text, byte-identical to a lone `notice`.
    pub(crate) text: String,
    /// Producer time, formatted like provider transcript timestamps.
    pub(crate) timestamp: String,
}

/// Split a batch envelope back into its item rows; anything else is `None`.
pub(crate) fn expand(text: &str) -> Option<Vec<Row>> {
    if !text.starts_with("<!-- agent-notice:") {
        return None;
    }
    let parsed = parse_notice(text)?;
    if parsed.metadata.kind() != KIND || parsed.metadata.source() != SOURCE {
        return None;
    }
    let mut rest = parsed.body;
    let mut rows = Vec::new();
    while !rest.is_empty() {
        let (header, after) = rest.split_once('\n')?;
        let fields = header.strip_prefix(ITEM_PREFIX)?.strip_suffix(" -->")?;
        let (at, bytes) = fields.split_once(" bytes=")?;
        let at: i64 = at.strip_prefix("at=")?.parse().ok()?;
        let single = after.get(..bytes.parse().ok()?)?;
        rest = after[single.len()..].strip_prefix('\n')?;
        parse_notice(single)?;
        if rows.len() == MAX_ITEMS {
            return None;
        }
        rows.push(Row {
            text: single.to_owned(),
            timestamp: jiff::Timestamp::from_second(at).ok()?.to_string(),
        });
    }
    (!rows.is_empty()).then_some(rows)
}

/// A settle that sends nothing still honours the caller's expected identity,
/// so it is never weaker than the guards a delivery would have checked.
fn check_expected(record: &SessionRecord, guards: &send_guard::GuardArgs) -> Result<(), CliError> {
    let runtime = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str());
    let provider_session = record
        .provider_resume
        .as_ref()
        .filter(|resume| resume.provider == record.agent)
        .map(|resume| resume.session_id.as_str());
    if guards
        .expect_runtime
        .as_deref()
        .is_some_and(|expected| runtime != Some(expected))
        || guards
            .expect_provider_session
            .as_deref()
            .is_some_and(|expected| provider_session != Some(expected))
    {
        return Err(CliError::runtime(
            "send-identity-mismatch",
            "expected runtime or provider session identity does not match",
            Some(
                json!({"id": record.id, "guard": "identity", "stage": "admission",
                "atomic": false, "pasted": false, "submitted": false, "safe_to_retry": true}),
            ),
        ));
    }
    Ok(())
}

/// The receipt of a resend whose items were all delivered before.
fn settled(record: &SessionRecord, items: Vec<ItemReceipt>) -> Receipt {
    Receipt {
        send: send::SendResult {
            id: record.id.clone(),
            tmux_session: record.tmux_session.clone(),
            sent_text: true,
            keys: Vec::new(),
            command_dispatched: false,
            claude_ack: None,
            submission: Some(send_submit::SubmitReport {
                outcome: send_submit::SubmitOutcome::Submitted,
                enter_presses: 0,
                open_dialog: None,
            }),
            guards: None,
            native: None,
        },
        items,
    }
}

fn submit(context: &CliContext, mut args: BatchArgs) -> Result<Receipt, CliError> {
    let items = crate::read_prompt(&None, args.items_file.as_deref(), args.items_stdin)?;
    let items: Vec<Item> = serde_json::from_str(items.as_deref().unwrap_or(""))
        .map_err(|error| invalid(format!("items must be a JSON array of notices: {error}")))?;
    let items = prepare(items)?;
    super::require_enabled()?;
    let record = crate::load_session_record(context, &args.session)?;
    let mut ledger = ledger::Ledger::open(&crate::session_dir(context, &record.id))?;
    let fresh: Vec<&Prepared> = items
        .iter()
        .filter(|item| !ledger.contains(&item.id))
        .collect();
    let receipt_items = |submitted: &[&Prepared]| {
        items
            .iter()
            .map(|item| ItemReceipt {
                id: item.id.clone(),
                state: if submitted.iter().any(|fresh| fresh.id == item.id) {
                    "submitted"
                } else {
                    "already-recorded"
                },
            })
            .collect::<Vec<_>>()
    };
    let fresh_ids = || fresh.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
    if fresh.is_empty() {
        // A resend of a batch that was already delivered: settle without waking.
        check_expected(&record, &args.guards)?;
        return Ok(settled(&record, receipt_items(&[])));
    }
    let text = encode(&fresh)?;
    if let Some(key) = args.guards.idempotency_key.as_deref() {
        if ledger.delivered(context, &record, key, &text)? {
            // The same key delivered these items, and only the id write was lost.
            check_expected(&record, &args.guards)?;
            ledger.record(fresh_ids());
            return Ok(settled(&record, receipt_items(&[])));
        }
        ledger.bind(context, &record, key, &text)?;
    }
    args.guards.require_idle = true;
    args.guards.require_empty_composer = true;
    args.guards.notice_envelope = true;
    let send = send::send_to_session(
        context,
        cli::SendArgs {
            sender: None,
            origin: None,
            id: record.id.clone(),
            text: Some(text),
            text_stdin: false,
            keys: vec![cli::SpecialKey::Enter],
            allow_blocked: false,
            expect_label: None,
            guards: args.guards,
            tmux_bin: args.tmux_bin,
            format: args.format,
        },
    )?;
    ledger.record(fresh_ids());
    Ok(Receipt {
        send,
        items: receipt_items(&fresh),
    })
}

pub(crate) fn run(context: &CliContext, args: BatchArgs) -> i32 {
    let format = args.format;
    match submit(context, args) {
        Ok(receipt) => crate::render_single_success("notice-batch", format, &receipt, |receipt| {
            crate::render_send_text(&receipt.send)
        }),
        Err(error) => crate::render_error("notice-batch", format, error),
    }
}

#[cfg(test)]
pub(crate) mod tests;
