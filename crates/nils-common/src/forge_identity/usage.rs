//! Read-only summary of identity audit records grouped by principal, caller label, and command.
//!
//! One `authorized` record is one provider call that identity policy allowed. Any record
//! outside the known authorization, execution and metadata outcomes is a refusal. Execution
//! follow-ups describe a call already counted, so they are not counted again.
use super::{Error, Result, audit_log, state_home};
use jiff::Timestamp;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

/// Usage of one principal, caller label, and command. `None` denotes an unset or unknown value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Group {
    pub principal: Option<String>,
    pub caller_site: Option<String>,
    pub command: Option<String>,
    pub calls: u64,
    pub refused: u64,
}

/// Audited usage in the half-open window `[since, until)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub since: String,
    pub until: String,
    pub calls: u64,
    pub refused: u64,
    /// Lines that were not an audit record with a valid timestamp.
    pub unparsed_records: u64,
    pub groups: Vec<Group>,
}

/// Summarize the audit trail under the state root. A missing trail is an empty summary.
pub fn summarize(since: Timestamp, until: Timestamp) -> Result<Usage> {
    let state = state_home().ok_or(Error::new("identity_audit_unavailable"))?;
    summarize_dir(&state.join("forge-cli"), since, until)
}

type GroupKey = (Option<String>, Option<String>, Option<String>);

