//! `claude-cli diag rate-limits`: Claude OAuth usage per profile, in the shared
//! `diag rate-limits` result shape.
//!
//! Targets are the profiles in `CLAUDE_SECRET_DIR` (`<name>.json`) or, with no
//! target, the active login. Each target's stored access token reads
//! `GET /api/oauth/usage` once. Tokens are never refreshed, rewritten, or
//! printed; an expired token is reported without a request.
//!
//! The read sends Claude Code's status query and User-Agent (`status.rs`), so
//! every network result also carries the normalized `limit_resets` and
//! `limit_resets_checked_at`. The cache keeps the last network `limit_resets`,
//! so cached and cache-fallback results carry it with the time it was read.

mod cache;
mod cached;
pub(crate) mod display;
mod observation;
pub(crate) mod scoped;
pub(crate) mod status;

use anyhow::Result;
use chrono::{Local, TimeZone, Utc};
use nils_common::diag_output;
use nils_common::env as shared_env;
use nils_common::provider_usage::ProviderUsageReason;
use nils_common::rate_limits::driver::{self, CacheFallbackPolicy};
use nils_common::rate_limits::schema::{self, LOCAL_DATETIME, LOCAL_DATETIME_WITH_OFFSET};
use nils_common::rate_limits::values::{self as shared_values, normalize_one_line};
use nils_common::rate_limits::{
    OneLineFetch, ProgressSink, ProviderSpec, RC_NO_RATE_LIMIT_WINDOW, RateLimitResult,
    RateLimitWindow, RateLimitsProvider, ResetCredits, ResetEpochs, RunOptions, TargetIdentity,
    WeeklyValues, WindowValues,
};
use nils_common::usage_time::reset_epoch_seconds_from_str;
use nils_term::progress::{Progress, ProgressFinish, ProgressOptions};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

use crate::auth::{keychain, store};
use crate::prompt_segment::client::RequestFailure;
use crate::prompt_segment::render::{self as usage_render, Window};

pub use nils_common::rate_limits::RunOptions as RateLimitsOptions;

const SCHEMA_VERSION: &str = "claude-cli.diag.rate-limits.v1";
const COMMAND: &str = "diag rate-limits";
const TOOL: &str = "claude-rate-limits";
const FIVE_HOUR_LABEL: &str = "5h";
const WEEKLY_LABEL: &str = "Weekly";
const FIVE_HOUR_MINUTES: i64 = 300;
const WEEKLY_MINUTES: i64 = 10_080;
/// Row and cache name of an active login that no profile holds.
const ACTIVE_NAME: &str = "active";
const ASYNC_JSON_NO_CACHE_FALLBACK_ENV: &str = "CLAUDE_RATE_LIMITS_ASYNC_JSON_NO_CACHE_FALLBACK";

static CLAUDE_SPEC: ProviderSpec = ProviderSpec {
    provider: "claude",
    schema_version: SCHEMA_VERSION,
    command: COMMAND,
    tool: TOOL,
    table_title: "Claude rate limits for all accounts",
    secret_dir_env: store::SECRET_DIR_ENV,
    usage: "claude-cli diag rate-limits [--cached] [--format text|json] [--one-line] [--all] [--async [--watch] [--jobs N]] [profile]",
    default_all_env: Some("CLAUDE_RATE_LIMITS_DEFAULT_ALL_ENABLED"),
    watch_max_rounds_env: "CLAUDE_RATE_LIMITS_WATCH_MAX_ROUNDS",
    watch_interval_env: "CLAUDE_RATE_LIMITS_WATCH_INTERVAL_SECONDS",
};

pub fn run(options: &RateLimitsOptions) -> i32 {
    driver::run(&ClaudeRateLimits, options).unwrap_or(1)
}

struct ClaudeRateLimits;

struct ClaudeProgress(Progress);

impl ProgressSink for ClaudeProgress {
    fn set_message(&self, message: String) {
        self.0.set_message(message);
    }

    fn inc(&self, delta: u64) {
        self.0.inc(delta);
    }

    fn finish_and_clear(self: Box<Self>) {
        self.0.finish_and_clear();
    }
}

/// A target's stored OAuth access token.
struct Login {
    access_token: String,
    expires_at_ms: Option<i64>,
    plan: Option<&'static str>,
}

/// One live usage read.
enum Fetch {
    Windows {
        values: WeeklyValues,
        windows: Vec<RateLimitWindow>,
        limit_resets: Value,
        owner_key: Option<String>,
        fetched_at: i64,
    },
    NoWindow {
        limit_resets: Value,
        fetched_at: i64,
    },
    Failed {
        code: &'static str,
        message: String,
        reason: Option<ProviderUsageReason>,
    },
}

