//! One GraphQL request that returns everything a waiting poll needs from the
//! provider: the pull request head metadata and the check runs and commit
//! statuses of that same head commit. Tying the rows to the head read in the
//! same response keeps the exact-head property of the REST reads.
use super::*;

const QUERY: &str = "query ForgeCheckPoll($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){headRefOid baseRefName url commits(last:1){nodes{commit{oid checkSuites(first:100){totalCount nodes{databaseId app{databaseId name} workflowRun{event workflow{databaseId name}} checkRuns(first:100,filterBy:{checkType:LATEST}){totalCount nodes{databaseId name status conclusion detailsUrl startedAt completedAt}}}} status{contexts{context state targetUrl createdAt}}}}}}}}";

/// Read the head rows of pull request `number` in `repo` with one call.
pub(super) fn read<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    number: u64,
) -> Result<HeadRows, ForgeError> {
    let (owner, name) = repo.split_once('/').ok_or_else(|| invalid("repository"))?;
    let mut argv: Vec<OsString> = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={QUERY}").into(),
    ];
    for (flag, key, value) in [
        ("-f", "owner", owner.to_string()),
        ("-f", "name", name.to_string()),
        ("-F", "number", number.to_string()),
    ] {
        argv.extend([flag.into(), format!("{key}={value}").into()]);
    }
    ctx.push_github_api_hostname(&mut argv);
    let output = runner.run(&BackendCall::new(BackendProgram::Gh, argv))?;
    let value: serde_json::Value =
        serde_json::from_str(&output.stdout).map_err(|_| invalid("GitHub checks response"))?;
    if value
        .get("errors")
        .is_some_and(|v| !v.as_array().is_some_and(|a| a.is_empty()))
    {
        return Err(invalid("GitHub checks response"));
    }
    let pr = value
        .pointer("/data/repository/pullRequest")
        .filter(|v| v.is_object())
        .ok_or_else(|| invalid("PR head metadata"))?;
    let head = parse_head(ctx, pr)?;
    let commit = pr
        .pointer("/commits/nodes")
        .and_then(|v| v.as_array())
        .and_then(|nodes| nodes.last())
        .and_then(|node| node.get("commit"))
        .filter(|commit| json_string(commit, &["oid"]).as_deref() == Some(head.sha.as_str()))
        .ok_or_else(|| invalid("head commit"))?;
    let suites = commit
        .pointer("/checkSuites/nodes")
        .and_then(|v| v.as_array())
        .ok_or_else(|| invalid("head check runs"))?;
    let mut truncated = total_exceeds(commit.get("checkSuites"), suites.len());
    let mut runs = Vec::new();
    for suite in suites {
        let rows = suite
            .pointer("/checkRuns/nodes")
            .and_then(|v| v.as_array())
            .ok_or_else(|| invalid("head check runs"))?;
        truncated |= total_exceeds(suite.get("checkRuns"), rows.len());
        runs.extend(rows.iter().map(|row| run_row(suite, row)));
    }
    let statuses = commit
        .pointer("/status/contexts")
        .map(|contexts| contexts.as_array().ok_or_else(|| invalid("head statuses")))
        // A commit without any status has a null `status`.
        .unwrap_or(Ok(&Vec::new()))?
        .iter()
        .map(status_row)
        .collect();
    Ok(HeadRows {
        head,
        runs,
        statuses,
        truncated,
    })
}

fn total_exceeds(connection: Option<&serde_json::Value>, len: usize) -> bool {
    connection
        .and_then(|c| c.get("totalCount"))
        .and_then(|v| v.as_u64())
        .and_then(|count| usize::try_from(count).ok())
        .is_some_and(|count| count > len)
}

/// Shape a check run like its REST row, so both reads share one parser.
fn run_row(suite: &serde_json::Value, run: &serde_json::Value) -> serde_json::Value {
    let lower = |key: &str| {
        json_string(run, &[key])
            .map(|v| v.to_ascii_lowercase())
            .map_or(serde_json::Value::Null, serde_json::Value::from)
    };
    serde_json::json!({
        "id": run.get("databaseId"),
        "name": run.get("name"),
        "status": lower("status"),
        "conclusion": lower("conclusion"),
        "details_url": run.get("detailsUrl"),
        "started_at": run.get("startedAt"),
        "completed_at": run.get("completedAt"),
        "app": {
            "id": suite.pointer("/app/databaseId"),
            "name": suite.pointer("/app/name"),
        },
        "check_suite": {
            "id": suite.get("databaseId"),
            "workflow_run": {
                "name": suite.pointer("/workflowRun/workflow/name"),
                "workflow_id": suite.pointer("/workflowRun/workflow/databaseId"),
                "event": suite.pointer("/workflowRun/event"),
            },
        },
    })
}

fn status_row(status: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "context": status.get("context"),
        "state": json_string(status, &["state"]).map(|v| v.to_ascii_lowercase()),
        "target_url": status.get("targetUrl"),
        "created_at": status.get("createdAt"),
    })
}
