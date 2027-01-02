use super::*;
use crate::ops::merge_policy::graphql_call;

const QUEUE: &str = "query ForgeCancelQueue($owner:String!,$name:String!,$base:String!){repository(owner:$owner,name:$name){mergeQueue(branch:$base){entries(first:100){totalCount pageInfo{hasNextPage} nodes{headCommit{oid}}}}}}";

pub(super) fn base<'a>(run: &'a Run, args: &RunCancelArgs) -> Result<&'a str, ForgeError> {
    if run.id != args.run_id || !run.head_sha.eq_ignore_ascii_case(&args.expected_head) {
        return Err(invalid(
            OP,
            "run_head_mismatch",
            "run does not match the expected id and group commit",
        ));
    }
    // Use the provider's queue ref. A caller-supplied base could point to
    // an unrelated empty queue. The target branch itself can contain slashes.
    run.head_branch
        .as_deref()
        .and_then(|s| s.strip_prefix("gh-readonly-queue/"))
        .and_then(|s| s.rsplit_once('/'))
        .filter(|(base, group)| !base.is_empty() && group.starts_with("pr-"))
        .map(|(base, _)| base)
        .filter(|_| run.event.as_deref() == Some("merge_group"))
        .ok_or_else(|| {
            invalid(
                OP,
                "run_group_mismatch",
                "expected a merge_group run with a queue branch",
            )
        })
}

pub(super) fn fence(
    runner: &impl BackendRunner,
    ctx: &ProviderContext,
    repo: &str,
    base: &str,
    run: &Run,
) -> Result<(), ForgeError> {
    let (owner, name) = repo.split_once('/').ok_or_else(unavailable)?;
    let call = graphql_call(
        ctx,
        QUEUE,
        &[("owner", owner), ("name", name), ("base", base)],
        &[],
    );
    let output = runner.run_with_timeout(&call, Some(READ_TIMEOUT))?;
    let value: Value = serde_json::from_str(&output.stdout).map_err(|_| unavailable())?;
    inspect(&value, run, false).map(|_| ())
}

#[derive(PartialEq)]
pub(super) struct Entry {
    pub id: String,
    pub pr: u64,
}

pub(super) fn inspect(value: &Value, run: &Run, live: bool) -> Result<Option<Entry>, ForgeError> {
    let entries = &value["data"]["repository"]["mergeQueue"]["entries"];
    let nodes = entries["nodes"].as_array().ok_or_else(unavailable)?;
    if value
        .get("errors")
        .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        || entries["pageInfo"]["hasNextPage"] != false
        || entries["totalCount"].as_u64() != Some(nodes.len() as u64)
    {
        return Err(unavailable());
    }
    let mut found = None;
    for node in nodes {
        let head = node.get("headCommit").ok_or_else(unavailable)?;
        // An entry with no group built yet cannot match the run's commit.
        if head.is_null() {
            continue;
        }
        let sha = head["oid"]
            .as_str()
            .filter(|s| s.len() == run.head_sha.len() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(unavailable)?;
        if !sha.eq_ignore_ascii_case(&run.head_sha) {
            continue;
        }
        if !live {
            return Err(invalid(
                OP,
                "merge_group_live",
                "a live queue entry still uses this commit",
            ));
        }
        if found.is_some() {
            return Err(not_unique());
        }
        let id = node["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(unavailable)?;
        let pr = node["pullRequest"]["number"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(unavailable)?;
        found = Some(Entry {
            id: id.to_owned(),
            pr,
        });
    }
    Ok(found)
}

pub(super) fn not_unique() -> ForgeError {
    invalid(
        OP,
        "merge_group_not_unique",
        "expected exactly one live queue entry for the group commit",
    )
}

fn unavailable() -> ForgeError {
    ForgeError::unavailable(
        schema_version_for(BINARY, OP, 1),
        "merge_queue_unavailable",
        "cannot verify all current merge queue entries",
        None,
    )
}
