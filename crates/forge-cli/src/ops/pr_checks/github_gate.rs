//! GitHub gate snapshots use exact-head REST rows and the configured required
//! set, rather than inferring completeness from already registered rollups.
use super::*;
mod latest;
mod rescue;
pub(crate) use rescue::verify_rescue;
mod poll_query;

#[derive(PartialEq, Eq)]
struct Head {
    sha: String,
    base: String,
    repo: String,
    number: u64,
}

/// The exact-head rows of one read, in the shape of the REST rows.
struct HeadRows {
    head: Head,
    runs: Vec<serde_json::Value>,
    statuses: Vec<serde_json::Value>,
    /// A connection held more rows than the read returned.
    truncated: bool,
}
#[derive(Clone, PartialEq, Eq)]
struct Requirement {
    name: String,
    app: Option<i64>,
}

fn read_head<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    id: &str,
) -> Result<Head, ForgeError> {
    let mut argv = vec![
        "pr".into(),
        "view".into(),
        id.into(),
        "--json".into(),
        "headRefOid,baseRefName,url".into(),
    ];
    ctx.push_repo_override(&mut argv);
    let value = runner.run(&BackendCall::new(BackendProgram::Gh, argv))?;
    let value: serde_json::Value =
        serde_json::from_str(&value.stdout).map_err(|_| invalid("PR head metadata"))?;
    parse_head(ctx, &value)
}

/// Validate head metadata (`headRefOid`, `baseRefName`, `url`) and bind it to
/// the expected provider authority and repository.
fn parse_head(ctx: &ProviderContext, value: &serde_json::Value) -> Result<Head, ForgeError> {
    let sha = json_string(value, &["headRefOid"]).ok_or_else(|| invalid("PR head SHA"))?;
    let base = json_string(value, &["baseRefName"]).ok_or_else(|| invalid("PR base branch"))?;
    let pr_url = json_string(value, &["url"]).ok_or_else(|| invalid("PR repository URL"))?;
    let url = url::Url::parse(&pr_url).map_err(|_| invalid("PR repository URL"))?;
    let host = url
        .host_str()
        .ok_or_else(|| invalid("PR repository authority"))?;
    let authority = url
        .port()
        .map_or_else(|| host.to_string(), |port| format!("{host}:{port}"));
    if !matches!(url.scheme(), "https" | "http")
        || !crate::provider::authorities_equal(Provider::GitHub, &authority, &ctx.host)
    {
        return Err(invalid("PR repository authority"));
    }
    let parts: Vec<_> = url
        .path_segments()
        .ok_or_else(|| invalid("PR repository URL"))?
        .collect();
    if parts.len() != 4 || parts[2] != "pull" || parts[0].is_empty() || parts[1].is_empty() {
        return Err(invalid("PR head metadata"));
    }
    let number: u64 = parts[3].parse().map_err(|_| invalid("PR head metadata"))?;
    let repo = format!("{}/{}", parts[0], parts[1]);
    if ctx
        .repo
        .as_deref()
        .is_some_and(|expected| !expected.eq_ignore_ascii_case(&repo))
    {
        return Err(invalid("PR repository binding"));
    }
    Ok(Head {
        sha,
        base,
        repo,
        number,
    })
}
fn invalid(surface: &str) -> ForgeError {
    ForgeError::validation(
        schema_err(),
        "checks_snapshot_incomplete",
        format!("cannot establish complete {surface} for the current head"),
        None,
    )
}
fn api<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    endpoint: String,
) -> Result<serde_json::Value, ForgeError> {
    let mut argv = vec!["api".into(), endpoint.into()];
    ctx.push_github_api_hostname(&mut argv);
    let output = runner.run(&BackendCall::new(BackendProgram::Gh, argv))?;
    serde_json::from_str(&output.stdout).map_err(|_| invalid("GitHub checks response"))
}
fn requirement(value: &serde_json::Value, app_key: &str) -> Result<Requirement, ForgeError> {
    let name = value
        .get("context")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("required check configuration"))?;
    let app = match value.get(app_key) {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => Some(
            v.as_i64()
                .ok_or_else(|| invalid("required check application"))?,
        ),
    }
    .filter(|id| *id > 0);
    Ok(Requirement {
        name: name.into(),
        app,
    })
}

