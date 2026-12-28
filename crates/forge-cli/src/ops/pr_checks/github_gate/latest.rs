use super::*;
use std::collections::HashMap;

/// Check name, app, workflow and event of an Actions check run.
type Key<'a> = (&'a str, i64, u64, &'a str);

/// The key and suite of a run, or `None` when any part is unknown.
fn identity(value: &serde_json::Value) -> Option<(Key<'_>, u64)> {
    let suite = &value["check_suite"];
    let workflow = &suite["workflow_run"];
    let key = (
        value["name"].as_str()?,
        value["app"]["id"].as_i64().filter(|id| *id > 0)?,
        workflow["workflow_id"].as_u64().filter(|id| *id > 0)?,
        workflow["event"]
            .as_str()
            .filter(|s| !s.trim().is_empty())?,
    );
    Some((key, suite["id"].as_u64()?))
}

/// Both APIs return the latest runs within each suite, so two rows of one
/// suite are different jobs even when they share a name. Rows of different
/// suites are reruns of one job only when their key is known and names a
/// single job in every suite. All other rows stay separate.
pub(super) fn runs(values: &[serde_json::Value]) -> Result<Vec<Row>, ForgeError> {
    let mut suites = HashSet::new();
    let mut shared = HashSet::new();
    for (key, suite) in values.iter().filter_map(identity) {
        if !suites.insert((key, suite)) {
            shared.insert(key);
        }
    }
    let mut positions = HashMap::new();
    let mut rows: Vec<Row> = Vec::new();
    for value in values {
        let check = parse_github_rest_check_run(value, false)?;
        let app = value.pointer("/app/id").and_then(|v| v.as_i64());
        let id = value["id"].as_u64();
        let Some((key, _)) = identity(value).filter(|(key, _)| !shared.contains(key)) else {
            rows.push((check, app, false));
            continue;
        };
        if let Some((index, previous_id)) = positions.get_mut(&key) {
            let previous: &mut Row = &mut rows[*index];
            // Queued runs may have no start time. The check run database
            // ID orders those runs and breaks ties within a second.
            let started = |c: &CheckItem| c.started_at.as_deref()?.parse::<jiff::Timestamp>().ok();
            let order = started(&check)
                .zip(started(&previous.0))
                .map(|(a, b)| a.cmp(&b))
                .filter(|o| !o.is_eq())
                .or_else(|| id.zip(*previous_id).map(|(a, b)| a.cmp(&b)))
                .ok_or_else(|| invalid("check run order"))?;
            if order.is_gt() {
                previous.0 = check;
                *previous_id = id;
            }
        } else {
            positions.insert(key, (rows.len(), id));
            rows.push((check, app, false));
        }
    }
    Ok(rows)
}