impl RateLimitsProvider for ClaudeRateLimits {
    fn spec(&self) -> &ProviderSpec {
        &CLAUDE_SPEC
    }

    fn now_epoch(&self) -> i64 {
        Utc::now().timestamp()
    }

    fn format_local(&self, epoch: i64, format: &str) -> Option<String> {
        format_local(epoch, format)
    }

    fn progress(&self, total: usize, prefix: &str) -> Option<Box<dyn ProgressSink>> {
        Some(Box::new(ClaudeProgress(Progress::new(
            total as u64,
            ProgressOptions::default()
                .with_prefix(prefix)
                .with_finish(ProgressFinish::Clear),
        ))))
    }

    fn secret_dir(&self) -> PathBuf {
        store::secret_dir().unwrap_or_default()
    }

    fn async_json_targets(
        &self,
    ) -> std::result::Result<Vec<PathBuf>, driver::TargetDiscoveryError> {
        let secret_dir = self.secret_dir();
        let profile_dir_missing = std::fs::metadata(&secret_dir)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let active = read_active_login().ok();
        let active_path = active.as_ref().and_then(|_| store::credentials_file());
        let mut targets =
            match driver::collect_json_targets_from_dir(&CLAUDE_SPEC, &secret_dir, true) {
                Ok(targets) => targets,
                Err(error) if profile_dir_missing || error.1.contains("no secrets found") => {
                    return match active_path {
                        Some(path) => Ok(vec![path]),
                        None => Err(error),
                    };
                }
                Err(error) => return Err(error),
            };

        if let (Some(active), Some(active_path)) = (active, active_path) {
            let represented = targets.iter().any(|target| {
                read_profile_login(target)
                    .is_ok_and(|profile| profile.access_token == active.access_token)
            });
            if !represented {
                targets.push(active_path);
            }
        }
        targets.sort();
        Ok(targets)
    }

    fn identity(&self, target: &Path) -> TargetIdentity {
        TargetIdentity {
            provider: "claude".to_string(),
            name: target_name(target),
            target_file: target_file_name(target),
        }
    }

    fn clear_cache(&self) -> std::result::Result<(), String> {
        cache::clear()
    }

    fn run_single(&self, args: &RunOptions, cached: bool, one_line: bool) -> Result<i32> {
        run_single(self, args, cached, one_line)
    }

    fn json_result(
        &self,
        target: &Path,
        cached: bool,
        fallback: CacheFallbackPolicy,
    ) -> RateLimitResult {
        let fallback = if shared_env::env_truthy(ASYNC_JSON_NO_CACHE_FALLBACK_ENV) && !cached {
            CacheFallbackPolicy::NoWindow
        } else {
            fallback
        };
        json_result(self, target, cached, fallback)
    }

    fn async_one_line(&self, target: &Path, cached: bool) -> OneLineFetch {
        let name = target_name(target);
        if cached {
            return observation::cached_one_line(target, &name);
        }
        let mut errors = Vec::new();
        let (plan, fetched) = fetch(target);
        match fetched {
            Fetch::Windows {
                values,
                windows,
                limit_resets,
                owner_key,
                fetched_at,
            } => {
                write_cache(
                    &name,
                    &values,
                    &windows,
                    &limit_resets,
                    owner_key.as_deref(),
                    fetched_at,
                );
                OneLineFetch {
                    note: display_note(plan, Some(&limit_resets)),
                    line: shared_values::one_line_from_values(&values, format_local_datetime)
                        .map(normalize_one_line),
                    ..Default::default()
                }
            }
            Fetch::NoWindow { limit_resets, .. } => {
                let note = display_note(plan, Some(&limit_resets));
                if let Some(mut fetch) = stale_one_line_for_target(target, &name, &mut errors) {
                    fetch.note = note;
                    return fetch;
                }
                OneLineFetch {
                    note,
                    rc: RC_NO_RATE_LIMIT_WINDOW,
                    no_window: true,
                    err: errors.join("\n"),
                    ..Default::default()
                }
            }
            Fetch::Failed {
                message, reason, ..
            } => {
                errors.push(message);
                if let Some(mut result) = stale_one_line_for_target(target, &name, &mut errors) {
                    result.note = display_failure_note(target, plan, reason);
                    result.stale = true;
                    return result;
                }
                OneLineFetch {
                    rc: 1,
                    err: errors.join("\n"),
                    note: display_failure_note(target, plan, reason),
                    ..Default::default()
                }
            }
        }
    }