fn requirements<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    head: &Head,
    rescue: Option<crate::config::MergeMethod>,
) -> Result<Vec<Requirement>, ForgeError> {
    let (owner, name) = head
        .repo
        .split_once('/')
        .ok_or_else(|| invalid("repository"))?;
    // This metadata read works without the administration permission required
    // by the REST branch-protection endpoint.
    let query = "query ForgeCheckRequirements($owner:String!,$name:String!,$ref:String!){repository(owner:$owner,name:$name){ref(qualifiedName:$ref){branchProtectionRule{requiredStatusChecks{context app{databaseId}}}}}}";
    let mut argv: Vec<OsString> = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={query}").into(),
    ];
    for (key, value) in [
        ("owner", owner),
        ("name", name),
        ("ref", &format!("refs/heads/{}", head.base)),
    ] {
        argv.extend(["-f".into(), format!("{key}={value}").into()]);
    }
    ctx.push_github_api_hostname(&mut argv);
    let output = runner
        .run(&BackendCall::new(BackendProgram::Gh, argv))
        .map_err(|error| crate::github_permission::typed(error, "branch protection"))?;
    let value: serde_json::Value =
        serde_json::from_str(&output.stdout).map_err(|_| invalid("branch protection"))?;
    if value
        .get("errors")
        .is_some_and(|v| !v.as_array().is_some_and(|a| a.is_empty()))
    {
        return Err(invalid("branch protection"));
    }
    let branch = value
        .pointer("/data/repository/ref")
        .filter(|v| v.is_object())
        .ok_or_else(|| invalid("base branch protection"))?;
    let protection = branch
        .get("branchProtectionRule")
        .ok_or_else(|| invalid("base branch protection"))?;
    let mut required = Vec::new();
    if !protection.is_null() {
        let rows = protection
            .get("requiredStatusChecks")
            .and_then(|v| v.as_array())
            .ok_or_else(|| invalid("required check configuration"))?;
        for row in rows {
            if rescue.is_some()
                && row.get("app").is_none_or(|app| {
                    !app.is_null() && app["databaseId"].as_i64().is_none_or(|id| id <= 0)
                })
            {
                return Err(invalid("required check application"));
            }
            let mut item = requirement(row, "app_id")?;
            item.app = row
                .pointer("/app/databaseId")
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_i64()
                        .ok_or_else(|| invalid("required check application"))
                })
                .transpose()?;
            required.push(item);
        }
    }
    let base = url::form_urlencoded::byte_serialize(head.base.as_bytes()).collect::<String>();
    let rules = match api(
        runner,
        ctx,
        format!("repos/{}/rules/branches/{base}?per_page=100", head.repo),
    ) {
        Ok(rules) => rules,
        Err(error) if rescue.is_none() && is_free_plan_rules_limitation(&error) => {
            eprintln!(
                "note: GitHub repository rules are unavailable for this repository plan; using GraphQL branch protection requirements"
            );
            return Ok(required);
        }
        Err(error) => return Err(crate::github_permission::typed(error, "branch rules")),
    };
    let rules = rules
        .as_array()
        .ok_or_else(|| invalid("base branch rules"))?;
    if let Some(method) = rescue {
        rescue::authority(runner, ctx, head, rules, method)?;
    }
    // A full page cannot establish that there are no additional requirements.
    if rules.len() >= 100 {
        return Err(invalid("base branch rules pagination"));
    }
    for rule in rules {
        if rule.get("type").and_then(|v| v.as_str()) == Some("workflows") {
            // A workflow path is not a check context. Treating its absence as
            // an empty required set would admit an unrelated optional check.
            return Err(invalid("ruleset required workflows"));
        }
        if rule.get("type").and_then(|v| v.as_str()) == Some("required_status_checks") {
            let rows = rule
                .pointer("/parameters/required_status_checks")
                .and_then(|v| v.as_array())
                .ok_or_else(|| invalid("ruleset required checks"))?;
            for row in rows {
                let item = requirement(row, "integration_id")?;
                if !required.contains(&item) {
                    required.push(item);
                }
            }
        }
    }
    Ok(required)
}

fn is_free_plan_rules_limitation(error: &ForgeError) -> bool {
    error.kind() == "backend_error"
        && error.detail().is_some_and(|detail| {
            detail.contains("(HTTP 403)")
                && detail.contains(
                    "Upgrade to GitHub Pro or make this repository public to enable this feature.",
                )
        })
}

