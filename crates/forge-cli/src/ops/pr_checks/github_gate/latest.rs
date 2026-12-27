use super::*;
use std::collections::HashMap;

/// Both APIs return the latest runs within each suite. Only a known Actions
/// workflow and trigger can establish that two suites represent reruns.
pub(super) fn runs(values: &[serde_json::Value]) -> Result<Vec<Row>, ForgeError> {
    let mut positions = HashMap::new();
    let mut rows: Vec<Row> = Vec::new();
    for value in values {
        let check = parse_github_rest_check_run(value, false)?;
        let app = value.pointer("/app/id").and_then(|v| v.as_i64());
        let id = value["id"].as_u64();
        let workflow = &value["check_suite"]["workflow_run"];
        let (Some(app_id), Some(workflow_id), Some(event)) = (
            app.filter(|id| *id > 0),
            workflow["workflow_id"].as_u64().filter(|id| *id > 0),
            workflow["event"].as_str().filter(|s| !s.trim().is_empty()),
        ) else {
            rows.push((check, app, false));
            continue;
        };
        let key = (check.name.clone(), app_id, workflow_id, event);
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
