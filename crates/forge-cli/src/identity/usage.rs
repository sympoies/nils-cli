//! `identity usage`: read-only audited usage grouped by principal, caller label, and command.
use crate::cli::{BINARY, IdentityUsageArgs};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use jiff::{SignedDuration, Timestamp};
use nils_common::cli_contract::{OutputFormat, schema_version_for};
use nils_common::forge_identity::usage;

const UNSET: &str = "(unset)";

pub(super) fn run(args: IdentityUsageArgs, format: OutputFormat) -> Result<i32, ForgeError> {
    let now = Timestamp::now();
    let since = window_bound(&args.since, now)?;
    let until = match &args.until {
        Some(when) => window_bound(when, now)?,
        None => now,
    };
    if since >= until {
        return Err(invalid("--since must be earlier than --until"));
    }
    let summary = usage::summarize(since, until).map_err(|e| {
        ForgeError::validation(
            schema_version_for(BINARY, "identity.usage", 1),
            e.code,
            e.to_string(),
            None,
        )
    })?;
    Ok(emit_success(
        schema_version_for(BINARY, "identity.usage", 1),
        summary,
        format,
        |u| {
            println!("window {} .. {}", u.since, u.until);
            println!("principal\tcaller_site\tcommand\tcalls\trefused");
            for g in &u.groups {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    g.principal.as_deref().unwrap_or(UNSET),
                    g.caller_site.as_deref().unwrap_or(UNSET),
                    g.command.as_deref().unwrap_or("(unknown)"),
                    g.calls,
                    g.refused
                );
            }
            println!("total\t\t\t{}\t{}", u.calls, u.refused);
            if u.unparsed_records > 0 {
                println!("unparsed records: {}", u.unparsed_records);
            }
        },
    ))
}

fn invalid(message: &str) -> ForgeError {
    ForgeError::validation(
        schema_version_for(BINARY, "identity.usage", 1),
        "usage_window_invalid",
        message,
        None,
    )
}

/// An RFC 3339 timestamp, or an age (`30m`, `24h`, `7d`) counted back from `now`.
fn window_bound(when: &str, now: Timestamp) -> Result<Timestamp, ForgeError> {
    if let Ok(at) = when.parse::<Timestamp>() {
        return Ok(at);
    }
    let age = when
        .char_indices()
        .last()
        .and_then(|(i, unit)| {
            let n: i64 = when[..i].parse().ok().filter(|n| *n > 0)?;
            let seconds = match unit {
                'm' => 60,
                'h' => 3600,
                'd' => 86400,
                _ => return None,
            };
            n.checked_mul(seconds)
        })
        .ok_or_else(|| {
            invalid("window bound must be an RFC 3339 timestamp or an age like 30m, 24h, 7d")
        })?;
    now.checked_sub(SignedDuration::from_secs(age))
        .map_err(|_| invalid("window bound is out of range"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn bounds_accept_timestamps_and_ages_only() {
        let now: Timestamp = "2026-01-10T00:00:00Z".parse().unwrap();
        for (input, expected) in [
            ("2026-01-09T12:00:00Z", "2026-01-09T12:00:00Z"),
            ("30m", "2026-01-09T23:30:00Z"),
            ("24h", "2026-01-09T00:00:00Z"),
            ("7d", "2026-01-03T00:00:00Z"),
        ] {
            assert_eq!(window_bound(input, now).unwrap().to_string(), expected);
        }
        for bad in [
            "",
            "h",
            "0h",
            "-1h",
            "1w",
            "1.5h",
            "yesterday",
            "9999999999999999d",
        ] {
            assert!(window_bound(bad, now).is_err(), "{bad}");
        }
    }
}
