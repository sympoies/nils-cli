//! The `agy` slot of `GET /usage/v1`, read from `agy-cli usage --format json`
//! (schema `cli.agy-cli.usage.v1`).
//!
//! `agy-cli` reports the active agy login only, so the slot has one entry with
//! `account: "active"`. A failure is an explicit `ok: false` entry (never an
//! empty window list that reads as 0 percent used). AI credits are not read,
//! projected, or enabled.

use nils_common::provider_usage::ProviderUsageReason;
use serde_json::{Number, Value};

use super::{
    Entry, HELPER_OUTPUT_LIMIT, HELPER_TIMEOUT, HelperError, HelperOutput, MAX_WINDOWS, Provider,
    Refresh, epoch_field, helper_failure, now_epoch, percent_field, run_helper, safe_token, window,
};

const AGY_USAGE_ARGS: &[&str] = &["usage", "--format", "json"];
const AGY_USAGE_SCHEMA: &str = "cli.agy-cli.usage.v1";
pub(super) const ACTIVE_ACCOUNT: &str = "active";
pub(super) const NOTE_NO_WINDOWS: &str = "Agy usage returned no windows.";
const NOT_INSTALLED: &str = "Agy is not installed.";

pub(super) fn reason_message(reason: ProviderUsageReason) -> &'static str {
    use ProviderUsageReason as R;
    match reason {
        R::AuthRequired => "Sign in to Agy to view usage.",
        R::AuthExpired => "Your Agy sign-in has expired. Sign in again.",
        R::Timeout => "Agy usage refresh timed out.",
        _ => "Agy usage is unavailable right now.",
    }
}

fn not_installed() -> Entry {
    let mut entry = Entry::unavailable(Provider::Agy, ProviderUsageReason::ServiceUnavailable);
    entry.account = Some(ACTIVE_ACCOUNT.to_string());
    entry.note = Some(NOT_INSTALLED);
    entry.error = Some(NOT_INSTALLED);
    entry
}

fn agy_window(raw: &Value) -> Option<Value> {
    let label = raw.get("label").and_then(Value::as_str)?;
    if label.is_empty() || label.len() > 64 || !label.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return None;
    }
    let used = percent_field(raw.get("used_percent"))?;
    let key: String = label
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let minutes = raw
        .get("window_minutes")
        .and_then(Value::as_u64)
        .map(Number::from);
    Some(window(
        &key,
        label,
        Some(used),
        minutes,
        epoch_field(raw.get("reset_at_epoch")),
    ))
}

fn success_entry(data: &Value, now: i64) -> Entry {
    let mut entry = Entry::new(Provider::Agy, true);
    entry.account = Some(ACTIVE_ACCOUNT.to_string());
    entry.plan = data
        .get("plan")
        .and_then(Value::as_str)
        .filter(|plan| safe_token(plan, 64, b"._-"))
        .map(str::to_string);
    entry.windows = data
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(agy_window)
        .take(MAX_WINDOWS)
        .collect();
    if entry.windows.is_empty() {
        entry.stale = true;
        entry.note = Some(NOTE_NO_WINDOWS);
    } else {
        entry.updated_at = Some(now);
    }
    entry
}

pub(super) fn parse(output: &HelperOutput, now: i64) -> Refresh {
    let unavailable = Refresh::Failed(ProviderUsageReason::ServiceUnavailable);
    let Ok(value) = serde_json::from_slice::<Value>(&output.stdout) else {
        return unavailable;
    };
    if value.get("schema_version").and_then(Value::as_str) != Some(AGY_USAGE_SCHEMA) {
        return unavailable;
    }
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => match value.get("data").filter(|data| data.is_object()) {
            Some(data) => Refresh::Completed(vec![success_entry(data, now)]),
            None => unavailable,
        },
        Some(false) => match value.pointer("/error/code").and_then(Value::as_str) {
            Some("not-installed") => Refresh::Completed(vec![not_installed()]),
            Some("logged-out") => {
                let mut entry =
                    Entry::unavailable(Provider::Agy, ProviderUsageReason::AuthRequired);
                entry.account = Some(ACTIVE_ACCOUNT.to_string());
                Refresh::Completed(vec![entry])
            }
            Some("upstream-timeout") => Refresh::Failed(ProviderUsageReason::Timeout),
            _ => unavailable,
        },
        None => unavailable,
    }
}

pub(super) fn refresh() -> Refresh {
    match run_helper(
        "agy-cli",
        AGY_USAGE_ARGS,
        &[],
        HELPER_TIMEOUT,
        HELPER_OUTPUT_LIMIT,
    ) {
        Ok(output) => parse(&output, now_epoch()),
        Err(HelperError::Spawn) => Refresh::Completed(vec![not_installed()]),
        Err(error) => Refresh::Failed(helper_failure(error)),
    }
}
