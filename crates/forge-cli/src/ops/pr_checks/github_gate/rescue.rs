//! Rescue uses the same head, requirements and latest-run classifiers as merge.
//! The branch read also identifies every applicable ruleset, including inherited ones.
use super::*;
use crate::config::MergeMethod;
use serde_json::Value;
use std::collections::BTreeMap;

const AUTHORITY: &str = "rescue_authority_unverified";

fn denied() -> ForgeError {
    ForgeError::validation(
        schema_err(),
        AUTHORITY,
        "could not prove pull-request-only bypass for every applicable merge queue",
        None,
    )
}

pub(super) fn authority(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    head: &Head,
    rules: &[Value],
    method: MergeMethod,
) -> Result<(), ForgeError> {
    // A full page cannot prove there are no additional grants.
    if rules.len() >= 100 {
        return Err(denied());
    }
    let mut applicable = BTreeMap::new();
    for rule in rules {
        let id = rule["ruleset_id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(denied)?;
        let kind = rule["type"]
            .as_str()
            .filter(|kind| !kind.is_empty())
            .ok_or_else(denied)?;
        let queue = applicable.entry(id).or_insert(false);
        if kind == "merge_queue" {
            if *queue
                || !rule["parameters"]["merge_method"]
                    .as_str()
                    .is_some_and(|m| m.eq_ignore_ascii_case(method.as_str()))
            {
                return Err(denied());
            }
            *queue = true;
        }
    }
    if !applicable.values().any(|queue| *queue) {
        return Err(denied());
    }
    for (id, queue) in applicable {
        // Only the repository endpoint reports the authenticated caller's effective
        // mode. Actor lists and administrator status cannot establish this.
        let detail = api(
            runner,
            ctx,
            format!("repos/{}/rulesets/{id}?includes_parents=true", head.repo),
        )
        .map_err(|_| denied())?;
        if detail["id"] != id
            || detail["target"] != "branch"
            || detail["enforcement"] != "active"
            || detail["rules"]
                .as_array()
                .is_none_or(|rules| rules.iter().any(|r| r["type"] == "merge_queue") != queue)
        {
            return Err(denied());
        }
        match detail["current_user_can_bypass"].as_str() {
            Some("pull_requests_only") => (),
            Some("never") if !queue => (),
            _ => return Err(denied()),
        }
    }
    Ok(())
}

pub(super) fn validate_rows(
    head: &Head,
    runs: &Value,
    checks: &[Value],
    statuses: &Value,
    states: &[Value],
) -> Result<(), ForgeError> {
    if runs["total_count"].as_u64() != Some(checks.len() as u64)
        || statuses["total_count"].as_u64() != Some(states.len() as u64)
        || statuses["sha"] != head.sha
        || checks.iter().any(|row| {
            row["head_sha"] != head.sha
                || row["app"]["id"].as_u64().is_none_or(|id| id == 0)
                || row["status"].as_str().is_none_or(str::is_empty)
                || (row["conclusion"]
                    .as_str()
                    .is_some_and(|c| c.eq_ignore_ascii_case("success"))
                    && row["status"] != "completed")
        })
    {
        return Err(invalid("rescue head check rows"));
    }
    Ok(())
}

pub(crate) fn verify_rescue(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    id: u64,
    checks: MergeChecks<'_>,
    method: MergeMethod,
) -> Result<(), ForgeError> {
    let args = PrChecksArgs {
        id: id.to_string(),
        required_only: true,
        strict: false,
    };
    match collect_rows(runner, ctx, &args, None, false, Some(checks), Some(method)) {
        Ok(snapshot)
            if snapshot.required_count > 0
                && snapshot.success_count == snapshot.required_count
                && snapshot.warnings.is_empty() =>
        {
            Ok(())
        }
        Err(error) if error.kind() == AUTHORITY => Err(error),
        _ => Err(ForgeError::validation(
            schema_err(),
            "rescue_checks_required",
            "rescue requires a complete, nonempty set of successful required checks on the expected head",
            None,
        )),
    }
}
