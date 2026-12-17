//! The `agy` slot of `GET /usage/v1`, read from
//! `agy-cli diag rate-limits --all --format json`
//! (schema `agy-cli.diag.rate-limits.v1`).
//!
//! The slot has one entry per saved agy profile. `account` is the profile
//! nickname, the key `agy-cli auth use` accepts; `current` marks the profile the
//! live login matches. A live login that matches no profile is one more entry
//! (`active`, or `active-login`). A failure is an explicit `ok: false` entry
//! (never an empty window list that reads as 0 percent used). AI credits are not
//! read, projected, or enabled.

use nils_common::provider_usage::ProviderUsageReason;
use serde_json::Value;

use super::{
    Entry, HELPER_OUTPUT_LIMIT, HELPER_TIMEOUT, HelperError, HelperOutput, MAX_ACCOUNTS,
    MAX_WINDOWS, Provider, Refresh, codex_window, epoch_field, helper_failure, now_epoch,
    percent_field, run_helper, safe_token, valid_nickname,
};

const AGY_USAGE_ARGS: &[&str] = &["diag", "rate-limits", "--all", "--format", "json"];
const AGY_USAGE_SCHEMA: &str = "agy-cli.diag.rate-limits.v1";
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

fn not_installed(account: &str) -> Entry {
    let mut entry = Entry::unavailable(Provider::Agy, ProviderUsageReason::ServiceUnavailable);
    entry.account = Some(account.to_string());
    entry.note = Some(NOT_INSTALLED);
    entry.error = Some(NOT_INSTALLED);
    entry
}

/// A window uses the codex/claude label grammar (`Weekly` or a duration such as
/// `5h`), so raw agy text never reaches a response; others are dropped.
fn agy_window(raw: &Value) -> Option<Value> {
    codex_window(
        raw.get("label"),
        percent_field(raw.get("used_percent")),
        epoch_field(raw.get("reset_at_epoch")),
    )
}