fn summarize_dir(dir: &Path, since: Timestamp, until: Timestamp) -> Result<Usage> {
    let mut groups: BTreeMap<GroupKey, (u64, u64)> = BTreeMap::new();
    let mut unparsed = 0;
    let names = std::iter::once(audit_log::ACTIVE_NAME.to_owned()).chain(
        (1..=audit_log::LIMITS.kept_rotated).map(|i| format!("{}.{i}", audit_log::ACTIVE_NAME)),
    );
    for name in names {
        let file = match fs::File::open(dir.join(&name)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(Error::new("identity_audit_unavailable")),
        };
        for line in BufReader::new(file).lines() {
            let line = line.map_err(|_| Error::new("identity_audit_unavailable"))?;
            let Some(record) = serde_json::from_str::<serde_json::Value>(&line)
                .ok()
                .filter(|v| v.is_object())
            else {
                unparsed += 1;
                continue;
            };
            let Some(at) = record["timestamp"]
                .as_str()
                .and_then(|t| t.parse::<Timestamp>().ok())
            else {
                unparsed += 1;
                continue;
            };
            if at < since || at >= until {
                continue;
            }
            let text = |key: &str| record[key].as_str().map(str::to_owned);
            let counts = groups
                .entry((text("principal"), text("caller_site"), text("command")))
                .or_default();
            match record["outcome"].as_str() {
                Some("authorized") => counts.0 += 1,
                Some(
                    "not_modified"
                    | "execution_succeeded"
                    | "execution_failed"
                    | "language_mismatch_bypass"
                    | "private_terms_bypass"
                    | "read_fallback"
                    | "write_queued"
                    | "write_replayed"
                    | "write_replay_skipped",
                ) => {}
                _ => counts.1 += 1,
            }
        }
    }
    let groups: Vec<Group> = groups
        .into_iter()
        .map(
            |((principal, caller_site, command), (calls, refused))| Group {
                principal,
                caller_site,
                command,
                calls,
                refused,
            },
        )
        .filter(|g| g.calls + g.refused > 0)
        .collect();
    Ok(Usage {
        since: since.to_string(),
        until: until.to_string(),
        calls: groups.iter().map(|g| g.calls).sum(),
        refused: groups.iter().map(|g| g.refused).sum(),
        unparsed_records: unparsed,
        groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn rec(ts: &str, principal: Option<&str>, site: Option<&str>, outcome: &str) -> String {
        serde_json::json!({"timestamp": ts, "principal": principal, "caller_site": site, "outcome": outcome}).to_string()
    }
    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }
    fn group(p: Option<&str>, c: Option<&str>, calls: u64, refused: u64) -> Group {
        Group {
            principal: p.map(Into::into),
            caller_site: c.map(Into::into),
            command: None,
            calls,
            refused,
        }
    }

    #[test]
    fn groups_by_principal_and_label_across_rotated_files_within_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let active = [
            rec(
                "2026-01-02T00:00:00Z",
                Some("one"),
                Some("sync"),
                "authorized",
            ),
            rec(
                "2026-01-02T00:00:01Z",
                Some("one"),
                Some("sync"),
                "execution_succeeded",
            ),
            rec(
                "2026-01-02T00:00:01Z",
                Some("one"),
                Some("sync"),
                "not_modified",
            ),
            // A fallback decision accompanies a counted call; it is neither a call nor a refusal.
            rec(
                "2026-01-02T00:00:02Z",
                Some("one"),
                Some("sync"),
                "read_fallback",
            ),
            rec(
                "2026-01-02T00:01:00Z",
                Some("one"),
                Some("sync"),
                "authorized",
            ),
            rec("2026-01-02T00:02:00Z", Some("one"), None, "authorized"),
            rec(
                "2026-01-02T00:03:00Z",
                Some("two"),
                Some("sync"),
                "authorized",
            ),
            rec(
                "2026-01-02T00:04:00Z",
                Some("one"),
                Some("sync"),
                "identity_denied",
            ),
            rec(
                "2026-01-02T00:05:00Z",
                None,
                None,
                "unasserted_noninteractive_denied",
            ),
        ];
        fs::write(
            dir.path().join("identity-audit.jsonl"),
            active.join("\n") + "\n",
        )
        .unwrap();
        let rotated = [
            rec(
                "2026-01-01T23:59:59Z",
                Some("one"),
                Some("sync"),
                "authorized",
            ), // before window
            rec(
                "2026-01-02T00:10:00Z",
                Some("one"),
                Some("sync"),
                "authorized",
            ),
            rec(
                "2026-01-02T01:00:00Z",
                Some("one"),
                Some("sync"),
                "authorized",
            ), // at `until`
            "not json".to_owned(),
            r#"{"outcome":"authorized"}"#.to_owned(),
        ];
        fs::write(
            dir.path().join("identity-audit.jsonl.1"),
            rotated.join("\n") + "\n",
        )
        .unwrap();
        // A record written before the caller label existed has no `caller_site` key.
        fs::write(
            dir.path().join("identity-audit.jsonl.2"),
            r#"{"timestamp":"2026-01-02T00:20:00Z","principal":"one","outcome":"authorized"}"#
                .to_owned()
                + "\n",
        )
        .unwrap();

        let usage = summarize_dir(
            dir.path(),
            ts("2026-01-02T00:00:00Z"),
            ts("2026-01-02T01:00:00Z"),
        )
        .unwrap();
        assert_eq!(
            usage,
            Usage {
                since: "2026-01-02T00:00:00Z".into(),
                until: "2026-01-02T01:00:00Z".into(),
                calls: 6,
                refused: 2,
                unparsed_records: 2,
                groups: vec![
                    group(None, None, 0, 1),
                    group(Some("one"), None, 2, 0),
                    group(Some("one"), Some("sync"), 3, 1),
                    group(Some("two"), Some("sync"), 1, 0),
                ],
            }
        );
    }

    #[test]
    fn missing_trail_is_an_empty_summary() {
        let dir = tempfile::tempdir().unwrap();
        let usage = summarize_dir(
            &dir.path().join("absent"),
            ts("2026-01-02T00:00:00Z"),
            ts("2026-01-03T00:00:00Z"),
        )
        .unwrap();
        assert_eq!((usage.calls, usage.refused, usage.groups.len()), (0, 0, 0));
    }

    #[test]
    fn guard_bypass_events_count_as_neither_calls_nor_refusals() {
        let dir = tempfile::tempdir().unwrap();
        let lines = [
            rec("2026-01-02T00:00:00Z", Some("one"), None, "authorized"),
            rec(
                "2026-01-02T00:00:01Z",
                Some("one"),
                None,
                "language_mismatch_bypass",
            ),
            rec(
                "2026-01-02T00:00:02Z",
                Some("one"),
                None,
                "private_terms_bypass",
            ),
        ];
        fs::write(
            dir.path().join("identity-audit.jsonl"),
            lines.join("\n") + "\n",
        )
        .unwrap();
        let usage = summarize_dir(
            dir.path(),
            ts("2026-01-02T00:00:00Z"),
            ts("2026-01-03T00:00:00Z"),
        )
        .unwrap();
        assert_eq!((usage.calls, usage.refused), (1, 0));
    }
}
