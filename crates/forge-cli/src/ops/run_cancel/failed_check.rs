//! Proof for cancelling a live merge group. Only the provider can establish
//! which checks are required and which attempt produced a particular check.
use super::*;
use crate::ops::{merge_policy::graphql_call, run_rerun};
use std::collections::HashSet;

const QUEUE_AND_PROTECTION: &str = "query ForgeCancelLive($owner:String!,$name:String!,$base:String!,$ref:String!){
  repository(owner:$owner,name:$name){
    mergeQueue(branch:$base){entries(first:100){totalCount pageInfo{hasNextPage} nodes{id pullRequest{number} headCommit{oid}}}}
    ref(qualifiedName:$ref){branchProtectionRule{requiresStatusChecks requiredStatusChecks{context app{databaseId}}}}
  }
}";

#[derive(PartialEq)]
pub(super) struct Proof {
    pub entry: merge_group::Entry,
    pub name: String,
    app: u64,
    check_id: u64,
    job_id: u64,
}

fn unproven() -> ForgeError {
    invalid(
        OP,
        "required_failure_unproven",
        "cannot verify a completed required failure from this run attempt on the group commit",
    )
}

fn changed() -> ForgeError {
    invalid(
        OP,
        "run_attempt_changed",
        "cannot confirm the same active merge-group run and attempt",
    )
}

pub(super) fn verify(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    repo: &str,
    base: &str,
    path: &str,
    run: &Run,
) -> Result<Proof, ForgeError> {
    let active = |r: &Run| {
        matches!(r.status.as_str(), "queued" | "in_progress")
            && r.conclusion.is_none()
            && r.head_repository
                .as_ref()
                .is_some_and(|head| head.full_name.eq_ignore_ascii_case(repo))
    };
    let attempt = run
        .run_attempt
        .filter(|a| *a > 0 && active(run))
        .ok_or_else(changed)?;
    let (owner, name) = repo.split_once('/').ok_or_else(unproven)?;
    let queue = graphql_call(
        ctx,
        QUEUE_AND_PROTECTION,
        &[
            ("owner", owner),
            ("name", name),
            ("base", base),
            ("ref", &format!("refs/heads/{base}")),
        ],
        &[],
    );
    let encoded = url::form_urlencoded::byte_serialize(base.as_bytes()).collect::<String>();
    let snapshot = || {
        let rules = pages(
            runner,
            ctx,
            &format!("repos/{repo}/rules/branches/{encoded}?per_page=100"),
        )?;
        let jobs = pages(
            runner,
            ctx,
            &format!("{path}/attempts/{attempt}/jobs?per_page=100"),
        )?;
        let output = runner.run_with_timeout(&queue, Some(READ_TIMEOUT))?;
        let value: Value = serde_json::from_str(&output.stdout).map_err(|_| unproven())?;
        let entry = merge_group::inspect(&value, run, true)?.ok_or_else(merge_group::not_unique)?;
        let required = requirements(&rules, &value["data"]["repository"]["ref"])?;
        let checks = pages(
            runner,
            ctx,
            &format!(
                "repos/{repo}/commits/{}/check-runs?filter=latest&per_page=100",
                run.head_sha
            ),
        )?;
        match_failure(
            run,
            entry,
            &required,
            rows(&jobs, "jobs", run)?,
            rows(&checks, "check_runs", run)?,
        )
    };
    let proof = snapshot()?;
    if proof != snapshot()? {
        return Err(invalid(
            OP,
            "merge_group_changed",
            "queue entry or required failure changed before cancellation",
        ));
    }
    // A rerun may keep the same run id, branch and commit.
    let latest: Run = run_rerun::read(runner, ctx, path, READ_TIMEOUT, OP)?;
    if !active(&latest)
        || latest.id != run.id
        || latest.event != run.event
        || latest.head_branch != run.head_branch
        || !latest.head_sha.eq_ignore_ascii_case(&run.head_sha)
        || latest.run_attempt != Some(attempt)
    {
        return Err(changed());
    }
    Ok(proof)
}

fn pages(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    path: &str,
) -> Result<Vec<Value>, ForgeError> {
    let mut call = run_rerun::call(ctx, path, false);
    call.argv.extend(["--paginate".into(), "--slurp".into()]);
    let output = runner.run_with_timeout(&call, Some(READ_TIMEOUT))?;
    serde_json::from_str::<Vec<Value>>(&output.stdout)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(unproven)
}