    fn sequential_one_line(&self, target: &Path, cached: bool, debug: bool) -> OneLineFetch {
        let name = target_name(target);
        if cached {
            let fetch = observation::cached_one_line(target, &name);
            if debug && !fetch.err.is_empty() {
                eprintln!("{}", fetch.err);
            }
            return fetch;
        }
        let (plan, fetched) = fetch(target);
        match fetched {
            Fetch::Windows {
                values,
                windows,
                limit_resets,
                owner_key,
                fetched_at,
            } => {
                write_cache(
                    &name,
                    &values,
                    &windows,
                    &limit_resets,
                    owner_key.as_deref(),
                    fetched_at,
                );
                OneLineFetch {
                    note: display_note(plan, Some(&limit_resets)),
                    line: shared_values::one_line_from_values(&values, format_local_datetime),
                    ..Default::default()
                }
            }
            Fetch::NoWindow { limit_resets, .. } => {
                let owner_key = active_owner_key(target);
                OneLineFetch {
                    note: display_note(plan, Some(&limit_resets)),
                    line: cache::read_allow_stale_owned(&name, &owner_key, now_epoch())
                        .ok()
                        .and_then(|read| {
                            shared_values::one_line_from_cache(&read.entry, format_local_datetime)
                        }),
                    no_window: true,
                    ..Default::default()
                }
            }
            Fetch::Failed {
                message, reason, ..
            } => {
                if reason == Some(ProviderUsageReason::RateLimited) {
                    let mut errors = Vec::new();
                    if let Some(mut result) = stale_one_line_for_target(target, &name, &mut errors)
                    {
                        result.stale = true;
                        result.note = display_failure_note(target, plan, reason);
                        return result;
                    }
                }
                if debug {
                    eprintln!("{message}");
                }
                OneLineFetch {
                    note: display_failure_note(target, plan, reason),
                    ..Default::default()
                }
            }
        }
    }

    fn row_reset_epochs(
        &self,
        target: &Path,
        cached: bool,
        _fill_from_stale_cache: bool,
    ) -> ResetEpochs {
        let name = target_name(target);
        let read = if cached {
            cached::read(target, &name).ok()
        } else {
            cache::read_allow_stale_owned(&name, &active_owner_key(target), now_epoch()).ok()
        };
        read.map(|read| read.entry)
            .map(|entry| ResetEpochs {
                non_weekly: entry.non_weekly_reset_epoch.filter(|epoch| *epoch > 0),
                weekly: entry.weekly_reset_epoch.filter(|epoch| *epoch > 0),
            })
            .unwrap_or_default()
    }

    /// The recorded current default `auth current` reports, when listed.
    fn current_name(&self, targets: &[PathBuf]) -> Option<String> {
        let current = match store::read_current().ok()? {
            Some(current) => current,
            None => {
                let active = read_active_login().ok()?;
                return targets
                    .iter()
                    .find(|target| {
                        read_target_login(target)
                            .is_ok_and(|login| login.access_token == active.access_token)
                    })
                    .map(|target| target_name(target));
            }
        };
        targets
            .iter()
            .map(|target| target_name(target))
            .find(|name| *name == current)
    }
}

