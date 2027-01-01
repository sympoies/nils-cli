//! `agy-cli prompt-segment`: one cached prompt line for the active agy account,
//! with the same contract as `codex-cli prompt-segment`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use nils_common::env as shared_env;
use nils_common::fs as shared_fs;
use nils_common::provider_runtime::paths as runtime_paths;
use nils_common::rate_limits::values::{
    CacheEntry, WeeklyValues, WindowValues, parse_cache_entry, render_cache_entry,
};
use nils_common::rate_limits_ansi;
use nils_common::refresh_lock::{RefreshLock, is_stale, lock_dir_for_cache_file};
use nils_common::{diag_output, usage_cache_policy};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::store::{self, Login};

const SCHEMA_VERSION: &str = "agy-cli.prompt-segment.v1";
const DEFAULT_TTL_SECONDS: u64 = 180;
const DEFAULT_TIME_FORMAT: &str = "%m-%d %H:%M";
const DEFAULT_TIME_FORMAT_WITH_TIMEZONE: &str = "%m-%d %H:%M %:z";
const WEEK_MINUTES: i64 = 7 * 24 * 60;

pub struct PromptSegmentOptions {
    pub no_5h: bool,
    pub ttl: Option<String>,
    pub time_format: Option<String>,
    pub show_timezone: bool,
    pub refresh: bool,
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(default)
}