/// Required-check set remembered across the polls of one wait. The branch
/// protection and ruleset reads cost two provider calls and only change when
/// someone edits repository settings, so a waiting poll reads them from the
/// last complete read of the same (repository, base branch). A verdict is
/// never computed from this memo: callers take it from a complete read
/// ([`snapshot_remembering`]), which refreshes the memo, and a polling read
/// refreshes it itself whenever a required check is still missing.
#[derive(Default)]
pub(crate) struct RequirementsMemo {
    required: std::cell::RefCell<Option<(String, String, Vec<Requirement>)>>,
    /// Repository and number of the pull request the last complete read
    /// resolved, so a polling read can address it with a single query.
    target: std::cell::RefCell<Option<(String, u64)>>,
}

impl RequirementsMemo {
    fn remember(&self, head: &Head, rows: &[Requirement]) {
        *self.required.borrow_mut() = Some((head.repo.clone(), head.base.clone(), rows.to_vec()));
    }

    fn recall(&self, head: &Head) -> Option<Vec<Requirement>> {
        let memo = self.required.borrow();
        let (repo, base, rows) = memo.as_ref()?;
        (*repo == head.repo && *base == head.base).then(|| rows.clone())
    }

    fn remember_target(&self, head: &Head) {
        *self.target.borrow_mut() = Some((head.repo.clone(), head.number));
    }

    fn target(&self) -> Option<(String, u64)> {
        self.target.borrow().clone()
    }
}

/// Complete exact-head snapshot: fresh requirements, queued-run lookup and a
/// trailing head re-read. This is what every verdict is computed from.
pub(crate) fn snapshot<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    args: &PrChecksArgs,
) -> Result<PrChecksPayload, ForgeError> {
    collect(runner, ctx, args, None, false)
}

/// [`snapshot`] that also stores the required set it read in `memo`, for the
/// cheaper reads that follow.
pub(crate) fn snapshot_remembering<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    args: &PrChecksArgs,
    memo: &RequirementsMemo,
) -> Result<PrChecksPayload, ForgeError> {
    collect(runner, ctx, args, Some(memo), false)
}

/// Cheaper snapshot for a poll that has not reached a verdict yet. It reads the
/// same exact-head rows but takes the required set from `memo` (reading it only
/// when the memo holds another base branch), looks up queued workflow runs only
/// while no check row exists, and skips the trailing head re-read. Its result
/// must only steer the wait; a terminal result is re-collected with
/// [`snapshot_remembering`] before it is admitted.
pub(crate) fn snapshot_polling<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    args: &PrChecksArgs,
    memo: &RequirementsMemo,
) -> Result<PrChecksPayload, ForgeError> {
    collect(runner, ctx, args, Some(memo), true)
}

type Row = (CheckItem, Option<i64>, bool);

/// Mark the rows the configured set requires and return a pending row for each
/// requirement that no row satisfies.
fn apply_requirements(rows: &mut [Row], required: &[Requirement]) -> Vec<CheckItem> {
    let mut missing_checks = Vec::new();
    for requirement in required {
        let mut found = false;
        for (check, app, is_status) in rows.iter_mut() {
            if check.name == requirement.name {
                let matches_app = requirement.app.is_none_or(|id| *app == Some(id));
                // A same-name commit status must pass too, but cannot replace
                // the check run from the configured App.
                check.required |= matches_app || *is_status;
                found |= matches_app;
            }
        }
        if !found {
            missing_checks.push(pending(&requirement.name));
        }
    }
    missing_checks
}

fn collect<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    args: &PrChecksArgs,
    memo: Option<&RequirementsMemo>,
    polling: bool,
) -> Result<PrChecksPayload, ForgeError> {
    collect_rows(runner, ctx, args, memo, polling, None, None)
        .map_err(|error| crate::github_permission::typed(error, "GitHub check data"))
}