fn run_single(
    provider: &ClaudeRateLimits,
    args: &RunOptions,
    cached: bool,
    one_line: bool,
) -> Result<i32> {
    let target = match args.secret.as_deref() {
        Some(name) => {
            if store::validate_profile_name(name).is_err() {
                return emit_single_error(
                    args.json,
                    "invalid-profile-name",
                    format!("{TOOL}: invalid profile name"),
                    None,
                    64,
                );
            }
            let target = provider.secret_dir().join(format!("{name}.json"));
            if !target.is_file() {
                return emit_single_error(
                    args.json,
                    "target-not-found",
                    format!("{TOOL}: profile '{name}' not found"),
                    Some(serde_json::json!({ "target_file": target_file_name(&target) })),
                    1,
                );
            }
            target
        }
        None => match store::credentials_file() {
            Some(path) => path,
            None => {
                return emit_single_error(
                    args.json,
                    "config-dir-unresolved",
                    format!("{TOOL}: cannot resolve the Claude config directory"),
                    None,
                    1,
                );
            }
        },
    };

    if cached {
        return match cached::read(&target, &target_name(&target)) {
            Ok(read) => {
                if let Some(line) =
                    shared_values::one_line_from_cache(&read.entry, format_local_datetime)
                {
                    println!("{line}");
                }
                Ok(0)
            }
            Err(err) => {
                eprintln!("{err}");
                Ok(1)
            }
        };
    }

    let result = json_result(provider, &target, false, CacheFallbackPolicy::NoWindow);
    let rc = if result.ok { 0 } else { 1 };
    if args.json {
        schema::emit_single_envelope(&CLAUDE_SPEC, result.ok, result)?;
        return Ok(rc);
    }
    if let Some(error) = &result.error {
        eprintln!("{}", error.message);
        if !one_line && let Some(note) = display_note(result.plan.as_deref(), None) {
            eprintln!("{note}");
        }
        return Ok(rc);
    }

    let summary = result.summary.as_ref();
    if one_line {
        if let Some(summary) = summary
            && let Some(line) = shared_values::format_one_line_output(
                summary.non_weekly_label.as_deref(),
                summary.non_weekly_remaining,
                summary.weekly_remaining,
                summary.weekly_reset_epoch,
                format_local_datetime,
            )
        {
            println!("{line}");
        }
        return Ok(rc);
    }

    let windows = result.windows.as_deref().unwrap_or_default();
    if windows.is_empty() {
        println!("No active rate-limit window");
    } else {
        println!("Rate limits remaining");
        for window in windows {
            let reset = window
                .reset_at_epoch
                .and_then(format_local_datetime)
                .unwrap_or_else(|| "?".to_string());
            println!("{} {}% • {}", window.label, window.remaining_percent, reset);
        }
    }
    let plan = result.plan.as_deref();
    let remaining = result
        .reset_credits
        .and_then(|credits| credits.available_count);
    if let Some(note) = display::note(plan, remaining, true) {
        println!("{note}");
    }
    Ok(rc)
}

/// Reports a single-target failure as a JSON error envelope or on stderr.
fn emit_single_error(
    json: bool,
    code: &str,
    message: String,
    details: Option<Value>,
    exit_code: i32,
) -> Result<i32> {
    if json {
        diag_output::emit_error(SCHEMA_VERSION, COMMAND, code, message, details)?;
    } else {
        eprintln!("{message}");
    }
    Ok(exit_code)
}

fn json_result(
    provider: &ClaudeRateLimits,
    target: &Path,
    cached: bool,
    fallback: CacheFallbackPolicy,
) -> RateLimitResult {
    let identity = provider.identity(target);
    let name = identity.name.clone();
    if cached {
        observation::import_shared_cache(target, &name);
        let mut result = from_cache(identity, "cache", &name, true);
        if let Ok(login) = read_target_login(target) {
            result.plan = login.plan.map(str::to_string);
            result.backoff_until = observation::retry_deadline(&login.access_token);
            if result.backoff_until.is_some() {
                result.reason_code = Some(ProviderUsageReason::RateLimited);
            }
        }
        return result;
    }

    let (plan, fetched) = fetch(target);
    let mut result = match fetched {
        Fetch::Windows {
            values,
            windows,
            limit_resets,
            owner_key,
            fetched_at,
        } => {
            write_cache(
                &name,
                &values,
                &windows,
                &limit_resets,
                owner_key.as_deref(),
                fetched_at,
            );
            let summary = schema::summary_from_weekly_values(&values, format_local_with_offset);
            let mut result = sanitize(RateLimitResult::ok(identity, "network", summary, windows));
            result.reset_credits = reset_credits(&limit_resets);
            result.limit_resets = Some(limit_resets);
            result.limit_resets_checked_at = Some(fetched_at);
            result
        }
        Fetch::NoWindow {
            limit_resets,
            fetched_at,
        } => {
            let credits = reset_credits(&limit_resets);
            let mut fallback_result = from_owned_cache(target, identity.clone(), &name);
            if fallback_result.ok {
                fallback_result.reset_credits = credits;
                fallback_result
            } else {
                let mut result = RateLimitResult::no_window(identity, credits);
                result.limit_resets = Some(limit_resets);
                result.limit_resets_checked_at = Some(fetched_at);
                result
            }
        }
        Fetch::Failed {
            code,
            message,
            reason,
        } => {
            if fallback == CacheFallbackPolicy::AnyFailure
                || (reason == Some(ProviderUsageReason::RateLimited)
                    && !shared_env::env_truthy(ASYNC_JSON_NO_CACHE_FALLBACK_ENV))
            {
                let mut fallback_result = from_owned_cache(target, identity.clone(), &name);
                if fallback_result.ok {
                    if reason == Some(ProviderUsageReason::RateLimited) {
                        fallback_result.reason_code = reason;
                        fallback_result.backoff_until = rate_limit_deadline(target);
                    }
                    fallback_result.plan = plan.map(str::to_string);
                    return fallback_result;
                }
            }
            let mut result =
                RateLimitResult::error(identity, "network", code, message, None, reason);
            if reason == Some(ProviderUsageReason::RateLimited) {
                result.backoff_until = rate_limit_deadline(target);
            }
            result
        }
    };
    result.plan = plan.map(str::to_string);
    result
}

