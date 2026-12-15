use nils_common::rate_limits::schema::{
    LOCAL_DATETIME_WITH_OFFSET, RateLimitSummary, RateLimitWindow, percent_i64,
    remaining_to_used_percent,
};

const WEEK_MINUTES: i64 = 7 * 24 * 60;

pub(super) fn response_window(line: &str) -> Option<RateLimitWindow> {
    // Split before trimming so an empty final reset column survives.
    let mut fields = line.split('\t').map(str::trim);
    let group = fields.next()?;
    let (label, minutes) = match fields.next()? {
        "Weekly Limit Remaining" => ("Weekly", WEEK_MINUTES),
        "Five Hour Limit Remaining" => ("5h", 300),
        _ => return None,
    };
    let percent = fields.next()?;
    let remaining = percent
        .strip_suffix('%')
        .unwrap_or(percent)
        .parse::<f64>()
        .ok()?;
    if group.is_empty() || !(0.0..=100.0).contains(&remaining) {
        return None;
    }
    let reset_at_epoch = match fields.next()? {
        "" => None,
        reset => Some(reset.parse::<jiff::Timestamp>().ok()?.as_second()),
    };
    if fields.next().is_some() {
        return None;
    }
    let remaining_percent = percent_i64(remaining);
    Some(RateLimitWindow {
        label: label.into(),
        window_minutes: Some(minutes),
        used_percent: remaining_to_used_percent(remaining_percent),
        remaining_percent,
        reset_at_epoch,
        kind: None,
        model: Some(group.into()),
        allowance_percent_of_weekly: None,
    })
}

pub(super) fn summary(windows: &[RateLimitWindow]) -> Option<RateLimitSummary> {
    // The shared summary has room for one pair. Keep both limits in the first group.
    let group = &windows.first()?.model;
    let mut scoped = windows.iter().filter(|window| &window.model == group);
    let is_weekly = |window: &&RateLimitWindow| {
        window.window_minutes == Some(WEEK_MINUTES) || window.label.eq_ignore_ascii_case("weekly")
    };
    let weekly = scoped.clone().find(is_weekly);
    let shorter = scoped.find(|window| !is_weekly(window));
    let weekly_reset_epoch = weekly.and_then(|window| window.reset_at_epoch);
    Some(RateLimitSummary {
        non_weekly_label: shorter.map(|window| window.label.clone()),
        non_weekly_remaining: shorter.map(|window| window.remaining_percent),
        non_weekly_reset_epoch: shorter.and_then(|window| window.reset_at_epoch),
        weekly_remaining: weekly.map(|window| window.remaining_percent),
        weekly_reset_epoch,
        weekly_reset_local: weekly_reset_epoch.and_then(|epoch| {
            let timestamp = jiff::Timestamp::from_second(epoch).ok()?;
            let local = timestamp.to_zoned_datetime(jiff::tz::TimeZone::system());
            Some(local.strftime(LOCAL_DATETIME_WITH_OFFSET).to_string())
        }),
    })
}