fn success_entry(data: &Value, account: &str, now: i64) -> Entry {
    let mut entry = Entry::new(Provider::Agy, true);
    entry.account = Some(account.to_string());
    entry.current = data.get("current").and_then(Value::as_bool) == Some(true);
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

/// A failed profile, from the fixed code agy-cli reports (never its message).
fn failure_entry(account: &str, code: Option<&str>) -> Entry {
    match code {
        Some("not-installed") => not_installed(account),
        other => {
            let reason = match other {
                Some("logged-out") => ProviderUsageReason::AuthRequired,
                Some("upstream-timeout") => ProviderUsageReason::Timeout,
                _ => ProviderUsageReason::ServiceUnavailable,
            };
            let mut entry = Entry::unavailable(Provider::Agy, reason);
            entry.account = Some(account.to_string());
            entry
        }
    }
}

pub(super) fn parse(output: &HelperOutput, now: i64) -> Refresh {
    let unavailable = Refresh::Failed(ProviderUsageReason::ServiceUnavailable);
    let Ok(value) = serde_json::from_slice::<Value>(&output.stdout) else {
        return unavailable;
    };
    if value.get("schema_version").and_then(Value::as_str) != Some(AGY_USAGE_SCHEMA)
        || value.get("command").and_then(Value::as_str) != Some("diag rate-limits")
        || value.get("mode").and_then(Value::as_str) != Some("all")
    {
        return unavailable;
    }
    let results: Vec<&Value> = value
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|result| {
            result
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(valid_nickname)
        })
        .take(MAX_ACCOUNTS)
        .collect();
    let code_of = |result: &Value| {
        result
            .pointer("/error/code")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let succeeded = |result: &Value| {
        result.get("ok").and_then(Value::as_bool) == Some(true)
            && result.get("status").and_then(Value::as_str) == Some("ok")
    };
    // A lone result that failed for any reason but "not signed in" or "not
    // installed" is a failed refresh, so the last good snapshot stays.
    if let [only] = results.as_slice()
        && !succeeded(only)
    {
        match code_of(only).as_deref() {
            Some("logged-out" | "not-installed") => {}
            Some("upstream-timeout") => return Refresh::Failed(ProviderUsageReason::Timeout),
            _ => return unavailable,
        }
    }
    if results.is_empty() {
        return unavailable;
    }
    Refresh::Completed(
        results
            .into_iter()
            .map(|result| {
                let account = result["name"].as_str().unwrap_or(ACTIVE_ACCOUNT);
                if succeeded(result) {
                    success_entry(result, account, now)
                } else {
                    failure_entry(account, code_of(result).as_deref())
                }
            })
            .collect(),
    )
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
        Err(HelperError::Spawn) => Refresh::Completed(vec![not_installed(ACTIVE_ACCOUNT)]),
        Err(error) => Refresh::Failed(helper_failure(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn output(value: Value) -> HelperOutput {
        HelperOutput {
            status: Some(0),
            stdout: serde_json::to_vec(&value).unwrap(),
        }
    }

    fn collection(results: Vec<Value>) -> HelperOutput {
        output(json!({
            "schema_version": AGY_USAGE_SCHEMA,
            "command": "diag rate-limits",
            "mode": "all",
            "ok": true,
            "results": results,
        }))
    }

    fn good(name: &str, windows: Value) -> Value {
        json!({"name": name, "ok": true, "status": "ok", "windows": windows})
    }

    fn failed(name: &str, code: &str) -> Value {
        json!({"name": name, "ok": false, "status": "error",
            "error": {"code": code, "message": "SECRET-MARKER"}})
    }

    fn entries(refresh: Refresh) -> Vec<Entry> {
        match refresh {
            Refresh::Completed(entries) => entries,
            Refresh::Failed(reason) => panic!("usage discarded: {reason:?}"),
        }
    }

    #[test]
    fn hostile_window_labels_never_reach_the_entry() {
        let windows = json!([
            {"label": "tok-abc123 who@host", "used_percent": 10, "reset_at_epoch": 4102462800_i64},
            {"label": "5h", "used_percent": 25, "reset_at_epoch": 4102462800_i64}
        ]);
        let entries = entries(parse(
            &collection(vec![good("active", windows)]),
            2_000_000_000,
        ));
        let text = serde_json::to_string(&entries[0].windows).unwrap();
        assert!(
            !text.contains("tok-abc123") && !text.contains("who@host"),
            "{text}"
        );
        assert_eq!(entries[0].windows.len(), 1);
        assert_eq!(entries[0].windows[0]["key"], "5h");
    }

    #[test]
    fn two_profiles_project_two_entries_with_one_current() {
        let windows =
            json!([{"label": "5h", "used_percent": 25, "reset_at_epoch": 4102462800_i64}]);
        let mut alpha = good("alpha", windows.clone());
        alpha["current"] = json!(true);
        let entries = entries(parse(
            &collection(vec![alpha, good("bravo", windows)]),
            2_000_000_000,
        ));
        let json: Vec<Value> = entries.iter().map(Entry::to_json).collect();
        assert_eq!(json[0]["account"], "alpha");
        assert_eq!(json[0]["current"], true);
        assert_eq!(json[1]["account"], "bravo");
        assert!(json[1].get("current").is_none());
    }

    #[test]
    fn a_failing_profile_keeps_the_other() {
        let windows =
            json!([{"label": "5h", "used_percent": 25, "reset_at_epoch": 4102462800_i64}]);
        let entries = entries(parse(
            &collection(vec![
                good("alpha", windows),
                failed("bravo", "logged-out"),
                failed("charlie", "provider-failed"),
            ]),
            2_000_000_000,
        ));
        assert_eq!(entries.len(), 3);
        assert!(entries[0].ok);
        let bravo = entries[1].to_json();
        assert_eq!(
            (bravo["ok"].clone(), bravo["reason_code"].clone()),
            (false.into(), "auth_required".into())
        );
        assert_eq!(entries[2].to_json()["reason_code"], "service_unavailable");
        assert!(
            !serde_json::to_string(&bravo)
                .unwrap()
                .contains("SECRET-MARKER")
        );
    }

    #[test]
    fn a_lone_upstream_timeout_is_a_slot_failure() {
        assert!(matches!(
            parse(&collection(vec![failed("active", "upstream-timeout")]), 0),
            Refresh::Failed(ProviderUsageReason::Timeout)
        ));
        assert!(matches!(
            parse(&collection(vec![failed("active", "provider-failed")]), 0),
            Refresh::Failed(ProviderUsageReason::ServiceUnavailable)
        ));
        // With another profile the timeout stays that profile's own entry.
        let two = entries(parse(
            &collection(vec![
                failed("alpha", "upstream-timeout"),
                failed("bravo", "logged-out"),
            ]),
            0,
        ));
        assert_eq!(two[0].to_json()["reason_code"], "timeout");
    }

    #[test]
    fn invalid_nicknames_are_dropped() {
        let windows =
            json!([{"label": "5h", "used_percent": 25, "reset_at_epoch": 4102462800_i64}]);
        let entries = entries(parse(
            &collection(vec![
                good("bad name", windows.clone()),
                good("../x", windows.clone()),
                good("alpha", windows),
            ]),
            2_000_000_000,
        ));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].account.as_deref(), Some("alpha"));
    }
}