fn positive(value: &Value) -> Result<u64, ForgeError> {
    value.as_u64().filter(|id| *id > 0).ok_or_else(unproven)
}

fn field<'a>(row: &'a Value, field: &str) -> Result<&'a str, ForgeError> {
    row[field]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(unproven)
}

struct Requirement {
    context: String,
    app: Option<u64>,
}

fn requirements(rules: &[Value], branch: &Value) -> Result<Vec<Requirement>, ForgeError> {
    let mut required = Vec::new();
    let protection = branch.get("branchProtectionRule").ok_or_else(unproven)?;
    if !protection.is_null()
        && protection["requiresStatusChecks"]
            .as_bool()
            .ok_or_else(unproven)?
    {
        for row in protection["requiredStatusChecks"]
            .as_array()
            .ok_or_else(unproven)?
        {
            let app = match row.get("app").ok_or_else(unproven)? {
                Value::Null => None,
                app => Some(positive(&app["databaseId"])?),
            };
            required.push(Requirement {
                context: field(row, "context")?.to_owned(),
                app,
            });
        }
    }
    for page in rules {
        for rule in page.as_array().ok_or_else(unproven)? {
            if field(rule, "type")? != "required_status_checks" {
                continue;
            }
            for row in rule["parameters"]["required_status_checks"]
                .as_array()
                .ok_or_else(unproven)?
            {
                let app = match row.get("integration_id") {
                    None | Some(Value::Null) => None,
                    Some(id) => Some(positive(id)?),
                };
                required.push(Requirement {
                    context: field(row, "context")?.to_owned(),
                    app,
                });
            }
        }
    }
    Ok(required)
}

// Page counts alone cannot detect an overlapping page that displaced a row.
fn rows<'a>(pages: &'a [Value], key: &str, run: &Run) -> Result<Vec<&'a Value>, ForgeError> {
    let mut rows = Vec::new();
    let mut ids = HashSet::new();
    for page in pages {
        for row in page[key].as_array().ok_or_else(unproven)? {
            field(row, "name")?;
            field(row, "status")?;
            if !ids.insert(positive(&row["id"])?)
                || !field(row, "head_sha")?.eq_ignore_ascii_case(&run.head_sha)
                || !row
                    .get("conclusion")
                    .is_some_and(|v| v.is_null() || v.is_string())
            {
                return Err(unproven());
            }
            rows.push(row);
        }
    }
    if pages
        .iter()
        .any(|page| page["total_count"].as_u64() != Some(rows.len() as u64))
    {
        return Err(unproven());
    }
    Ok(rows)
}

fn match_failure(
    run: &Run,
    entry: merge_group::Entry,
    required: &[Requirement],
    jobs: Vec<&Value>,
    checks: Vec<&Value>,
) -> Result<Proof, ForgeError> {
    for job in &jobs {
        if job["run_id"] != run.id || job["run_attempt"].as_u64() != run.run_attempt {
            return Err(unproven());
        }
        field(job, "check_run_url")?;
    }
    for check in &checks {
        let id = positive(&check["id"])?;
        if !field(check, "url")?.ends_with(&format!("/check-runs/{id}")) {
            return Err(unproven());
        }
        positive(&check["app"]["id"])?;
    }
    let failed = |row: &Value| row["status"] == "completed" && row["conclusion"] == "failure";
    for check in &checks {
        let context = field(check, "name")?;
        let app = positive(&check["app"]["id"])?;
        if !failed(check)
            || !required
                .iter()
                .any(|r| r.context == context && r.app.is_none_or(|id| id == app))
        {
            continue;
        }
        // A competing result or retry under this context makes the failure ambiguous.
        if checks.iter().filter(|row| row["name"] == context).count() != 1 {
            continue;
        }
        let mut matches = jobs.iter().filter(|row| row["name"] == context);
        if let Some(job) = matches.next()
            && matches.next().is_none()
            && job["check_run_url"] == check["url"]
            && failed(job)
        {
            return Ok(Proof {
                entry,
                name: context.to_owned(),
                app,
                check_id: positive(&check["id"])?,
                job_id: positive(&job["id"])?,
            });
        }
    }
    Err(unproven())
}