/// The target account's shared provider cooldown deadline, in Unix seconds.
fn rate_limit_deadline(target: &Path) -> Option<i64> {
    let login = read_target_login(target).ok()?;
    observation::retry_deadline(&login.access_token)
}

fn reset_credits(status: &Value) -> Option<ResetCredits> {
    display::diagnostic_remaining(Some(status)).map(|available_count| ResetCredits {
        available_count: Some(available_count),
        status: None,
    })
}

fn display_note(plan: Option<&str>, status: Option<&Value>) -> Option<String> {
    display::note(plan, display::diagnostic_remaining(status), true)
}

fn display_failure_note(
    target: &Path,
    plan: Option<&str>,
    reason: Option<ProviderUsageReason>,
) -> Option<String> {
    match (
        observation::failure_note(target, reason),
        display_note(plan, None),
    ) {
        (Some(failure), Some(display)) => Some(format!("{failure} · {display}")),
        (failure, display) => failure.or(display),
    }
}

fn from_cache(
    identity: TargetIdentity,
    source: &str,
    name: &str,
    enforce_ttl: bool,
) -> RateLimitResult {
    let read = if enforce_ttl {
        cache::read_for_cached_mode(name, now_epoch())
    } else {
        cache::read_allow_stale(name, now_epoch())
    };
    match read {
        Ok(read) => result_from_read(identity, source, read),
        Err(message) => {
            RateLimitResult::error(identity, source, "cache-read-failed", message, None, None)
        }
    }
}

fn from_owned_cache(target: &Path, identity: TargetIdentity, name: &str) -> RateLimitResult {
    observation::import_shared_cache(target, name);
    let Some(owner_key) = read_target_login(target)
        .ok()
        .map(|login| crate::prompt_segment::token_key(&login.access_token))
    else {
        return RateLimitResult::error(
            identity,
            "network",
            "cache-owner-unavailable",
            format!("{TOOL}: active account changed; cache fallback unavailable"),
            None,
            None,
        );
    };
    match cache::read_allow_stale_owned(name, &owner_key, now_epoch()) {
        Ok(read) => result_from_read(identity, "cache-fallback", read),
        Err(message) => RateLimitResult::error(
            identity,
            "cache-fallback",
            "cache-read-failed",
            message,
            None,
            None,
        ),
    }
}

/// A cached result keeps the scoped windows and the last network
/// `limit_resets` that were stored with its entry.
fn result_from_read(
    identity: TargetIdentity,
    source: &str,
    read: cache::CacheRead,
) -> RateLimitResult {
    let mut result =
        RateLimitResult::from_cache(identity, source, &read.entry, format_local_with_offset);
    if let Some(windows) = result.windows.as_mut() {
        windows.extend(read.scoped);
    }
    if let Some(stored) = read.limit_resets {
        result.limit_resets = Some(stored.value);
        result.limit_resets_checked_at = Some(stored.checked_at);
    }
    sanitize(result)
}

/// Adds the fixed Claude window lengths and drops a missing weekly reset.
fn sanitize(mut result: RateLimitResult) -> RateLimitResult {
    if let Some(summary) = result.summary.as_mut()
        && summary.weekly_reset_epoch.is_some_and(|epoch| epoch <= 0)
    {
        summary.weekly_reset_epoch = None;
        summary.weekly_reset_local = None;
    }
    for window in result.windows.iter_mut().flatten() {
        window.window_minutes = window_minutes(&window.label);
    }
    result
}

fn window_minutes(label: &str) -> Option<i64> {
    match label {
        FIVE_HOUR_LABEL => Some(FIVE_HOUR_MINUTES),
        WEEKLY_LABEL => Some(WEEKLY_MINUTES),
        _ if label.starts_with(scoped::LABEL_PREFIX) => Some(WEEKLY_MINUTES),
        _ => None,
    }
}

fn cached_one_line(target: &Path, name: &str) -> OneLineFetch {
    match cached::read(target, name) {
        Ok(read) => OneLineFetch {
            line: shared_values::one_line_from_cache(&read.entry, format_local_datetime),
            ..Default::default()
        },
        Err(err) => OneLineFetch {
            rc: 1,
            err,
            ..Default::default()
        },
    }
}