/// The REST read: head metadata, then the check runs and statuses of that SHA.
fn rest_rows<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    id: &str,
    strict: bool,
) -> Result<HeadRows, ForgeError> {
    let head = read_head(runner, ctx, id)?;
    let runs = api(
        runner,
        ctx,
        format!(
            "repos/{}/commits/{}/check-runs?per_page=100",
            head.repo, head.sha
        ),
    )
    .map_err(|error| crate::github_permission::typed(error, "check runs"))?;
    let statuses = api(
        runner,
        ctx,
        format!(
            "repos/{}/commits/{}/status?per_page=100",
            head.repo, head.sha
        ),
    )
    .map_err(|error| crate::github_permission::typed(error, "commit statuses"))?;
    let runs_rows = runs
        .get("check_runs")
        .and_then(|v| v.as_array())
        .ok_or_else(|| invalid("head check runs"))?;
    let status_rows = statuses
        .get("statuses")
        .and_then(|v| v.as_array())
        .ok_or_else(|| invalid("head statuses"))?;
    if strict {
        rescue::validate_rows(&head, &runs, runs_rows, &statuses, status_rows)?;
    }
    let truncated = json_total_count_exceeds_len(&runs, runs_rows.len())
        || json_total_count_exceeds_len(&statuses, status_rows.len());
    Ok(HeadRows {
        head,
        runs: runs_rows.clone(),
        statuses: status_rows.clone(),
        truncated,
    })
}

/// A merge must evaluate base policy against the same head it will submit.
pub(crate) struct MergeChecks<'a> {
    pub names: &'a [String],
    pub sha: Option<&'a str>,
    pub base: &'a str,
}

pub(crate) fn snapshot_for_merge<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    args: &PrChecksArgs,
    checks: MergeChecks<'_>,
) -> Result<PrChecksPayload, ForgeError> {
    collect_rows(runner, ctx, args, None, false, Some(checks), None)
        .map_err(|error| crate::github_permission::typed(error, "GitHub check data"))
}

fn collect_rows<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    args: &PrChecksArgs,
    memo: Option<&RequirementsMemo>,
    polling: bool,
    merge: Option<MergeChecks<'_>>,
    rescue: Option<crate::config::MergeMethod>,
) -> Result<PrChecksPayload, ForgeError> {
    let target = memo.filter(|_| polling).and_then(RequirementsMemo::target);
    let HeadRows {
        head,
        runs: mut runs_rows,
        statuses: status_rows,
        truncated,
    } = match target {
        // A waiting poll reads the head metadata and both row sets at once.
        Some((repo, number)) => poll_query::read(runner, ctx, &repo, number)?,
        None => rest_rows(runner, ctx, &args.id, rescue.is_some())?,
    };
    if let Some(memo) = memo {
        memo.remember_target(&head);
    }
    let recalled = memo.filter(|_| polling).and_then(|memo| memo.recall(&head));
    let from_memo = recalled.is_some();
    let mut required = match recalled {
        Some(required) => required,
        None => {
            let required = requirements(runner, ctx, &head, rescue)?;
            if let Some(memo) = memo {
                memo.remember(&head, &required);
            }
            required
        }
    };
    if rescue.is_some() && (required.is_empty() || head.number.to_string() != args.id) {
        return Err(invalid("rescue required checks"));
    }
    if let Some(policy) = merge {
        if policy.sha != Some(head.sha.as_str()) || policy.base != head.base {
            return Err(invalid("merge head and base"));
        }
        for name in policy.names {
            let item = Requirement {
                name: name.clone(),
                app: None,
            };
            if !required.contains(&item) {
                required.push(item);
            }
        }
    }
    let mut warnings = Vec::new();
    let mut queued = Vec::new();
    // The single-query poll already includes workflow identity. A complete
    // read joins the Actions runs used for queued jobs to the REST suites.
    if !polling || (runs_rows.is_empty() && status_rows.is_empty()) {
        match optional_read(
            workflow_runs(runner, ctx, &head, &mut runs_rows),
            "workflow runs",
        )? {
            Some(rows) => queued = rows,
            None => warnings.push("github_workflow_runs_unavailable".to_string()),
        }
    }
    let mut rows = latest::runs(&runs_rows)?;
    for row in &status_rows {
        rows.push((parse_github_rest_status(row, false)?, None, true));
    }
    let pristine = from_memo.then(|| rows.clone());
    let mut missing_checks = apply_requirements(&mut rows, &required);
    if let Some(pristine) = pristine
        && !missing_checks.is_empty()
    {
        // A check that is still missing may have been dropped from the required
        // set since the memo was filled. Refresh it now, so the wait cannot be
        // held pending by a requirement that no longer exists.
        let fresh = requirements(runner, ctx, &head, rescue)?;
        if let Some(memo) = memo {
            memo.remember(&head, &fresh);
        }
        rows = pristine;
        missing_checks = apply_requirements(&mut rows, &fresh);
    }
    let mut checks: Vec<_> = rows.into_iter().map(|(check, _, _)| check).collect();
    checks.extend(missing_checks);
    checks.extend(queued);
    if truncated {
        checks.push(pending("github-checks-pagination-truncated"));
    }
    // Never return green for a snapshot collected while the PR changed head
    // or target branch. The waiter retries; the merge gate refuses it.
    if !polling && read_head(runner, ctx, &args.id)? != head {
        checks.clear();
        checks.push(pending("github-pr-head-changed"));
    }
    let mut payload = aggregate(ctx, checks, args.required_only, None);
    payload.warnings = warnings;
    Ok(payload)
}

