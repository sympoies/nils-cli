//! Parse agy usage for both account diagnostics and launch admission.
use super::schema::{RateLimitWindow, percent_i64, remaining_to_used_percent};
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::Duration;

/// The limit for all usage reads of one command. A read asks the provider over
/// the network, which takes longer on a busy host. Callers such as
/// `agent-session` stop waiting for the command after 30 seconds.
pub const USAGE_DEADLINE: Duration = Duration::from_secs(20);

const WEEK_MINUTES: i64 = 7 * 24 * 60;
const FIVE_HOUR_MINUTES: i64 = 5 * 60;

/// Recognized windows and the count of unrecognized rows.
pub fn windows(raw: &Value) -> (Vec<RateLimitWindow>, u64) {
    let mut windows = Vec::new();
    let mut unknown = 0_u64;
    // The agy 1.5.22 fixtures supply both percentages in structured windows.
    if let Some(items) = raw
        .get("windows")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        for item in items {
            let (Some(label), Some(used), Some(remaining)) = (
                item.get("label").and_then(Value::as_str),
                item.get("used_percent")
                    .and_then(Value::as_f64)
                    .filter(|x| (0.0..=100.0).contains(x)),
                item.get("remaining_percent")
                    .and_then(Value::as_f64)
                    .filter(|x| (0.0..=100.0).contains(x)),
            ) else {
                unknown += 1;
                continue;
            };
            let reset = item
                .get("reset_at")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<jiff::Timestamp>().ok())
                .map(|t| t.as_second())
                .or_else(|| item.get("reset_at_epoch").and_then(Value::as_i64));
            windows.push(RateLimitWindow {
                label: label.into(),
                window_minutes: item.get("window_minutes").and_then(Value::as_i64),
                used_percent: percent_i64(used),
                remaining_percent: percent_i64(remaining),
                reset_at_epoch: reset,
                kind: None,
                model: None,
                allowance_percent_of_weekly: None,
            });
        }
    } else if let Some(response) = raw["response"].as_str() {
        let mut exhausted_weeks = BTreeSet::new();
        let mut disabled = Vec::new();
        for line in response.lines().filter(|line| !line.trim().is_empty()) {
            match response_window(line, &mut exhausted_weeks) {
                Some(ResponseWindow::Measured(window)) => windows.push(window),
                Some(ResponseWindow::Disabled(group)) => disabled.push(group),
                None => unknown += 1,
            }
        }
        // Rows can arrive in either order. A marker supplies no percentage.
        for group in disabled {
            if !exhausted_weeks.contains(group) {
                unknown += 1;
            }
        }
    }
    (windows, unknown)
}

enum ResponseWindow<'a> {
    Measured(RateLimitWindow),
    Disabled(&'a str),
}

fn response_window<'a>(
    line: &'a str,
    exhausted_weeks: &mut BTreeSet<&'a str>,
) -> Option<ResponseWindow<'a>> {
    // Split before trimming so an empty final reset column survives.
    let mut fields = line.split('\t').map(str::trim);
    let group = fields.next()?;
    let (label, minutes) = match fields.next()? {
        "Weekly Limit Remaining" => ("Weekly", WEEK_MINUTES),
        "Five Hour Limit Remaining" => ("5h", FIVE_HOUR_MINUTES),
        _ => return None,
    };
    let percent = fields.next()?;
    if group.is_empty() {
        return None;
    }
    let reset_at_epoch = match fields.next()? {
        "" => None,
        reset => Some(reset.parse::<jiff::Timestamp>().ok()?.as_second()),
    };
    if fields.next().is_some() {
        return None;
    }
    if minutes == FIVE_HOUR_MINUTES && percent == "disabled" {
        return Some(ResponseWindow::Disabled(group));
    }
    let remaining = percent
        .strip_suffix('%')
        .unwrap_or(percent)
        .parse::<f64>()
        .ok()?;
    if !(0.0..=100.0).contains(&remaining) {
        return None;
    }
    // A positive fraction can round to 0 in the display.
    if minutes == WEEK_MINUTES && remaining == 0.0 {
        exhausted_weeks.insert(group);
    }
    let remaining_percent = percent_i64(remaining);
    let window = RateLimitWindow {
        label: label.into(),
        window_minutes: Some(minutes),
        used_percent: remaining_to_used_percent(remaining_percent),
        remaining_percent,
        reset_at_epoch,
        kind: None,
        model: Some(group.into()),
        allowance_percent_of_weekly: None,
    };
    Some(ResponseWindow::Measured(window))
}