fn active_owner_key(target: &Path) -> String {
    read_target_login(target)
        .ok()
        .map(|login| crate::prompt_segment::token_key(&login.access_token))
        .unwrap_or_default()
}

fn stale_one_line_for_target(
    target: &Path,
    name: &str,
    errors: &mut Vec<String>,
) -> Option<OneLineFetch> {
    observation::import_shared_cache(target, name);
    let owner_key = active_owner_key(target);
    match cache::read_allow_stale_owned(name, &owner_key, now_epoch()) {
        Ok(read) => {
            shared_values::one_line_from_cache(&read.entry, format_local_datetime).map(|line| {
                OneLineFetch {
                    line: Some(normalize_one_line(line)),
                    stale: read.stale,
                    ..Default::default()
                }
            })
        }
        Err(message) => {
            errors.push(message);
            None
        }
    }
}

fn write_cache(
    name: &str,
    values: &WeeklyValues,
    windows: &[RateLimitWindow],
    limit_resets: &Value,
    owner_key: Option<&str>,
    fetched_at: i64,
) {
    let _ = cache::write(name, fetched_at, values, windows, limit_resets, owner_key);
}

fn fetch(target: &Path) -> (Option<&'static str>, Fetch) {
    match read_target_login(target) {
        Ok(login) => (login.plan, fetch_login(&login)),
        Err(message) => (
            None,
            Fetch::Failed {
                code: "missing-access-token",
                message,
                reason: Some(ProviderUsageReason::AuthRequired),
            },
        ),
    }
}

fn fetch_login(login: &Login) -> Fetch {
    if login
        .expires_at_ms
        .is_some_and(|expires_at| expires_at <= Utc::now().timestamp_millis())
    {
        return Fetch::Failed {
            code: "access-token-expired",
            message: format!("{TOOL}: access token expired; refresh the login and retry"),
            reason: Some(ProviderUsageReason::AuthExpired),
        };
    }

    let body = match status::request_status(&login.access_token) {
        Ok(body) => body,
        Err(failure) => {
            let reason = request_failure_reason(&failure);
            return Fetch::Failed {
                code: "request-failed",
                message: format!("{TOOL}: usage request failed ({})", reason.as_str()),
                reason: Some(reason),
            };
        }
    };
    let mut result = parse_usage_body(&body.body, body.fetched_at);
    if let Fetch::Windows { owner_key, .. } = &mut result {
        *owner_key = Some(crate::prompt_segment::token_key(&login.access_token));
    }
    result
}

fn request_failure_reason(failure: &RequestFailure) -> ProviderUsageReason {
    match failure {
        RequestFailure::Backoff => ProviderUsageReason::RateLimited,
        RequestFailure::Client => ProviderUsageReason::Unknown,
        RequestFailure::Transport { timeout: true } => ProviderUsageReason::Timeout,
        RequestFailure::Transport { timeout: false } => ProviderUsageReason::ServiceUnavailable,
        RequestFailure::Http { status, .. } => match status {
            401 => ProviderUsageReason::AuthExpired,
            403 => ProviderUsageReason::PermissionDenied,
            429 => ProviderUsageReason::RateLimited,
            _ => ProviderUsageReason::ServiceUnavailable,
        },
    }
}

/// `fetched_at` is the epoch of the network read that returned `body`.
fn parse_usage_body(body: &str, fetched_at: i64) -> Fetch {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Fetch::Failed {
            code: "invalid-usage-payload",
            message: format!("{TOOL}: invalid usage payload"),
            reason: None,
        };
    };
    let limit_resets =
        serde_json::to_value(status::parse_limit_resets(&value)).unwrap_or(Value::Null);
    let Some(usage) = usage_render::parse_usage_value(&value) else {
        return if value.is_object() {
            Fetch::NoWindow {
                limit_resets,
                fetched_at,
            }
        } else {
            Fetch::Failed {
                code: "invalid-usage-payload",
                message: format!("{TOOL}: invalid usage payload"),
                reason: None,
            }
        };
    };

    let window_values = |window: &Window, label: &str| WindowValues {
        label: label.to_string(),
        remaining: window.remaining_percent,
        reset_epoch: reset_epoch(window).unwrap_or_default(),
    };
    let values = WeeklyValues {
        weekly: usage
            .seven_day
            .as_ref()
            .map(|window| window_values(window, WEEKLY_LABEL)),
        non_weekly: usage
            .five_hour
            .as_ref()
            .map(|window| window_values(window, FIVE_HOUR_LABEL)),
    };
    let mut windows: Vec<RateLimitWindow> = [
        (usage.five_hour.as_ref(), FIVE_HOUR_LABEL, FIVE_HOUR_MINUTES),
        (usage.seven_day.as_ref(), WEEKLY_LABEL, WEEKLY_MINUTES),
    ]
    .into_iter()
    .filter_map(|(window, label, minutes)| {
        let window = window?;
        Some(RateLimitWindow {
            label: label.to_string(),
            window_minutes: Some(minutes),
            used_percent: schema::percent_i64(window.used_percent),
            remaining_percent: window.remaining_percent,
            reset_at_epoch: reset_epoch(window),
            kind: None,
            model: None,
            allowance_percent_of_weekly: None,
        })
    })
    .collect();
    windows.extend(
        scoped::parse_weekly_scoped(&value)
            .iter()
            .map(|limit| limit.window(WEEKLY_MINUTES)),
    );
    Fetch::Windows {
        values,
        windows,
        limit_resets,
        owner_key: None,
        fetched_at,
    }
}

