use nils_common::cli_contract::exit;
use nils_common::diag_output;
use nils_common::env as shared_env;
use nils_common::process;
use nils_common::provider_usage::{ProviderUsageReason, classify_message, prefer_reason};
use nils_common::shell::{AnsiStripMode, quote_posix_single, strip_ansi};
use nils_common::usage_time::reset_epoch_seconds_from_str;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{auth, backoff, cache, client, render};

mod limits;

const USAGE_SCHEMA_VERSION: &str = "claude-cli.usage.v1";
const USAGE_COMMAND: &str = "usage";
const DEFAULT_CLAUDE_BIN: &str = "claude";
const DEFAULT_CLAUDE_TIMEOUT_SECONDS: u64 = 15;
const DEFAULT_PTY_STARTUP_DELAY_MS: u64 = 4_000;
const DEFAULT_PTY_USAGE_DELAY_MS: u64 = 3_000;
const CLI_USAGE_STDIN: &[u8] = b"/usage\n/exit\n";
const CLI_USAGE_PTY_USAGE_STDIN: &[u8] = b"/usage\r";
const CLI_USAGE_PTY_EXIT_STDIN: &[u8] = b"/exit\r";
// Provider access/billing failures are usually persistent operator actions, not
// momentary transport errors. Keep them discoverable for a work session while a
// newer successful assistant event in the same transcript still clears that
// diagnosis immediately.
const API_ERROR_TRANSCRIPT_MAX_AGE: Duration = Duration::from_secs(6 * 60 * 60);
const API_ERROR_TRANSCRIPT_MAX_FILES: usize = 32;
const API_ERROR_TRANSCRIPT_MAX_ENTRIES: usize = 4_096;
const API_ERROR_TRANSCRIPT_MAX_DEPTH: usize = 4;
const API_ERROR_TRANSCRIPT_TAIL_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug)]
pub struct UsageOptions {
    pub source: UsageSource,
    pub output_json: bool,
    pub clear_cache: bool,
    pub debug: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UsageSource {
    Auto,
    Oauth,
    Cli,
    Cache,
}

#[derive(Debug, Clone, Serialize)]
struct UsageResult {
    provider: String,
    source: String,
    stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<i64>,
    windows: Vec<UsageWindow>,
    /// Read from a live OAuth response only; absent means not read.
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_resets: Option<limits::UsageLimitResets>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_code: Option<ProviderUsageReason>,
}

#[derive(Debug, Clone, Serialize)]
struct UsageWindow {
    key: String,
    label: String,
    window_minutes: i64,
    used_percent: f64,
    remaining_percent: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets_at_epoch: Option<i64>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum WindowKind {
    FiveHour,
    SevenDay,
}

#[derive(Default)]
struct ParsedWindow {
    used_percent: Option<f64>,
    resets_at: Option<String>,
}

/// One bounded record of a single usage-source attempt.
///
/// `--debug` reports only these classifications and their elapsed time. Provider
/// bodies, terminal transcripts, credentials, and absolute paths never enter a
/// trace.
#[derive(Clone, Copy, Debug)]
struct SourceAttempt {
    source: &'static str,
    outcome: &'static str,
    reason: Option<ProviderUsageReason>,
    elapsed_ms: u128,
}

#[derive(Default)]
struct SourceTrace {
    attempts: Vec<SourceAttempt>,
}

impl SourceTrace {
    fn record(
        &mut self,
        source: &'static str,
        elapsed: Duration,
        reason: Option<ProviderUsageReason>,
        available: bool,
    ) {
        self.attempts.push(SourceAttempt {
            source,
            outcome: if available {
                "available"
            } else {
                "unavailable"
            },
            reason,
            elapsed_ms: elapsed.as_millis(),
        });
    }
}

pub fn run(options: &UsageOptions) -> i32 {
    if options.clear_cache && options.source == UsageSource::Cache {
        return emit_usage_error(
            options.output_json,
            exit::USAGE,
            "invalid-flag-combination",
            "claude-cli usage: --clear-cache is not compatible with --source cache",
            Some(json!({ "flags": ["--clear-cache", "--source=cache"] })),
        );
    }

    if options.clear_cache
        && let Err(error) = cache::clear_usage_cache()
    {
        return emit_usage_error(
            options.output_json,
            exit::RUNTIME,
            "cache-clear-failed",
            error.to_string(),
            None,
        );
    }

    let mut trace = SourceTrace::default();
    let result = resolve_usage(options.source, &mut trace);

    if options.debug {
        emit_debug_trace(&trace);
    }

    if options.output_json {
        if diag_output::emit_success_result(USAGE_SCHEMA_VERSION, USAGE_COMMAND, &result).is_err() {
            return exit::RUNTIME;
        }
    } else {
        println!("{}", render_text_result(&result));
    }

    exit::SUCCESS
}

fn emit_usage_error(
    output_json: bool,
    code: i32,
    error_code: &str,
    message: impl Into<String>,
    details: Option<Value>,
) -> i32 {
    let message = message.into();
    if output_json {
        if diag_output::emit_error(
            USAGE_SCHEMA_VERSION,
            USAGE_COMMAND,
            error_code,
            message,
            details,
        )
        .is_err()
        {
            return exit::RUNTIME;
        }
    } else {
        eprintln!("{message}");
    }
    code
}

/// Writes the bounded source trace to stderr.
///
/// Debug output is deliberately not part of the `claude-cli.usage.v1` stdout
/// envelope: consumers keep parsing exactly one versioned document either way.
fn emit_debug_trace(trace: &SourceTrace) {
    for attempt in &trace.attempts {
        match attempt.reason {
            Some(reason) => eprintln!(
                "claude-cli usage: debug: source={} outcome={} reason={} elapsed_ms={}",
                attempt.source,
                attempt.outcome,
                reason.as_str(),
                attempt.elapsed_ms
            ),
            None => eprintln!(
                "claude-cli usage: debug: source={} outcome={} elapsed_ms={}",
                attempt.source, attempt.outcome, attempt.elapsed_ms
            ),
        }
    }
}

fn resolve_usage(source: UsageSource, trace: &mut SourceTrace) -> UsageResult {
    let cache_file = cache::cache_file();
    match source {
        UsageSource::Auto => {
            let started = Instant::now();
            let (oauth_reason, account_key) = match try_oauth(cache_file.as_ref()) {
                Ok(result) => {
                    trace.record("oauth", started.elapsed(), None, true);
                    return result;
                }
                Err((reason, key)) => {
                    trace.record("oauth", started.elapsed(), Some(reason), false);
                    (reason, key)
                }
            };

            if oauth_reason == ProviderUsageReason::RateLimited {
                return trace_read_account_cache(
                    trace,
                    cache_file.as_ref(),
                    account_key.as_deref(),
                )
                .map(|result| result_with_reason(result, oauth_reason))
                .unwrap_or_else(|| empty_result(cache_file, "usage unavailable", oauth_reason));
            }

            let started = Instant::now();
            let cli_reason = match try_claude_cli(cache_file.as_ref()) {
                Ok(result) => {
                    trace.record("cli", started.elapsed(), None, true);
                    return result;
                }
                Err(reason) => {
                    trace.record("cli", started.elapsed(), Some(reason), false);
                    reason
                }
            };
            let transcript_reason = trace_transcript_reason(trace);
            let reason = transcript_reason
                .map(|transcript_reason| {
                    prefer_reason(prefer_reason(oauth_reason, cli_reason), transcript_reason)
                })
                .unwrap_or_else(|| prefer_reason(oauth_reason, cli_reason));
            trace_read_cache(trace, cache_file.as_ref())
                .map(|result| result_with_reason(result, reason))
                .unwrap_or_else(|| empty_result(cache_file, "usage unavailable", reason))
        }
        UsageSource::Oauth => {
            let started = Instant::now();
            match try_oauth(cache_file.as_ref()) {
                Ok(result) => {
                    trace.record("oauth", started.elapsed(), None, true);
                    result
                }
                Err((reason, key)) => {
                    trace.record("oauth", started.elapsed(), Some(reason), false);
                    if reason == ProviderUsageReason::RateLimited {
                        trace_read_account_cache(trace, cache_file.as_ref(), key.as_deref())
                            .map(|result| result_with_reason(result, reason))
                            .unwrap_or_else(|| {
                                empty_result(cache_file, "oauth usage unavailable", reason)
                            })
                    } else {
                        empty_result(cache_file, "oauth usage unavailable", reason)
                    }
                }
            }
        }
        UsageSource::Cli => {
            let started = Instant::now();
            match try_claude_cli(cache_file.as_ref()) {
                Ok(result) => {
                    trace.record("cli", started.elapsed(), None, true);
                    result
                }
                Err(reason) => {
                    trace.record("cli", started.elapsed(), Some(reason), false);
                    empty_result(cache_file, "claude cli usage unavailable", reason)
                }
            }
        }
        UsageSource::Cache => {
            let note = cache_unavailable_note(cache_file.as_ref());
            trace_read_cache(trace, cache_file.as_ref())
                .unwrap_or_else(|| empty_result(cache_file, note, ProviderUsageReason::Unknown))
        }
    }
}

fn trace_read_cache(trace: &mut SourceTrace, cache_file: Option<&PathBuf>) -> Option<UsageResult> {
    let started = Instant::now();
    let result = read_cache(cache_file);
    trace.record("cache", started.elapsed(), None, result.is_some());
    result
}

fn trace_transcript_reason(trace: &mut SourceTrace) -> Option<ProviderUsageReason> {
    let started = Instant::now();
    let reason = recent_api_error_reason();
    // The transcript scan only ever classifies a failure; it can never make
    // usage available. Recording it as unavailable keeps `outcome` meaning the
    // same thing for every source, and lets the optional `reason` carry what
    // the scan found.
    trace.record("transcript", started.elapsed(), reason, false);
    reason
}

fn try_oauth(
    cache_file: Option<&PathBuf>,
) -> Result<UsageResult, (ProviderUsageReason, Option<String>)> {
    let token = auth::resolve_access_token().ok_or((ProviderUsageReason::AuthRequired, None))?;
    let key = Some(backoff::token_key(&token.value));
    let body = client::fetch_status(&token.value).map_err(|error| {
        if error.reason() == ProviderUsageReason::RateLimited
            && let Some(body) = client::cached_usage(&token.value)
            && let Some(cache_file) = cache_file
        {
            let _ = cache::write_oauth_cache_file(cache_file, &body, &token.value);
        }
        (error.reason(), key.clone())
    })?;
    let value: Value = serde_json::from_str(&body.body)
        .map_err(|_| (ProviderUsageReason::Unknown, key.clone()))?;
    let usage = render::parse_usage_value(&value).ok_or((ProviderUsageReason::Unknown, key))?;
    if let Some(cache_file) = cache_file {
        let _ = cache::write_oauth_cache_file(cache_file, &body, &token.value);
    }
    let mut result = result_from_usage(
        "oauth",
        false,
        cache_file,
        Some(body.fetched_at),
        &usage,
        None,
    );
    result
        .windows
        .extend(limits::scoped_windows(&value, Some(body.fetched_at)));
    result.limit_resets = Some(limits::limit_resets(&value));
    Ok(result)
}

fn try_claude_cli(cache_file: Option<&PathBuf>) -> Result<UsageResult, ProviderUsageReason> {
    let body = probe_claude_cli_usage().map_err(|error| classify_message(&error.to_string()))?;
    let usage = parse_cli_usage_output(&body).ok_or_else(|| classify_message(&body))?;
    let cache_body = usage_cache_body(&usage).map_err(|_| ProviderUsageReason::Unknown)?;
    if let Some(cache_file) = cache_file {
        let _ = cache::write_cache_file(cache_file, &cache_body);
    }
    Ok(result_from_usage(
        "cli",
        false,
        cache_file,
        Some(now_epoch_seconds()),
        &usage,
        None,
    ))
}

fn trace_read_account_cache(
    trace: &mut SourceTrace,
    cache_file: Option<&PathBuf>,
    key: Option<&str>,
) -> Option<UsageResult> {
    let started = Instant::now();
    let result = key.and_then(|key| read_cache_matching(cache_file, Some(key)));
    trace.record("cache", started.elapsed(), None, result.is_some());
    result
}

fn read_cache(cache_file: Option<&PathBuf>) -> Option<UsageResult> {
    read_cache_matching(cache_file, None)
}

fn read_cache_matching(cache_file: Option<&PathBuf>, key: Option<&str>) -> Option<UsageResult> {
    let cache_file = cache_file?;
    if cache::cache_display_expired(cache_file) {
        return None;
    }
    let raw = cache::read_cache_file(cache_file)?;
    if key.is_some_and(|key| !cache::matches_token_key(cache_file, &raw, key)) {
        return None;
    }
    let value: Value = serde_json::from_str(&raw).ok()?;
    let usage = render::parse_usage_value(&value)?;
    let updated_at = modified_epoch_seconds(cache_file);
    let mut result = result_from_usage(
        "cache",
        true,
        Some(cache_file),
        updated_at,
        &usage,
        Some("serving last cached usage".to_string()),
    );
    result
        .windows
        .extend(limits::scoped_windows(&value, updated_at));
    Some(result)
}

fn cache_unavailable_note(cache_file: Option<&PathBuf>) -> &'static str {
    if cache_file.is_some_and(|path| path.is_file() && cache::cache_display_expired(path)) {
        "cache expired"
    } else {
        "cache missing"
    }
}

fn empty_result(
    cache_file: Option<PathBuf>,
    note: &str,
    reason: ProviderUsageReason,
) -> UsageResult {
    UsageResult {
        provider: "claude".to_string(),
        source: "none".to_string(),
        stale: true,
        cache_file: cache_file.as_ref().map(|path| display_path(path)),
        updated_at: None,
        windows: Vec::new(),
        limit_resets: None,
        plan: None,
        note: Some(note.to_string()),
        reason_code: Some(reason),
    }
}

fn result_with_reason(mut result: UsageResult, reason: ProviderUsageReason) -> UsageResult {
    result.reason_code = Some(reason);
    result
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecentAssistantEvent {
    Error(ProviderUsageReason),
    Success,
}

fn recent_api_error_reason() -> Option<ProviderUsageReason> {
    let config_dir = shared_env::env_non_empty("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".claude"))
        })?;
    let projects = config_dir.join("projects");
    for path in recent_transcript_files(&projects) {
        match last_assistant_event(&path) {
            Some(RecentAssistantEvent::Error(reason)) => return Some(reason),
            Some(RecentAssistantEvent::Success) => return None,
            None => {}
        }
    }
    None
}

fn recent_transcript_files(projects: &Path) -> Vec<PathBuf> {
    let mut pending = vec![(projects.to_path_buf(), 0usize)];
    let mut files = Vec::new();
    let mut entries_seen = 0usize;
    let now = SystemTime::now();

    while let Some((dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            entries_seen += 1;
            if entries_seen > API_ERROR_TRANSCRIPT_MAX_ENTRIES {
                break;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() && depth < API_ERROR_TRANSCRIPT_MAX_DEPTH {
                pending.push((entry.path(), depth + 1));
                continue;
            }
            if !file_type.is_file()
                || entry.path().extension().and_then(|value| value.to_str()) != Some("jsonl")
            {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            if now.duration_since(modified).unwrap_or_default() > API_ERROR_TRANSCRIPT_MAX_AGE {
                continue;
            }
            files.push((modified, entry.path()));
        }
        if entries_seen > API_ERROR_TRANSCRIPT_MAX_ENTRIES {
            break;
        }
    }

    files.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    files
        .into_iter()
        .take(API_ERROR_TRANSCRIPT_MAX_FILES)
        .map(|(_, path)| path)
        .collect()
}

fn last_assistant_event(path: &Path) -> Option<RecentAssistantEvent> {
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(API_ERROR_TRANSCRIPT_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut raw = Vec::new();
    file.read_to_end(&mut raw).ok()?;
    let raw = if start == 0 {
        raw.as_slice()
    } else {
        raw.iter()
            .position(|byte| *byte == b'\n')
            .map(|index| &raw[index + 1..])
            .unwrap_or_default()
    };
    let raw = String::from_utf8_lossy(raw);

    for line in raw.lines().rev() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        if value.get("isApiErrorMessage").and_then(Value::as_bool) != Some(true) {
            return Some(RecentAssistantEvent::Success);
        }
        let reason = value
            .get("message")
            .and_then(|message| message.get("content"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|content| content.get("text").and_then(Value::as_str))
            .map(classify_message)
            .find(|reason| *reason != ProviderUsageReason::Unknown)
            .unwrap_or(ProviderUsageReason::Unknown);
        return Some(RecentAssistantEvent::Error(reason));
    }
    None
}

fn result_from_usage(
    source: &str,
    stale: bool,
    cache_file: Option<&PathBuf>,
    updated_at: Option<i64>,
    usage: &render::Usage,
    note: Option<String>,
) -> UsageResult {
    let mut windows = Vec::new();
    if let Some(window) = &usage.five_hour {
        windows.push(usage_window("5h", "5h", 300, window, updated_at));
    }
    if let Some(window) = &usage.seven_day {
        windows.push(usage_window("weekly", "Weekly", 10_080, window, updated_at));
    }

    UsageResult {
        provider: "claude".to_string(),
        source: source.to_string(),
        stale,
        cache_file: cache_file.map(|path| display_path(path)),
        updated_at,
        windows,
        limit_resets: None,
        plan: None,
        note,
        reason_code: None,
    }
}

fn usage_window(
    key: &str,
    label: &str,
    window_minutes: i64,
    window: &render::Window,
    reference_epoch: Option<i64>,
) -> UsageWindow {
    let resets_at = window.resets_at.clone();
    let resets_at_epoch = resets_at
        .as_deref()
        .and_then(|raw| reset_epoch_seconds(raw, reference_epoch));
    UsageWindow {
        key: key.to_string(),
        label: label.to_string(),
        window_minutes,
        used_percent: round_percent(window.used_percent),
        remaining_percent: round_percent(f64::from(window.remaining_percent as i32)),
        resets_at,
        resets_at_epoch,
    }
}

fn render_text_result(result: &UsageResult) -> String {
    if result.windows.is_empty() {
        return result
            .note
            .clone()
            .unwrap_or_else(|| "usage unavailable".to_string());
    }

    let mut parts = vec![format!("source={}", result.source)];
    for window in &result.windows {
        parts.push(format!(
            "{}:{}%",
            window.label,
            round_percent(window.remaining_percent)
        ));
    }
    if result.stale {
        parts.push("(stale)".to_string());
    }
    let mut text = parts.join(" ");
    if let Some(resets) = &result.limit_resets {
        text.push('\n');
        text.push_str(&limits::render_text(resets));
    }
    text
}

fn probe_claude_cli_usage() -> anyhow::Result<String> {
    let claude_bin = shared_env::env_non_empty("CLAUDE_PROMPT_SEGMENT_CLAUDE_BIN")
        .unwrap_or_else(|| DEFAULT_CLAUDE_BIN.to_string());
    let program = process::find_in_path(&claude_bin).unwrap_or_else(|| PathBuf::from(&claude_bin));
    let timeout_seconds = shared_env::env_non_empty("CLAUDE_PROMPT_SEGMENT_CLAUDE_TIMEOUT_SECONDS")
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_CLAUDE_TIMEOUT_SECONDS);

    probe_claude_cli_usage_with_modes(
        &program,
        &select_probe_modes(&program),
        Instant::now() + Duration::from_secs(timeout_seconds),
    )
}

fn probe_claude_cli_usage_with_modes(
    program: &Path,
    modes: &[ProbeMode],
    deadline: Instant,
) -> anyhow::Result<String> {
    let mut last_error: Option<anyhow::Error> = None;
    for mode in modes {
        if Instant::now() >= deadline {
            last_error = Some(anyhow::anyhow!("claude usage probe timed out"));
            break;
        }
        match probe_claude_cli_usage_with_mode(program, deadline, mode) {
            Ok(text)
                if parse_cli_usage_output(&text).is_some() || matches!(mode, ProbeMode::Pipe) =>
            {
                return Ok(text);
            }
            Ok(_) => {
                last_error = Some(anyhow::anyhow!(
                    "claude usage probe output was not parseable"
                ));
            }
            Err(error) => {
                last_error = Some(error);
            }
        }
    }

    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("claude usage probe unavailable")))
}

fn probe_claude_cli_usage_with_mode(
    program: &Path,
    deadline: Instant,
    mode: &ProbeMode,
) -> anyhow::Result<String> {
    let mut command = mode.command(program);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take()
        && let Err(error) = mode.write_usage_input(&mut stdin, deadline)
    {
        kill_process_tree(&mut child);
        let _ = child.wait();
        return Err(error);
    }

    loop {
        if child.try_wait()?.is_some() {
            let output = child.wait_with_output()?;
            let text = output_text(&output.stdout, &output.stderr);
            if output.status.success() || !text.trim().is_empty() {
                return Ok(text);
            }
            anyhow::bail!("claude exited nonzero");
        }

        if Instant::now() >= deadline {
            kill_process_tree(&mut child);
            let output = child.wait_with_output()?;
            let text = output_text(&output.stdout, &output.stderr);
            if !text.trim().is_empty() {
                return Ok(text);
            }
            anyhow::bail!("claude usage probe timed out");
        }

        thread::sleep(Duration::from_millis(25));
    }
}

fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(root) = libc::pid_t::try_from(child.id()) {
        for pid in descendant_process_ids(root).into_iter().rev() {
            unsafe {
                let _ = libc::kill(pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
}

#[cfg(target_os = "linux")]
fn descendant_process_ids(root: libc::pid_t) -> Vec<libc::pid_t> {
    let mut discovered = vec![root];
    let mut cursor = 0;
    while cursor < discovered.len() {
        let parent = discovered[cursor];
        cursor += 1;
        for child in linux_task_children(parent) {
            if !discovered.contains(&child) {
                discovered.push(child);
            }
        }
    }
    discovered.remove(0);
    discovered
}

#[cfg(target_os = "linux")]
fn linux_task_children(process: libc::pid_t) -> Vec<libc::pid_t> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{process}/task")) else {
        return Vec::new();
    };
    let mut children = Vec::new();
    for task in tasks.flatten() {
        let Some(task_id) = task.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = format!("/proc/{process}/task/{task_id}/children");
        let Ok(raw) = std::fs::read_to_string(path) else {
            continue;
        };
        for child in raw
            .split_whitespace()
            .filter_map(|value| value.parse::<libc::pid_t>().ok())
        {
            if !children.contains(&child) {
                children.push(child);
            }
        }
    }
    children
}

#[cfg(all(unix, not(target_os = "linux")))]
const PS_LOOKUP_TIMEOUT: Duration = Duration::from_millis(250);

#[cfg(all(unix, not(target_os = "linux")))]
fn descendant_process_ids(root: libc::pid_t) -> Vec<libc::pid_t> {
    ps_descendant_process_ids(Path::new("/bin/ps"), PS_LOOKUP_TIMEOUT, root)
}

/// Lists `root`'s descendants from a `ps -eo pid=,ppid=` run that is abandoned
/// after `timeout`. The program and the bound are parameters so tests can pin the
/// behavior without racing the production deadline.
#[cfg(all(unix, any(test, not(target_os = "linux"))))]
fn ps_descendant_process_ids(ps: &Path, timeout: Duration, root: libc::pid_t) -> Vec<libc::pid_t> {
    let Ok(mut child) = Command::new(ps)
        .args(["-eo", "pid=,ppid="])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let deadline = Instant::now() + timeout;
    let output = loop {
        match child.try_wait() {
            Ok(Some(_)) => break child.wait_with_output().ok(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let Some(output) = output.filter(|output| output.status.success()) else {
        return Vec::new();
    };
    descendants_from_process_rows(root, &String::from_utf8_lossy(&output.stdout))
}

#[cfg(all(unix, any(test, not(target_os = "linux"))))]
fn descendants_from_process_rows(root: libc::pid_t, raw: &str) -> Vec<libc::pid_t> {
    let rows = raw
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse::<libc::pid_t>().ok()?;
            let parent = fields.next()?.parse::<libc::pid_t>().ok()?;
            Some((pid, parent))
        })
        .collect::<Vec<_>>();
    let mut discovered = vec![root];
    loop {
        let mut changed = false;
        for (pid, parent) in &rows {
            if discovered.contains(parent) && !discovered.contains(pid) {
                discovered.push(*pid);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    discovered.remove(0);
    discovered
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ProbeMode {
    Pty(ScriptLauncher),
    Pipe,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScriptLauncher {
    program: PathBuf,
    flavor: ScriptFlavor,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ScriptFlavor {
    UtilLinux,
    Bsd,
}

impl ProbeMode {
    fn command(&self, program: &Path) -> Command {
        match self {
            Self::Pty(launcher) => script_command(program, launcher),
            Self::Pipe => Command::new(program),
        }
    }

    fn write_usage_input(&self, stdin: &mut dyn Write, deadline: Instant) -> anyhow::Result<()> {
        match self {
            Self::Pty(_) => {
                sleep_before_probe_deadline(
                    Duration::from_millis(env_u64(
                        "CLAUDE_PROMPT_SEGMENT_CLAUDE_PTY_STARTUP_DELAY_MS",
                        DEFAULT_PTY_STARTUP_DELAY_MS,
                    )),
                    deadline,
                )?;
                stdin.write_all(CLI_USAGE_PTY_USAGE_STDIN)?;
                stdin.flush()?;
                sleep_before_probe_deadline(
                    Duration::from_millis(env_u64(
                        "CLAUDE_PROMPT_SEGMENT_CLAUDE_PTY_USAGE_DELAY_MS",
                        DEFAULT_PTY_USAGE_DELAY_MS,
                    )),
                    deadline,
                )?;
                stdin.write_all(CLI_USAGE_PTY_EXIT_STDIN)?;
                stdin.flush()?;
            }
            Self::Pipe => {
                if Instant::now() >= deadline {
                    anyhow::bail!("claude usage probe timed out");
                }
                stdin.write_all(CLI_USAGE_STDIN)?;
            }
        }
        Ok(())
    }
}

fn sleep_before_probe_deadline(delay: Duration, deadline: Instant) -> anyhow::Result<()> {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        anyhow::bail!("claude usage probe timed out");
    };
    if delay >= remaining {
        thread::sleep(remaining);
        anyhow::bail!("claude usage probe timed out");
    }
    thread::sleep(delay);
    Ok(())
}

fn select_probe_modes(program: &Path) -> Vec<ProbeMode> {
    let script_program = if cfg!(unix) {
        process::find_in_path("script")
    } else {
        None
    };
    select_probe_modes_for(
        shared_env::env_truthy("CLAUDE_PROMPT_SEGMENT_CLAUDE_PTY_DISABLED"),
        program.is_file(),
        script_program,
    )
}

fn select_probe_modes_for(
    pty_disabled: bool,
    program_is_file: bool,
    script_program: Option<PathBuf>,
) -> Vec<ProbeMode> {
    let mut modes = Vec::new();
    if !pty_disabled
        && program_is_file
        && let Some(program) = script_program
    {
        modes.push(ProbeMode::Pty(ScriptLauncher {
            program,
            flavor: platform_script_flavor(),
        }));
    }
    modes.push(ProbeMode::Pipe);
    modes
}

fn script_command(program: &Path, launcher: &ScriptLauncher) -> Command {
    let mut command = Command::new(&launcher.program);
    command.args(script_command_args(program, launcher.flavor));
    command
}

fn script_command_args(program: &Path, flavor: ScriptFlavor) -> Vec<OsString> {
    match flavor {
        ScriptFlavor::UtilLinux => vec![
            OsString::from("-q"),
            OsString::from("-c"),
            OsString::from(quote_posix_single(&program.to_string_lossy())),
            OsString::from("/dev/null"),
        ],
        ScriptFlavor::Bsd => vec![
            OsString::from("-q"),
            OsString::from("/dev/null"),
            program.as_os_str().to_os_string(),
        ],
    }
}

fn platform_script_flavor() -> ScriptFlavor {
    if cfg!(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    )) {
        ScriptFlavor::Bsd
    } else {
        ScriptFlavor::UtilLinux
    }
}

fn output_text(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(stdout).to_string();
    if !stderr.is_empty() {
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(stderr));
    }
    text
}

fn parse_cli_usage_output(raw: &str) -> Option<render::Usage> {
    let stripped = strip_ansi(raw, AnsiStripMode::CsiAnyTerminator);
    let mut normalized = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        if !matches!(ch, '\r' | '\n') {
            normalized.push(ch);
            continue;
        }
        let mut lf = usize::from(ch == '\n');
        let mut cr = usize::from(ch == '\r');
        while let Some(ch) = chars.next_if(|ch| matches!(ch, '\r' | '\n')) {
            lf += usize::from(ch == '\n');
            cr += usize::from(ch == '\r');
        }
        normalized.push('\n');
        // One LF (with any CR padding) is one transport break; repeated LF,
        // or repeated bare CR, preserves a blank section boundary.
        if lf >= 2 || (lf == 0 && cr >= 2) {
            normalized.push('\n');
        }
    }
    let mut current = None;
    let mut five_hour = ParsedWindow::default();
    let mut seven_day = ParsedWindow::default();

    // A window is the heading plus the two lines under it (percent, then reset).
    // A blank line or the next heading closes it, and later lines are ignored,
    // so text from a later section is never attributed to it.
    let mut body_lines = 0;
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            current = None;
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("current ") {
            current = classify_window_line(&lower);
            body_lines = 0;
            if let Some(kind) = current {
                // The newest screen wins: a session heading starts a fresh frame.
                if matches!(kind, WindowKind::FiveHour) {
                    seven_day = ParsedWindow::default();
                }
                *target_window(kind, &mut five_hour, &mut seven_day) = ParsedWindow::default();
            }
            continue;
        }
        let Some(kind) = current else { continue };
        body_lines += 1;
        let window = target_window(kind, &mut five_hour, &mut seven_day);
        match body_lines {
            1 if lower.contains("% used") => window.used_percent = parse_used_percent(trimmed),
            2 if lower.starts_with("resets") => window.resets_at = parse_reset_value(trimmed),
            _ => {}
        }
    }

    let five_hour = build_window(five_hour);
    let seven_day = build_window(seven_day);
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    Some(render::Usage {
        five_hour,
        seven_day,
    })
}

// Claude Code 2.1.317 `/usage`: only these headings open a rate-limit window;
// per-model weekly sub-windows such as "Current week (Fable)" are ignored.
fn classify_window_line(lower: &str) -> Option<WindowKind> {
    if lower.starts_with("current session") {
        Some(WindowKind::FiveHour)
    } else if lower.starts_with("current week (all models)") {
        Some(WindowKind::SevenDay)
    } else {
        None
    }
}

fn target_window<'a>(
    kind: WindowKind,
    five_hour: &'a mut ParsedWindow,
    seven_day: &'a mut ParsedWindow,
) -> &'a mut ParsedWindow {
    match kind {
        WindowKind::FiveHour => five_hour,
        WindowKind::SevenDay => seven_day,
    }
}

fn build_window(parsed: ParsedWindow) -> Option<render::Window> {
    let used_percent = parsed.used_percent?;
    Some(render::Window {
        used_percent,
        remaining_percent: remaining_percent(used_percent),
        resets_at: parsed.resets_at,
    })
}

fn parse_used_percent(line: &str) -> Option<f64> {
    let lower = line.to_ascii_lowercase();
    let percentages = percent_values(&lower);
    if percentages.is_empty() {
        return None;
    }

    for word in ["used", "usage", "utilized"] {
        if let Some(value) = percent_before_word(&lower, &percentages, word) {
            return Some(value.clamp(0.0, 100.0));
        }
    }
    for word in ["remaining", "left", "available"] {
        if let Some(value) = percent_before_word(&lower, &percentages, word) {
            return Some((100.0 - value).clamp(0.0, 100.0));
        }
    }

    let first = percentages.first()?.1;
    if lower.contains("remaining") || lower.contains("left") {
        Some((100.0 - first).clamp(0.0, 100.0))
    } else {
        Some(first.clamp(0.0, 100.0))
    }
}

fn percent_values(line: &str) -> Vec<(usize, f64)> {
    let mut values = Vec::new();
    for (percent_index, ch) in line.char_indices() {
        if ch != '%' {
            continue;
        }
        let prefix = &line[..percent_index];
        let start = prefix
            .char_indices()
            .rev()
            .find(|(_, ch)| !ch.is_ascii_digit() && *ch != '.')
            .map(|(idx, ch)| idx + ch.len_utf8())
            .unwrap_or(0);
        if start >= percent_index {
            continue;
        }
        if let Ok(value) = line[start..percent_index].trim().parse::<f64>() {
            values.push((percent_index + 1, value));
        }
    }
    values
}

fn percent_before_word(line: &str, percentages: &[(usize, f64)], word: &str) -> Option<f64> {
    let word_index = line.find(word)?;
    percentages
        .iter()
        .take_while(|(end_index, _)| *end_index <= word_index)
        .last()
        .map(|(_, value)| *value)
}

fn parse_reset_value(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    for marker in ["resets at", "reset at", "resets:", "reset:"] {
        if let Some(index) = lower.find(marker) {
            let raw = line[index + marker.len()..]
                .trim()
                .trim_start_matches(':')
                .trim();
            if !raw.is_empty() {
                return Some(raw.to_string());
            }
        }
    }
    for marker in ["resets", "reset"] {
        if lower.starts_with(marker) {
            let raw = line[marker.len()..].trim();
            if !raw.is_empty() {
                return Some(raw.to_string());
            }
        }
    }
    line.split_once(':')
        .map(|(_, raw)| raw.trim())
        .filter(|raw| !raw.is_empty())
        .map(ToOwned::to_owned)
}

fn env_u64(key: &str, default: u64) -> u64 {
    shared_env::env_non_empty(key)
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(default)
}

fn usage_cache_body(usage: &render::Usage) -> serde_json::Result<String> {
    let mut usage_map = Map::new();
    if let Some(window) = &usage.five_hour {
        usage_map.insert("five_hour".to_string(), cache_window(window));
    }
    if let Some(window) = &usage.seven_day {
        usage_map.insert("seven_day".to_string(), cache_window(window));
    }
    serde_json::to_string(&json!({ "usage": Value::Object(usage_map) }))
}

fn cache_window(window: &render::Window) -> Value {
    let mut map = Map::new();
    map.insert(
        "utilization".to_string(),
        json!(round_percent(window.used_percent)),
    );
    if let Some(resets_at) = &window.resets_at {
        map.insert("resets_at".to_string(), json!(resets_at));
    }
    Value::Object(map)
}

fn remaining_percent(used_percent: f64) -> i64 {
    (100.0 - used_percent.round()).clamp(0.0, 100.0) as i64
}

fn round_percent(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn reset_epoch_seconds(raw: &str, reference_epoch: Option<i64>) -> Option<i64> {
    reset_epoch_seconds_from_str(raw, reference_epoch)
}

fn now_epoch_seconds() -> i64 {
    epoch_seconds(SystemTime::now())
}

fn modified_epoch_seconds(path: &Path) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(epoch_seconds(modified))
}

fn epoch_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or(0)
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn transcript_tail_handles_utf8_split_before_complete_error_line() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let transcript = dir.path().join("session.jsonl");
        let error_line = concat!(
            r#"{"type":"assistant","isApiErrorMessage":true,"message":{"content":[{"text":"Your organization has disabled Claude access."}]}}"#,
            "\n"
        );
        let target_len = usize::try_from(API_ERROR_TRANSCRIPT_TAIL_BYTES).unwrap() + 1;
        let mut bytes = "€\n".as_bytes().to_vec();
        bytes.extend(std::iter::repeat_n(
            b'x',
            target_len - bytes.len() - 1 - error_line.len(),
        ));
        bytes.push(b'\n');
        bytes.extend_from_slice(error_line.as_bytes());
        std::fs::write(&transcript, bytes).expect("transcript");

        assert_eq!(
            last_assistant_event(&transcript),
            Some(RecentAssistantEvent::Error(
                ProviderUsageReason::OrganizationDisabled
            ))
        );
    }

