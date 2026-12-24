//! The `limit_resets` block of a Claude entry in `GET /usage/v1`, read from
//! `claude-cli diag rate-limits`. Every field is allowlisted: grant ids and
//! `next_grant_id` stay on the host. A malformed program is `null` and never
//! fails the entry.

use serde_json::{Map, Value, json};

use super::{Entry, MAX_STALE_SECONDS, epoch_field, safe_token};

const MAX_GRANTS: usize = 16;
const MAX_CLEARS: usize = 8;
const MAX_LABEL_CHARS: usize = 80;

#[derive(Clone, Debug)]
pub(super) struct LimitResets {
    programs: Value,
    /// When the provider was read, as Unix seconds.
    checked_at: Option<i64>,
    pub(super) stale: bool,
}

impl LimitResets {
    /// The block of one diag result; `None` when the result has none. A block
    /// whose provider read predates `read_started`, or is undated, is stale.
    pub(super) fn from_diag(result: &Value, read_started: i64) -> Option<Self> {
        let programs = result.get("limit_resets")?.as_object()?;
        let checked_at = epoch_field(result.get("limit_resets_checked_at"));
        Some(Self {
            programs: json!({
                "juniper_tide": programs.get("juniper_tide").and_then(session_reset),
                "cedar_ember": programs.get("cedar_ember").and_then(granted_resets),
            }),
            checked_at,
            stale: checked_at.is_none_or(|at| at < read_started),
        })
    }

    pub(super) fn write_to(&self, entry: &mut Value) {
        entry["limit_resets"] = self.programs.clone();
        if self.stale {
            entry["limit_resets_stale"] = json!(true);
            entry["limit_resets_checked_at"] = json!(self.checked_at);
        }
    }
}

/// Keep the last block of each account whose own refresh failed, as stale. Like
/// old windows, a block read `MAX_STALE_SECONDS` ago or earlier is not kept.
pub(super) fn keep_last_good(last: &[Entry], entries: &mut [Entry], now: i64) {
    for entry in entries.iter_mut().filter(|entry| !entry.ok) {
        entry.limit_resets = last
            .iter()
            .find(|known| known.account.is_some() && known.account == entry.account)
            .and_then(|known| known.limit_resets.clone())
            .filter(|resets| {
                resets
                    .checked_at
                    .is_some_and(|at| now - at < MAX_STALE_SECONDS)
            })
            .map(|resets| LimitResets {
                stale: true,
                ..resets
            });
    }
}

fn session_reset(value: &Value) -> Option<Value> {
    let program = value.as_object()?;
    Some(json!({
        "available": program.get("available")?.as_bool()?,
        "ineligible_reason": reason(program),
        "resets_per_week": count(program, "resets_per_week"),
        "next_available_at": epoch_field(program.get("next_available_at")),
        "weekly_resets_at": epoch_field(program.get("weekly_resets_at")),
    }))
}

fn granted_resets(value: &Value) -> Option<Value> {
    let program = value.as_object()?;
    let grants: Vec<Value> = program
        .get("grants")?
        .as_array()?
        .iter()
        .filter_map(grant)
        .take(MAX_GRANTS)
        .collect();
    Some(json!({
        "available": program.get("available")?.as_bool()?,
        "ineligible_reason": reason(program),
        "grants": grants,
        "cooldown_until": epoch_field(program.get("cooldown_until")),
        "weekly_resets_at": epoch_field(program.get("weekly_resets_at")),
    }))
}

/// A grant without a readable remaining count is dropped.
fn grant(value: &Value) -> Option<Value> {
    let grant = value.as_object()?;
    let resets_left = count(grant, "resets_left")?;
    let label = grant.get("label").and_then(Value::as_str).filter(|label| {
        label.chars().count() <= MAX_LABEL_CHARS && !label.chars().any(char::is_control)
    });
    let clears: Vec<&str> = grant
        .get("clears")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|limit| token(limit))
        .take(MAX_CLEARS)
        .collect();
    Some(json!({
        "label": label,
        "resets_total": count(grant, "resets_total"),
        "resets_left": resets_left,
        "starts_at": epoch_field(grant.get("starts_at")),
        "ends_at": epoch_field(grant.get("ends_at")),
        "clears": clears,
        "usable_now": grant.get("usable_now").and_then(Value::as_bool) == Some(true),
    }))
}

/// A bounded lowercase token, so free text never reaches a response.
fn token(value: &str) -> bool {
    safe_token(value, 40, b"_") && !value.bytes().any(|byte| byte.is_ascii_uppercase())
}

fn reason(program: &Map<String, Value>) -> Option<&str> {
    let reason = program.get("ineligible_reason")?.as_str()?;
    Some(if token(reason) { reason } else { "unknown" })
}

fn count(object: &Map<String, Value>, key: &str) -> Option<u64> {
    object.get(key).and_then(Value::as_u64)
}

#[cfg(test)]
mod tests {
    use super::super::Provider;
    use super::*;
    use pretty_assertions::assert_eq;

    const NOW: i64 = 2_000_000_000;

    fn entry(account: &str, ok: bool, checked_at: Option<i64>) -> Entry {
        let mut entry = Entry::new(Provider::Claude, ok);
        entry.account = Some(account.to_string());
        entry.limit_resets = checked_at.map(|at| LimitResets {
            programs: json!({ "juniper_tide": null, "cedar_ember": null }),
            checked_at: Some(at),
            stale: false,
        });
        entry
    }

    #[test]
    fn only_a_failed_account_keeps_its_own_recent_block() {
        let last = [
            entry("recent", true, Some(NOW - MAX_STALE_SECONDS + 1)),
            entry("old", true, Some(NOW - MAX_STALE_SECONDS)),
            entry("healthy", true, Some(NOW - 1)),
        ];
        let mut entries = [
            entry("recent", false, None),
            entry("old", false, None),
            entry("healthy", true, None),
            entry("other", false, None),
        ];
        keep_last_good(&last, &mut entries, NOW);

        let kept: Vec<_> = entries
            .iter()
            .map(|entry| entry.limit_resets.as_ref().map(|resets| resets.stale))
            .collect();
        assert_eq!(kept, vec![Some(true), None, None, None]);
    }

    #[test]
    fn unreadable_values_are_bounded_or_dropped() {
        let result = json!({ "limit_resets": { "cedar_ember": {
            "available": true,
            "ineligible_reason": "Some free text",
            "grants": [
                { "id": "a", "label": "x".repeat(81), "resets_left": 1, "clears": ["five_hour", "Free text"] },
                { "id": "b", "label": "No count" },
                "not a grant",
            ],
        }}});
        let mut served = json!({});
        LimitResets::from_diag(&result, NOW)
            .expect("block")
            .write_to(&mut served);
        assert_eq!(
            served,
            json!({
                "limit_resets": {
                    "juniper_tide": null,
                    "cedar_ember": {
                        "available": true,
                        "ineligible_reason": "unknown",
                        "grants": [{
                            "label": null,
                            "resets_total": null,
                            "resets_left": 1,
                            "starts_at": null,
                            "ends_at": null,
                            "clears": ["five_hour"],
                            "usable_now": false,
                        }],
                        "cooldown_until": null,
                        "weekly_resets_at": null,
                    },
                },
                "limit_resets_stale": true,
                "limit_resets_checked_at": null,
            })
        );
    }
}