fn reset_epoch(window: &Window) -> Option<i64> {
    window
        .resets_at
        .as_deref()
        .and_then(|raw| reset_epoch_seconds_from_str(raw, None))
        .filter(|epoch| *epoch > 0)
}

fn is_active_target(target: &Path) -> bool {
    store::credentials_file().as_deref() == Some(target)
}

fn read_target_login(target: &Path) -> std::result::Result<Login, String> {
    if is_active_target(target) {
        read_active_login()
    } else {
        read_profile_login(target)
    }
}

fn read_profile_login(target: &Path) -> std::result::Result<Login, String> {
    let object = store::read_json_object(target, "profile-invalid")
        .map_err(|err| format!("{TOOL}: {}", err.message))?
        .unwrap_or_default();
    login_from_credentials(&object)
        .ok_or_else(|| format!("{TOOL}: no access token in {}", target_file_name(target)))
}

/// The active login Claude Code reads: the credentials file, else the Keychain.
fn read_active_login() -> std::result::Result<Login, String> {
    let path = store::credentials_file()
        .ok_or_else(|| format!("{TOOL}: cannot resolve the Claude config directory"))?;
    let mut object = store::read_json_object(&path, "active-credentials-invalid")
        .map_err(|err| format!("{TOOL}: {}", err.message))?;
    if object
        .as_ref()
        .is_none_or(|object| !object.contains_key("claudeAiOauth"))
        && keychain::enabled()
    {
        object = keychain::read_item().map_err(|err| format!("{TOOL}: {}", err.message))?;
    }
    object
        .as_ref()
        .and_then(login_from_credentials)
        .ok_or_else(|| format!("{TOOL}: no active Claude Code login"))
}

fn login_from_credentials(object: &Map<String, Value>) -> Option<Login> {
    let oauth = object.get("claudeAiOauth")?.as_object()?;
    let access_token = store::non_empty_str(oauth.get("accessToken"))?.trim();
    Some(Login {
        access_token: access_token.to_string(),
        expires_at_ms: oauth.get("expiresAt").and_then(Value::as_i64),
        plan: display::plan(oauth),
    })
}