    #[test]
    fn cli_usage_parser_reads_current_usage_screen() {
        let usage =
            parse_cli_usage_output(include_str!("../../tests/fixtures/claude_usage_screen.txt"))
                .expect("usage");

        let five = usage.five_hour.expect("five hour");
        assert_eq!(five.used_percent, 42.0);
        assert_eq!(five.remaining_percent, 58);
        assert_eq!(five.resets_at.as_deref(), Some("4:59am (Example/Zone)"));

        let weekly = usage.seven_day.expect("weekly");
        assert_eq!(weekly.used_percent, 61.0);
        assert_eq!(weekly.remaining_percent, 39);
        assert_eq!(
            weekly.resets_at.as_deref(),
            Some("Nov 15, 8:59pm (Example/Zone)")
        );
    }

    #[test]
    fn usage_cache_body_uses_prompt_segment_cache_shape() {
        let body = usage_cache_body(&render::Usage {
            five_hour: Some(render::Window {
                used_percent: 25.0,
                remaining_percent: 75,
                resets_at: None,
            }),
            seven_day: None,
        })
        .expect("cache body");

        let value: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(value["usage"]["five_hour"]["utilization"], 25.0);
    }

    #[test]
    fn script_command_args_use_util_linux_c_shape() {
        let args = script_command_args(Path::new("/opt/bin/claude"), ScriptFlavor::UtilLinux);

        assert_eq!(
            args,
            vec!["-q", "-c", "'/opt/bin/claude'", "/dev/null"]
                .into_iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn script_command_args_use_bsd_file_command_shape() {
        let args = script_command_args(Path::new("/opt/bin/claude"), ScriptFlavor::Bsd);

        assert_eq!(
            args,
            vec!["-q", "/dev/null", "/opt/bin/claude"]
                .into_iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn pty_command_uses_resolved_script_path_and_flavor() {
        let mode = ProbeMode::Pty(ScriptLauncher {
            program: PathBuf::from("/custom/bin/script"),
            flavor: ScriptFlavor::Bsd,
        });
        let command = mode.command(Path::new("/opt/bin/claude"));

        assert_eq!(command.get_program(), Path::new("/custom/bin/script"));
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![
                std::ffi::OsStr::new("-q"),
                std::ffi::OsStr::new("/dev/null"),
                std::ffi::OsStr::new("/opt/bin/claude"),
            ]
        );
    }

    #[test]
    fn selected_probe_modes_keep_pipe_fallback_after_pty() {
        let modes = select_probe_modes_for(false, true, Some(PathBuf::from("/usr/bin/script")));

        assert_eq!(
            modes,
            vec![
                ProbeMode::Pty(ScriptLauncher {
                    program: PathBuf::from("/usr/bin/script"),
                    flavor: platform_script_flavor(),
                }),
                ProbeMode::Pipe,
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn descendant_lookup_never_runs_a_path_provided_ps() {
        use nils_test_support::{GlobalStateLock, StubBinDir, prepend_path};

        let lock = GlobalStateLock::new();
        let stubs = StubBinDir::new();
        let ran = stubs.path().join("ps-ran");
        stubs.write_exe(
            "ps",
            &format!("#!/usr/bin/env sh\n: > '{}'\nsleep 300\n", ran.display()),
        );
        let _path = prepend_path(&lock, stubs.path());

        let _ = descendant_process_ids(std::process::id() as libc::pid_t);

        assert!(
            !ran.exists(),
            "descendant lookup must not run a PATH-provided ps"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ps_descendant_lookup_gives_up_on_a_stalled_ps() {
        use nils_test_support::StubBinDir;

        let stubs = StubBinDir::new();
        stubs.write_exe("stalled-ps", "#!/usr/bin/env sh\nexec sleep 300\n");
        let started = Instant::now();

        let descendants = ps_descendant_process_ids(
            &stubs.path().join("stalled-ps"),
            Duration::from_millis(100),
            1,
        );

        assert!(descendants.is_empty());
        assert!(started.elapsed() < Duration::from_secs(120));
    }

    #[cfg(unix)]
    #[test]
    fn ps_descendant_lookup_collects_the_whole_process_subtree() {
        use nils_test_support::StubBinDir;

        let stubs = StubBinDir::new();
        stubs.write_exe(
            "rows-ps",
            "#!/usr/bin/env sh\nprintf '%s\\n' '10 1' '11 10' '12 11' '13 99'\n",
        );

        let descendants =
            ps_descendant_process_ids(&stubs.path().join("rows-ps"), Duration::from_secs(60), 1);

        assert_eq!(descendants, vec![10, 11, 12]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn descendant_lookup_includes_children_spawned_by_worker_threads() {
        use std::sync::mpsc;

        let (pid_sender, pid_receiver) = mpsc::channel();
        let (stop_sender, stop_receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut child = Command::new("/bin/sleep")
                .arg("60")
                .spawn()
                .expect("spawn worker child");
            pid_sender.send(child.id()).expect("send child pid");
            let _ = stop_receiver.recv();
            let _ = child.kill();
            let _ = child.wait();
        });
        let child_pid = pid_receiver.recv().expect("worker child pid") as libc::pid_t;

        let descendants = descendant_process_ids(std::process::id() as libc::pid_t);

        stop_sender.send(()).expect("stop worker");
        worker.join().expect("worker joined");
        assert!(
            descendants.contains(&child_pid),
            "descendant lookup must scan children owned by every task"
        );
    }

    #[cfg(unix)]
    #[test]
    fn probe_modes_share_one_absolute_deadline() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let program = tmp.path().join("hanging-claude");
        let calls = tmp.path().join("calls");
        std::fs::write(
            &program,
            format!(
                "#!/usr/bin/env sh\nprintf x >> '{}'\nexec sleep 60\n",
                calls.display()
            ),
        )
        .expect("write program");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
            .expect("chmod program");

        let deadline = Instant::now() + Duration::from_secs(2);
        let error = probe_claude_cli_usage_with_modes(
            &program,
            &[ProbeMode::Pipe, ProbeMode::Pipe],
            deadline,
        )
        .expect_err("probe deadline");

        assert!(error.to_string().contains("timed out"));
        let call_count = match std::fs::read_to_string(calls) {
            Ok(calls) => calls,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => panic!("read call count: {error}"),
        };
        assert_eq!(call_count, if call_count.is_empty() { "" } else { "x" });
    }

    #[cfg(unix)]
    #[test]
    fn pty_timeout_kills_hup_ignoring_command() {
        use std::os::unix::fs::PermissionsExt;

        let Some(script) = process::find_in_path("script") else {
            return;
        };
        let tmp = tempfile::tempdir().expect("tempdir");
        let program = tmp.path().join("hup-ignoring-claude");
        let pid_file = tmp.path().join("command.pid");
        std::fs::write(
            &program,
            format!(
                "#!/usr/bin/env sh\ntrap '' HUP TERM\nprintf '%s' \"$$\" > '{}'\nwhile :; do sleep 1; done\n",
                pid_file.display()
            ),
        )
        .expect("write program");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
            .expect("chmod program");

        let mode = ProbeMode::Pty(ScriptLauncher {
            program: script,
            flavor: platform_script_flavor(),
        });
        let _ = probe_claude_cli_usage_with_mode(
            &program,
            Instant::now() + Duration::from_secs(1),
            &mode,
        );
        let pid = std::fs::read_to_string(&pid_file)
            .expect("command pid")
            .parse::<libc::pid_t>()
            .expect("numeric pid");
        let deadline = Instant::now() + Duration::from_secs(2);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        let survived = unsafe { libc::kill(pid, 0) } == 0;
        if survived {
            unsafe {
                let _ = libc::kill(pid, libc::SIGKILL);
            }
        }
        assert!(
            !survived,
            "PTY command must not survive its launcher timeout"
        );
    }

    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    #[test]
    fn platform_script_flavor_is_bsd_on_bsd_targets() {
        assert_eq!(platform_script_flavor(), ScriptFlavor::Bsd);
    }

    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    )))]
    #[test]
    fn platform_script_flavor_is_util_linux_on_other_targets() {
        assert_eq!(platform_script_flavor(), ScriptFlavor::UtilLinux);
    }

    #[test]
    fn cli_usage_parser_never_attributes_later_lines_to_a_window() {
        let usage = parse_cli_usage_output(
            "Current session\n\
             42% used\n\
             Resets 4:59am (Example/Zone)\n\
             99% used of context\n\
             Resets tomorrow\n\
             Current week (all models)\n\
             61%used\n\
             99% used of context\n",
        )
        .expect("usage");

        let five = usage.five_hour.expect("five hour");
        assert_eq!(five.used_percent, 42.0);
        assert_eq!(five.resets_at.as_deref(), Some("4:59am (Example/Zone)"));
        assert!(usage.seven_day.is_none());
    }

    #[test]
    fn cli_usage_parser_closes_a_window_at_a_whitespace_only_line() {
        let usage = parse_cli_usage_output(
            "Current week (all models)\n\
             \x20\n\
             61% used\n",
        );

        assert!(usage.is_none());
    }

    #[test]
    fn cli_usage_parser_rejects_loose_openers_and_per_model_weekly() {
        let usage = parse_cli_usage_output(
            "Current session\n\
             42% used\n\
             30% used\n\
             \n\
             Last session 5h ago\n\
             88% used\n\
             \n\
             Current week (Fable)\n\
             77% used\n\
             Resets Nov 15, 9pm (Example/Zone)\n",
        )
        .expect("usage");

        let five = usage.five_hour.expect("five hour");
        assert_eq!(five.used_percent, 42.0);
        assert_eq!(five.resets_at, None);
        assert!(usage.seven_day.is_none());
    }

    #[test]
    fn cli_usage_parser_reads_pty_crlf_screen_with_sgr() {
        let fixture = include_str!("../../tests/fixtures/claude_usage_screen.txt");
        let colored = fixture
            .lines()
            .map(|line| format!("\x1b[1m{line}\x1b[0m"))
            .collect::<Vec<_>>();
        for raw in [fixture.replace('\n', "\r\n"), colored.join("\r\n")] {
            let usage = parse_cli_usage_output(&raw).expect("usage");

            let five = usage.five_hour.expect("five hour");
            assert_eq!(five.used_percent, 42.0);
            assert_eq!(five.resets_at.as_deref(), Some("4:59am (Example/Zone)"));
            let weekly = usage.seven_day.expect("weekly");
            assert_eq!(weekly.used_percent, 61.0);
            assert_eq!(
                weekly.resets_at.as_deref(),
                Some("Nov 15, 8:59pm (Example/Zone)")
            );
        }
    }

    #[test]
    fn cli_usage_parser_takes_only_a_resets_line_as_the_reset() {
        let usage = parse_cli_usage_output(
            "Current session\n\
             42% used\n\
             Approximate: sessions on this machine only\n",
        )
        .expect("usage");

        assert_eq!(usage.five_hour.expect("five hour").resets_at, None);
    }

    #[test]
    fn cli_usage_parser_collapses_cr_lf_runs() {
        for ending in ["\r", "\r\r\n", "\n\r"] {
            let raw = [
                "Current session",
                "42% used",
                "Resets 4:59am (Example/Zone)",
                "Current week (all models)",
                "61% used",
                "Resets Nov 15, 8:59pm (Example/Zone)",
            ]
            .join(ending);
            let usage = parse_cli_usage_output(&raw).expect("usage across CR/LF run");
            let five = usage.five_hour.expect("five hour");
            assert_eq!(five.used_percent, 42.0, "ending: {ending:?}");
            assert_eq!(five.resets_at.as_deref(), Some("4:59am (Example/Zone)"));
            let weekly = usage.seven_day.expect("weekly");
            assert_eq!(weekly.used_percent, 61.0, "ending: {ending:?}");
            assert_eq!(
                weekly.resets_at.as_deref(),
                Some("Nov 15, 8:59pm (Example/Zone)")
            );
        }
    }

    #[test]
    fn cli_usage_parser_uses_latest_frame_without_stale_windows_or_resets() {
        let first = "Current session\n42% used\nResets 4:59am (Example/Zone)\n\
                     Current week (all models)\n61% used\nResets Nov 15, 8:59pm (Example/Zone)\n";
        for tail in [
            "",
            "Current week (all models)\n67% used\nResets Nov 16, 9pm (Example/Zone)\n",
        ] {
            let raw = format!("{first}Current session\n98% used\n{tail}");
            let usage = parse_cli_usage_output(&raw).expect("latest frame");
            let five = usage.five_hour.expect("latest session");
            assert_eq!(five.used_percent, 98.0);
            assert_eq!(five.resets_at, None);
            if tail.is_empty() {
                assert!(usage.seven_day.is_none(), "no stale weekly window");
            } else {
                let weekly = usage.seven_day.expect("latest weekly");
                assert_eq!(weekly.used_percent, 67.0);
                assert_eq!(
                    weekly.resets_at.as_deref(),
                    Some("Nov 16, 9pm (Example/Zone)")
                );
            }
        }
    }

    #[test]
    fn cli_usage_parser_leaves_collapsed_percentage_forms_unavailable() {
        let usage = parse_cli_usage_output(
            "Current session\n98%used\nResets6:20am(Example/Zone)\n\
             Current week (all models)\n67%used\nResetsNov 15,9pm(Example/Zone)\n",
        );
        assert!(usage.is_none());
    }

    #[test]
    fn cli_usage_parser_blank_line_blocks_unrelated_context_values() {
        let usage = parse_cli_usage_output(
            "Current session\n42% used\nResets 4:59am\n\n\
             Current week (all models)\n\n79% used of context window\nResets tomorrow",
        )
        .expect("session usage");
        assert_eq!(usage.five_hour.expect("session").used_percent, 42.0);
        assert!(usage.seven_day.is_none());
    }

    #[test]
    fn cli_usage_parser_blank_line_after_heading_closes_window() {
        for boundary in ["\n\n", "\r\r", "\r\n\r\n", "\n\r\n"] {
            let raw = format!("Current session{boundary}42% used\nResets tomorrow");
            assert!(parse_cli_usage_output(&raw).is_none(), "{boundary:?}");
        }
    }

    #[test]
    fn cli_usage_parser_blank_line_after_percentage_closes_window() {
        for boundary in ["\n\n", "\r\r", "\r\n\r\n", "\n\r\n"] {
            let raw = format!("Current session\n42% used{boundary}Resets tomorrow");
            let usage = parse_cli_usage_output(&raw).expect("session usage");
            assert_eq!(
                usage.five_hour.expect("session").resets_at,
                None,
                "{boundary:?}"
            );
        }
    }

    #[test]
    fn cli_usage_parser_blank_line_in_screen_fixture_closes_window() {
        let raw = include_str!("../../tests/fixtures/claude_usage_screen.txt").replace(
            "  Current week (all models)\n",
            "  Current week (all models)\n\n",
        );
        let usage = parse_cli_usage_output(&raw).expect("session usage");
        assert_eq!(usage.five_hour.expect("session").used_percent, 42.0);
        assert!(usage.seven_day.is_none());
    }
}