// These lookups are best effort except for explicit integration refusals.
// Do not expose provider text previously suppressed by the warning.
fn optional_read<T>(result: Result<T, ForgeError>, field: &str) -> Result<Option<T>, ForgeError> {
    match result.map_err(|error| crate::github_permission::typed(error, field)) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == crate::github_permission::KIND => Err(error),
        Err(_) => Ok(None),
    }
}

/// Look for queued runs when the one-shot rollup came back empty.
pub(super) fn queued_runs_for_empty_snapshot<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    id: &str,
) -> Result<Option<Vec<CheckItem>>, ForgeError> {
    let Some(head) = optional_read(read_head(runner, ctx, id), "PR head metadata")? else {
        return Ok(None);
    };
    Ok(
        optional_read(workflow_runs(runner, ctx, &head, &mut []), "workflow runs")?
            .filter(|rows| !rows.is_empty()),
    )
}

/// Attach Actions metadata to REST check suites and return pending rows for
/// workflows that have not produced a job yet.
fn workflow_runs<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    head: &Head,
    checks: &mut [serde_json::Value],
) -> Result<Vec<CheckItem>, ForgeError> {
    let runs = api(
        runner,
        ctx,
        format!(
            "repos/{}/actions/runs?head_sha={}&per_page=100",
            head.repo, head.sha
        ),
    )?;
    let rows = runs
        .get("workflow_runs")
        .and_then(|v| v.as_array())
        .ok_or_else(|| invalid("head workflow runs"))?;
    let by_suite: std::collections::HashMap<_, _> = rows
        .iter()
        .filter_map(|run| Some((run["check_suite_id"].as_i64()?, run)))
        .collect();
    let mut suites = HashSet::new();
    for check in checks {
        if let Some(suite) = check["check_suite"]["id"].as_i64() {
            suites.insert(suite);
            if let Some(run) = by_suite.get(&suite) {
                check["check_suite"]["workflow_run"] = serde_json::json!({
                    "workflow_id": run["workflow_id"],
                    "event": run["event"],
                });
            }
        }
    }
    let now = jiff::Timestamp::now();
    let mut out: Vec<_> = rows
        .iter()
        .filter_map(|run| queued_run_row(run, &suites, now))
        .collect();
    if json_total_count_exceeds_len(&runs, rows.len()) {
        out.push(pending("github-workflow-runs-pagination-truncated"));
    }
    Ok(out)
}

fn queued_run_row(
    run: &serde_json::Value,
    suites: &HashSet<i64>,
    now: jiff::Timestamp,
) -> Option<CheckItem> {
    let status = run.get("status")?.as_str()?;
    if !matches!(
        status,
        "queued" | "in_progress" | "waiting" | "requested" | "pending"
    ) {
        return None;
    }
    let id = run.get("id")?.as_i64()?;
    let has_jobs = run
        .get("check_suite_id")
        .and_then(|v| v.as_i64())
        .is_some_and(|suite| suites.contains(&suite));
    if has_jobs {
        return None;
    }
    let created = json_string(run, &["created_at"]);
    let age = created
        .as_deref()
        .and_then(|at| at.parse::<jiff::Timestamp>().ok())
        .map_or_else(
            || "an unknown time".to_string(),
            |at| format!("{}s", now.as_second().saturating_sub(at.as_second()).max(0)),
        );
    let workflow = json_string(run, &["name"]).unwrap_or_else(|| "workflow".into());
    let mut item = pending(&format!(
        "workflow run {id} ({workflow}) {status} with no jobs for {age}"
    ));
    item.url = json_string(run, &["html_url"]);
    item.started_at = created;
    Some(item)
}

fn pending(name: &str) -> CheckItem {
    CheckItem {
        name: name.into(),
        state: "pending",
        url: None,
        conclusion: None,
        workflow: None,
        required: true,
        started_at: None,
        completed_at: None,
    }
}

#[cfg(test)]
mod tests;