/// Row, result, and cache name: the profile name, or for the active login the
/// profile that holds the same access token (else `active`).
fn target_name(target: &Path) -> String {
    if !is_active_target(target) {
        return target_file_name(target)
            .trim_end_matches(".json")
            .to_string();
    }
    let Ok(active) = read_active_login() else {
        return ACTIVE_NAME.to_string();
    };
    // The profile store can share the active config directory. Enumerating saved
    // profile names excludes the active .credentials.json from consideration.
    let profile_names = store::list_profiles().unwrap_or_default();
    if let Some(name) = profile_names.iter().find(|name| {
        store::profile_file(name)
            .ok()
            .and_then(|path| read_profile_login(&path).ok())
            .is_some_and(|login| login.access_token == active.access_token)
    }) {
        return name.clone();
    }

    if !profile_names.iter().any(|name| name == ACTIVE_NAME) {
        return ACTIVE_NAME.to_string();
    }

    if !profile_names.iter().any(|name| name == "active-login") {
        return "active-login".to_string();
    }
    let mut suffix = 2_u64;
    loop {
        let candidate = format!("active-login-{suffix}");
        if !profile_names.iter().any(|name| name == &candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn target_file_name(target: &Path) -> String {
    target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

fn now_epoch() -> i64 {
    Utc::now().timestamp()
}

fn format_local(epoch: i64, format: &str) -> Option<String> {
    let datetime = Local.timestamp_opt(epoch, 0).single()?;
    Some(datetime.format(format).to_string())
}

fn format_local_datetime(epoch: i64) -> Option<String> {
    format_local(epoch, LOCAL_DATETIME)
}

fn format_local_with_offset(epoch: i64) -> Option<String> {
    format_local(epoch, LOCAL_DATETIME_WITH_OFFSET)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn all_accounts_prefer_recorded_default_then_match_active_login() {
        use nils_test_support::{EnvGuard, GlobalStateLock};
        let lock = GlobalStateLock::new();
        let tmp = tempfile::TempDir::new().unwrap();
        let secrets = tmp.path().join("secrets");
        let config = tmp.path().join("config");
        std::fs::create_dir_all(&secrets).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let credentials = |token: &str| {
            serde_json::json!({ "claudeAiOauth": { "accessToken": token } }).to_string()
        };
        std::fs::write(secrets.join("alpha.json"), credentials("token-alpha")).unwrap();
        std::fs::write(secrets.join("beta.json"), credentials("token-beta")).unwrap();
        // The active login still carries alpha's token, but beta is the
        // recorded current default that `auth current` reports.
        std::fs::write(config.join(".credentials.json"), credentials("token-alpha")).unwrap();
        std::fs::write(secrets.join("current"), "beta\n").unwrap();
        let _secrets = EnvGuard::set(&lock, "CLAUDE_SECRET_DIR", secrets.to_str().unwrap());
        let _config = EnvGuard::set(&lock, "CLAUDE_CONFIG_DIR", config.to_str().unwrap());
        let _keychain = EnvGuard::set(&lock, "CLAUDE_AUTH_KEYCHAIN", "off");
        let targets = vec![secrets.join("alpha.json"), secrets.join("beta.json")];

        assert_eq!(
            ClaudeRateLimits.current_name(&targets).as_deref(),
            Some("beta")
        );
        std::fs::write(secrets.join("current"), "gamma\n").unwrap();
        assert_eq!(ClaudeRateLimits.current_name(&targets), None);
        std::fs::remove_file(secrets.join("current")).unwrap();
        assert_eq!(
            ClaudeRateLimits.current_name(&targets).as_deref(),
            Some("alpha")
        );
    }

    #[test]
    fn http_statuses_map_to_the_diag_reason_codes() {
        let http = |status| RequestFailure::Http {
            status,
            body: "Your subscription payment is past due".to_string(),
        };
        assert_eq!(
            request_failure_reason(&http(401)),
            ProviderUsageReason::AuthExpired
        );
        assert_eq!(
            request_failure_reason(&http(403)),
            ProviderUsageReason::PermissionDenied
        );
        assert_eq!(
            request_failure_reason(&http(429)),
            ProviderUsageReason::RateLimited
        );
        for status in [402, 404, 500, 503] {
            assert_eq!(
                request_failure_reason(&http(status)),
                ProviderUsageReason::ServiceUnavailable
            );
        }
    }

    #[test]
    fn multi_profile_collection_gets_a_progress_bar() {
        let progress = ClaudeRateLimits
            .progress(2, "claude-rate-limits ")
            .expect("progress sink");
        progress.set_message("alpha".to_string());
        progress.inc(1);
        progress.finish_and_clear();
    }

    #[test]
    fn usage_body_maps_claude_windows_and_treats_null_windows_as_benign() {
        let Fetch::Windows {
            values,
            windows,
            fetched_at,
            ..
        } = parse_usage_body(
            r#"{"five_hour":{"utilization":12.6,"resets_at":null},"seven_day":{"utilization":99.5,"resets_at":"2023-11-20T17:06:40Z"}}"#,
            1_700_000_000,
        )
        else {
            panic!("expected windows");
        };
        assert_eq!(fetched_at, 1_700_000_000);
        assert_eq!(values.non_weekly.expect("5h").remaining, 87);
        assert_eq!(values.weekly.expect("weekly").reset_epoch, 1_700_500_000);
        assert_eq!(
            serde_json::to_value(&windows).expect("json"),
            serde_json::json!([
                {"label": "5h", "window_minutes": 300, "used_percent": 13, "remaining_percent": 87},
                {"label": "Weekly", "window_minutes": 10080, "used_percent": 100, "remaining_percent": 0, "reset_at_epoch": 1_700_500_000}
            ])
        );
        assert!(matches!(
            parse_usage_body(r#"{"five_hour":null,"seven_day":null}"#, 1_700_000_000),
            Fetch::NoWindow { .. }
        ));
        assert!(matches!(
            parse_usage_body("not json", 1_700_000_000),
            Fetch::Failed {
                code: "invalid-usage-payload",
                ..
            }
        ));
    }
}