fn enabled() -> bool {
    shared_env::env_truthy("AGY_PROMPT_SEGMENT_ENABLED")
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// The live login's usability for the prompt, without exposing the login.
struct ActiveAuth {
    login: Option<Login>,
    reason: String,
}

impl ActiveAuth {
    fn usable(&self) -> bool {
        self.login.is_some()
    }
}

fn inspect_active_auth() -> ActiveAuth {
    match store::read_live() {
        Ok(Some(login)) => ActiveAuth {
            login: Some(login),
            reason: "ok".into(),
        },
        Ok(None) => ActiveAuth {
            login: None,
            reason: "login-not-found".into(),
        },
        Err(error) => ActiveAuth {
            login: None,
            reason: error.code.into(),
        },
    }
}

fn cache_dir() -> Option<PathBuf> {
    let root = shared_env::env_non_empty("ZSH_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| runtime_paths::resolve_zdotdir().map(|dir| dir.join("cache")))?;
    Some(root.join("agy").join("prompt-segment-rate-limits"))
}

fn payload_hash(login: &Login) -> String {
    let mut hash = Sha256::new();
    hash.update([login.kind as u8]);
    hash.update(&login.payload);
    store::hex(&hash.finalize())
}

/// The profile name when the live login is byte-identical to a saved profile.
/// No process is started: the prompt path must stay fast.
fn exact_profile(login: &Login) -> Option<String> {
    let dir = store::secret_dir()?;
    store::match_live(&dir, login, None)
        .filter(|(_, mode, _)| *mode == store::MatchMode::Exact)
        .map(|(file, _, _)| file.trim_end_matches(".json").to_string())
}

fn cache_file(login: &Login) -> Option<PathBuf> {
    let key = match exact_profile(login) {
        Some(name) => name,
        None => format!("auth_{}", payload_hash(login)),
    };
    Some(cache_dir()?.join(format!("{key}.kv")))
}

struct Cached {
    entry: CacheEntry,
    identity: Option<String>,
    stale: bool,
}

fn read_cached(cache_file: &Path, ttl_seconds: u64) -> Option<Cached> {
    let content = std::fs::read_to_string(cache_file).ok()?;
    let entry = parse_cache_entry(&content);
    if !entry.is_complete() {
        return None;
    }
    let now = now_epoch();
    let stale = !usage_cache_policy::classify_display_age_seconds(
        entry.fetched_at_epoch.map(|at| now - at),
    )
    .is_display_eligible()
        || entry.is_stale(now, ttl_seconds);
    let identity = content
        .lines()
        .find_map(|line| line.strip_prefix("identity="))
        .map(str::to_string);
    Some(Cached {
        entry,
        identity,
        stale,
    })
}

fn resolve_ttl_seconds(cli_ttl: Option<&str>) -> Result<u64, ()> {
    if let Some(raw) = cli_ttl {
        return shared_env::parse_duration_seconds(raw).ok_or(());
    }
    if let Ok(raw) = std::env::var("AGY_PROMPT_SEGMENT_TTL")
        && let Some(value) = shared_env::parse_duration_seconds(&raw)
    {
        return Ok(value);
    }
    Ok(DEFAULT_TTL_SECONDS)
}

fn format_epoch_local(epoch: i64, format: &str) -> Option<String> {
    let timestamp = jiff::Timestamp::from_second(epoch).ok()?;
    let zoned = timestamp.to_zoned_datetime(jiff::tz::TimeZone::system());
    Some(zoned.strftime(format).to_string())
}

fn render_line(
    entry: &CacheEntry,
    prefix: &str,
    show_5h: bool,
    time_format: &str,
) -> Option<String> {
    let color = shared_env::prompt_segment_color_enabled("AGY_PROMPT_SEGMENT_COLOR_ENABLED");
    let mut tokens = Vec::new();
    if show_5h
        && let (Some(label), Some(remaining)) = (
            entry.non_weekly_label.as_deref(),
            entry.non_weekly_remaining,
        )
    {
        tokens.push(rate_limits_ansi::format_percent_token(
            &format!("{label}:{remaining}%"),
            Some(color),
        ));
    }
    if let (Some(remaining), Some(reset)) = (entry.weekly_remaining, entry.weekly_reset_epoch) {
        tokens.push(rate_limits_ansi::format_percent_token(
            &format!("W:{remaining}%"),
            Some(color),
        ));
        tokens.push(format_epoch_local(reset, time_format).unwrap_or_else(|| "?".into()));
    }
    (!tokens.is_empty()).then(|| format!("{prefix}{}", tokens.join(" ")))
}

// The cache key binds this identity to the live login. Recheck the saved
// account before displaying it, without storing its email or starting agy.
fn identity_hash(email: &str) -> String {
    store::hex(&Sha256::digest(email.to_ascii_lowercase()))
}

fn display_name(login: &Login, cached_identity: Option<&str>) -> Option<String> {
    let name_source = std::env::var("AGY_PROMPT_SEGMENT_NAME_SOURCE")
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_else(|_| "secret".into());
    let dir = store::secret_dir()?;
    let email = crate::remote::retained_email(login);
    let saved = store::match_live(&dir, login, email.as_deref())
        .map(|(file, _, profile)| (file, profile))
        .or_else(|| {
            let identity = cached_identity?;
            store::saved_profiles(&dir).find(|(_, profile)| {
                profile.login.kind == login.kind
                    && profile
                        .email
                        .as_deref()
                        .is_some_and(|e| identity_hash(e) == identity)
            })
        });
    let Some((file, profile)) = saved else {
        if name_source == "email" {
            return None;
        }
        return crate::remote::match_named(&dir, login).map(|(name, _, _)| name);
    };
    if name_source != "email" {
        return file.strip_suffix(".json").map(str::to_owned);
    }
    let email = profile.email?;
    Some(
        if shared_env::env_truthy("AGY_PROMPT_SEGMENT_SHOW_FULL_EMAIL_ENABLED") {
            email
        } else {
            email.split('@').next().unwrap_or(&email).to_string()
        },
    )
}

fn name_prefix(login: &Login, cached_identity: Option<&str>) -> String {
    match display_name(login, cached_identity) {
        Some(name) if !name.trim().is_empty() => format!("{} ", name.trim()),
        _ => String::new(),
    }
}

fn apply_prompt_escape(line: String) -> String {
    if shared_env::env_truthy("AGY_PROMPT_SEGMENT_ZSH_ESCAPE_ENABLED") {
        return line.replace('%', "%%");
    }
    line
}

/// Weekly and shorter windows from the normalized `agy usage` windows.
fn weekly_values(windows: &[Value]) -> WeeklyValues {
    let mut out = WeeklyValues {
        weekly: None,
        non_weekly: None,
    };
    // Match the usage summary's group before requiring a weekly reset.
    let group = windows.first().and_then(|window| window.get("model"));
    for window in windows.iter().filter(|w| w.get("model") == group) {
        let (Some(label), Some(remaining)) = (
            window["label"].as_str(),
            window["remaining_percent"].as_i64(),
        ) else {
            continue;
        };
        let reset = window["reset_at_epoch"].as_i64().unwrap_or(0);
        let weekly = window["window_minutes"].as_i64() == Some(WEEK_MINUTES)
            || label.to_ascii_lowercase().contains("week");
        let values = WindowValues {
            label: label.to_string(),
            remaining,
            reset_epoch: reset,
        };
        if weekly && reset > 0 && out.weekly.is_none() {
            out.weekly = Some(values);
        } else if !weekly && out.non_weekly.is_none() {
            out.non_weekly = Some(values);
        }
    }
    out
}

fn last_attempt_path(cache_file: &Path) -> Option<PathBuf> {
    let stem = cache_file.file_stem()?.to_string_lossy();
    Some(cache_file.with_file_name(format!("{stem}.refresh.at")))
}

fn within_min_interval(cache_file: &Path, min_seconds: u64) -> bool {
    let Some(path) = last_attempt_path(cache_file) else {
        return false;
    };
    let last = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok())
        .unwrap_or(0);
    let age = now_epoch() - last;
    last > 0 && (0..i64::try_from(min_seconds).unwrap_or(i64::MAX)).contains(&age)
}

fn write_last_attempt(cache_file: &Path) {
    if let Some(path) = last_attempt_path(cache_file) {
        let _ = shared_fs::write_atomic(&path, now_epoch().to_string().as_bytes(), 0o600);
    }
}

fn enqueue_background_refresh(cache_file: &Path) {
    let Some(lock_dir) = lock_dir_for_cache_file(cache_file) else {
        return;
    };
    let min_seconds = env_u64("AGY_PROMPT_SEGMENT_REFRESH_MIN_SECONDS", 30);
    if min_seconds > 0 && within_min_interval(cache_file, min_seconds) {
        return;
    }
    let stale_seconds = env_u64("AGY_PROMPT_SEGMENT_LOCK_STALE_SECONDS", 90);
    if lock_dir.exists() && !is_stale(&lock_dir, stale_seconds) {
        return;
    }
    write_last_attempt(cache_file);
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = Command::new(exe);
    command
        .args(["prompt-segment", "--refresh"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let _ = command.spawn();
}

/// Query `agy usage` and rewrite the cache; `None` when usage has no window.
fn refresh_blocking(login: &Login) -> Option<Cached> {
    let cache_file = cache_file(login)?;
    let lock_dir = lock_dir_for_cache_file(&cache_file)?;
    let _lock = RefreshLock::acquire(
        &lock_dir,
        env_u64("AGY_PROMPT_SEGMENT_LOCK_STALE_SECONDS", 90),
    )?;
    let usage = crate::usage().ok()?;
    let weekly = weekly_values(usage["windows"].as_array()?);
    let fetched_at = now_epoch();
    let mut text = render_cache_entry(fetched_at, &weekly)?;
    // Exact and retained-email matches can be recomputed locally. Only
    // provider-confirmed saved identities need a hint on cached reads.
    let identity = store::secret_dir()
        .filter(|_| crate::remote::retained_email(login).is_none())
        .and_then(|dir| crate::account::confirmed_saved_match(&dir, login))
        .filter(|(_, mode, _)| *mode == store::MatchMode::Identity)
        .and_then(|(_, _, profile)| profile.email.map(|email| identity_hash(&email)));
    if let Some(identity) = &identity {
        text.push_str(&format!("\nidentity={identity}"));
    }
    shared_fs::write_atomic(&cache_file, text.as_bytes(), shared_fs::SECRET_FILE_MODE).ok()?;
    write_last_attempt(&cache_file);
    Some(Cached {
        entry: parse_cache_entry(&text),
        identity,
        stale: false,
    })
}

pub fn run(options: &PromptSegmentOptions) -> i32 {
    let Ok(ttl_seconds) = resolve_ttl_seconds(options.ttl.as_deref()) else {
        eprintln!("agy-cli prompt-segment: invalid --ttl");
        eprintln!(
            "usage: agy-cli prompt-segment [--no-5h] [--ttl <duration>] [--time-format <strftime>] [--show-timezone] [--refresh]"
        );
        return 2;
    };
    if !enabled() {
        return 0;
    }
    let auth = inspect_active_auth();
    let Some(login) = auth.login else {
        return 0;
    };
    let show_5h =
        shared_env::env_truthy_or("AGY_PROMPT_SEGMENT_SHOW_5H_ENABLED", true) && !options.no_5h;
    let time_format = match options.time_format.as_deref() {
        Some(value) => value,
        None if options.show_timezone => DEFAULT_TIME_FORMAT_WITH_TIMEZONE,
        None => DEFAULT_TIME_FORMAT,
    };
    let stale_suffix =
        std::env::var("AGY_PROMPT_SEGMENT_STALE_SUFFIX").unwrap_or_else(|_| " (stale)".to_string());
    let print = |line: Option<String>| {
        if let Some(line) = line.filter(|line| !line.trim().is_empty()) {
            println!("{}", apply_prompt_escape(line));
        }
    };

    if options.refresh {
        if let Some(cached) = refresh_blocking(&login) {
            print(render_line(
                &cached.entry,
                &name_prefix(&login, cached.identity.as_deref()),
                show_5h,
                time_format,
            ));
        }
        return 0;
    }

    let Some(cache_file) = cache_file(&login) else {
        return 0;
    };
    let cached = read_cached(&cache_file, ttl_seconds);
    if let Some(cached) = &cached {
        let mut line = render_line(
            &cached.entry,
            &name_prefix(&login, cached.identity.as_deref()),
            show_5h,
            time_format,
        );
        if cached.stale
            && let Some(line) = line.as_mut()
        {
            line.push_str(&stale_suffix);
        }
        print(line);
    }
    if cached.as_ref().is_none_or(|cached| cached.stale) {
        enqueue_background_refresh(&cache_file);
    }
    0
}

pub fn check() -> i32 {
    if enabled() && inspect_active_auth().usable() {
        0
    } else {
        1
    }
}

#[derive(Serialize)]
struct StatusResult {
    enabled: bool,
    authenticated: bool,
    prompt_segment_authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_file: Option<String>,
    auth_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_file: Option<String>,
    cache_exists: bool,
    cache_stale: bool,
    would_render: bool,
    reason: String,
}

pub fn status(output_json: bool) -> i32 {
    let enabled = enabled();
    let auth = inspect_active_auth();
    let ttl_seconds = resolve_ttl_seconds(None).unwrap_or(DEFAULT_TTL_SECONDS);
    let usable = auth.usable();
    let mut cache_path = None;
    let mut cached = None;
    if enabled
        && let Some(login) = &auth.login
        && let Some(path) = cache_file(login)
    {
        cached = read_cached(&path, ttl_seconds);
        cache_path = Some(path);
    }
    let cache_exists = cache_path.as_deref().is_some_and(Path::is_file);
    let cache_stale = cached.as_ref().is_some_and(|cached| cached.stale);
    let would_render = match (&auth.login, &cached) {
        (Some(login), Some(cached)) => render_line(
            &cached.entry,
            &name_prefix(login, cached.identity.as_deref()),
            shared_env::env_truthy_or("AGY_PROMPT_SEGMENT_SHOW_5H_ENABLED", true),
            DEFAULT_TIME_FORMAT,
        )
        .is_some_and(|line| !line.trim().is_empty()),
        _ => false,
    };
    let reason = if !enabled {
        "disabled".to_string()
    } else if !usable {
        auth.reason.clone()
    } else if would_render && cache_stale {
        "cache-stale".into()
    } else if would_render {
        "ready".into()
    } else if !cache_exists {
        "cache-missing".into()
    } else if cache_stale {
        "cache-expired".into()
    } else {
        "cache-empty-or-invalid".into()
    };
    let result = StatusResult {
        enabled,
        authenticated: usable,
        prompt_segment_authenticated: usable,
        auth_file: usable.then(store::live_label),
        auth_reason: auth.reason,
        cache_file: cache_path.map(|path| path.display().to_string()),
        cache_exists,
        cache_stale,
        would_render,
        reason,
    };
    if output_json {
        if diag_output::emit_success_result(SCHEMA_VERSION, "prompt-segment status", &result)
            .is_err()
        {
            return 1;
        }
    } else {
        println!(
            "agy: prompt-segment status enabled={} authenticated={} would_render={} reason={}",
            result.enabled, result.prompt_segment_authenticated, result.would_render, result.reason
        );
    }
    0
}
