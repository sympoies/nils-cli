//! Fail closed when a queue mutation cannot distinguish absence from missing data.
use std::time::Duration;

use crate::backend::{BackendOutput, BackendRunner};
use crate::error::ForgeError;
use crate::github_permission;
use crate::ops::merge_policy;
use crate::provider::{Provider, ProviderContext};
use serde_json::Value;

#[derive(Debug)]
pub struct QueueObservation {
    pub id: String,
    pub state: String,
    pub head_sha: String,
    pub auto_merge: bool,
    pub entry: Option<ObservedEntry>,
}

#[derive(Debug, serde::Serialize)]
pub struct ObservedEntry {
    pub id: String,
    pub position: u64,
    pub head_sha: String,
}

fn required(value: &Value) -> Option<String> {
    super::string(value).filter(|s| !s.trim().is_empty())
}

fn head(value: &Value) -> Option<String> {
    required(value).filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn parse(pull: &Value, number: u64) -> Option<QueueObservation> {
    if pull["number"].as_u64()? != number {
        return None;
    }
    let id = required(&pull["id"])?;
    let state = required(&pull["state"])?;
    if !matches!(state.as_str(), "OPEN" | "CLOSED" | "MERGED") {
        return None;
    }
    let auto_merge = match pull.get("autoMergeRequest")? {
        Value::Null => false,
        Value::Object(_) => true,
        _ => return None,
    };
    let entry = match (
        pull["isInMergeQueue"].as_bool()?,
        pull.get("mergeQueueEntry")?,
    ) {
        (false, Value::Null) => None,
        (true, entry) if entry["pullRequest"]["id"].as_str()? == id => Some(ObservedEntry {
            id: required(&entry["id"])?,
            position: entry["position"].as_u64()?,
            head_sha: head(&entry["pullRequest"]["headRefOid"])?,
        }),
        _ => return None,
    };
    Some(QueueObservation {
        id,
        state,
        head_sha: head(&pull["headRefOid"])?,
        auto_merge,
        entry,
    })
}

/// A fresh query without lifecycle fallback. Only an explicit false and null
/// establish absence. Callers compare both PR heads with their expected SHA.
pub fn observe<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    owner: &str,
    name: &str,
    pr: u64,
) -> Result<QueueObservation, ForgeError> {
    if ctx.provider != Provider::GitHub {
        return Err(super::unavailable("queue observation requires GitHub"));
    }
    let query = super::query(
        "ForgeQueueObservation",
        "id number headRefOid autoMergeRequest{enabledAt} mergeQueueEntry{id pullRequest{id}}",
        true,
    );
    let call = merge_policy::graphql_call(
        ctx,
        &query,
        &[("owner", owner), ("name", name)],
        &[("pr", pr)],
    );
    let out = runner.run_raw_with_timeout(&call, Some(Duration::from_secs(15)))?;
    let value = response(&out)?;
    parse(&value["data"]["repository"]["pullRequest"], pr)
        .ok_or_else(|| super::unavailable("incomplete or inconsistent queue observation"))
}

/// GraphQL may return partial data alongside errors, including on HTTP 200.
/// Keep provider diagnostics out of the queue receipt.
pub(crate) fn response(out: &BackendOutput) -> Result<Value, ForgeError> {
    let value: Value = serde_json::from_str(&out.stdout).unwrap_or(Value::Null);
    let errors = value.get("errors");
    if out.status_success && errors.is_none_or(|e| e.as_array().is_some_and(Vec::is_empty)) {
        return Ok(value);
    }
    let forbidden = errors.and_then(Value::as_array).is_some_and(|items| {
        !items.is_empty()
            && items.iter().all(|e| {
                e["type"] == "FORBIDDEN"
                    || e["message"]
                        .as_str()
                        .is_some_and(github_permission::is_denied)
            })
    });
    if forbidden
        || (errors.is_none()
            && (out.stderr.contains("HTTP 403") || github_permission::is_denied(&out.stderr)))
    {
        return Err(ForgeError::validation(
            "cli.forge-cli.error.v1",
            github_permission::KIND,
            "GitHub denied access to the merge queue. Use a credential with queue permission.",
            None,
        ));
    }
    Err(super::unavailable(
        "GitHub did not confirm the queue request",
    ))
}
