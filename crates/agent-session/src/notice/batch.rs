//! `notice-batch-v1`: several display-only notices submitted as one guarded wake.
//!
//! The batch is one ordinary notice envelope (kind `notice.batch`), so the
//! delivery guards, native claims and receipts treat it exactly like a single
//! notice. Its body is a sequence of length-framed items. Each item carries the
//! producer's `created_at` and one complete single-notice text, which history
//! readers hand back verbatim as that item's own row.
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use clap::{Args, ValueHint};
use nils_common::cli_contract::OutputFormat;
use serde::{Deserialize, Serialize};

use super::{NoticeEnvelope, parse_notice};
use crate::{CliContext, CliError, cli, send, send_guard, send_submit};

/// Advertised under `notification_capabilities` by `message audit`.
pub(crate) const CAPABILITY: &str = "notice-batch-v1";
/// Most items one submission may carry.
pub(crate) const MAX_ITEMS: usize = 100;

const KIND: &str = "notice.batch";
const SOURCE: &str = "agent-session";
const ITEM_PREFIX: &str = "<!-- agent-notice-item:v1 ";
/// Recently submitted item ids kept per session for resend deduplication.
const LEDGER_KEEP: usize = 4096;
const LEDGER_FILE: &str = "notice-batch-ids.txt";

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
        rows.push(Row {
            text: single.to_owned(),
            timestamp: jiff::Timestamp::from_second(at).ok()?.to_string(),
        });
    }
    (!rows.is_empty()).then_some(rows)
}

fn ledger_path(context: &CliContext, session: &str) -> PathBuf {
    crate::session_dir(context, session).join(LEDGER_FILE)
}

fn recorded_ids(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Remember submitted ids. A failure only risks showing a resent row twice,
/// and the notice is already delivered, so it never turns into an error.
fn record_ids(path: &Path, mut ids: Vec<String>, new: impl Iterator<Item = String>) {
    ids.extend(new);
    let keep = ids.len().saturating_sub(LEDGER_KEEP);
    let mut bytes = ids.split_off(keep).join("\n").into_bytes();
    bytes.push(b'\n');
    let temporary = path.with_extension("tmp");
    let written = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
        .and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
}

fn submit(context: &CliContext, mut args: BatchArgs) -> Result<Receipt, CliError> {
    let items = crate::read_prompt(&None, args.items_file.as_deref(), args.items_stdin)?;
    let items: Vec<Item> = serde_json::from_str(items.as_deref().unwrap_or(""))
        .map_err(|error| invalid(format!("items must be a JSON array of notices: {error}")))?;
    let items = prepare(items)?;
    super::require_enabled()?;
    let record = crate::load_session_record(context, &args.session)?;
    let path = ledger_path(context, &record.id);
    let known = recorded_ids(&path);
    let seen: HashSet<&str> = known.iter().map(String::as_str).collect();
    let receipt_items = |sent: bool| {
        items
            .iter()
            .map(|item| ItemReceipt {
                id: item.id.clone(),
                state: if sent && !seen.contains(item.id.as_str()) {
                    "submitted"
                } else {
                    "already-recorded"
                },
            })
            .collect::<Vec<_>>()
    };
    let fresh: Vec<&Prepared> = items
        .iter()
        .filter(|item| !seen.contains(item.id.as_str()))
        .collect();
    if fresh.is_empty() {
        // A resend of a batch that was already delivered: settle without waking.
        return Ok(Receipt {
            send: send::SendResult {
                id: record.id.clone(),
                tmux_session: record.tmux_session.clone(),
                sent_text: true,
                keys: Vec::new(),
                command_dispatched: false,
                submission: Some(send_submit::SubmitReport {
                    outcome: send_submit::SubmitOutcome::Submitted,
                    enter_presses: 0,
                }),
                guards: None,
                native: None,
            },
            items: receipt_items(false),
        });
    }
    let text = encode(&fresh)?;
    args.guards.require_idle = true;
    args.guards.require_empty_composer = true;
    args.guards.notice_envelope = true;
    let send = send::send_to_session(
        context,
        cli::SendArgs {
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
    let items = receipt_items(true);
    record_ids(
        &path,
        known.clone(),
        items
            .iter()
            .filter(|item| item.state == "submitted")
            .map(|item| item.id.clone()),
    );
    Ok(Receipt { send, items })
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
