//! GitHub GraphQL BranchProtectionRule reads, including every allowance page.
use super::*;
mod update;
use crate::cli::BranchProtectionCommand;
use crate::ops::merge_policy::graphql_call;
use std::collections::HashSet;

const LIST:&str="query ForgeProtectionList($owner:String!,$name:String!,$cursor:String){
 repository(owner:$owner,name:$name){nameWithOwner viewerCanAdminister
 branchProtectionRules(first:100,after:$cursor){nodes{id pattern} pageInfo{hasNextPage endCursor}}}}";
const GET:&str="query ForgeProtectionGet($id:ID!){
 node(id:$id){__typename ... on BranchProtectionRule{
 id pattern repository{nameWithOwner viewerCanAdminister}
 allowsDeletions allowsForcePushes blocksCreations dismissesStaleReviews isAdminEnforced
 lockAllowsFetchAndMerge lockBranch requireLastPushApproval requiredApprovingReviewCount
 requiredDeploymentEnvironments requiredStatusChecks{context app{id}}
 requiresApprovingReviews requiresCodeOwnerReviews requiresCommitSignatures
 requiresConversationResolution requiresDeployments requiresLinearHistory
 requiresStatusChecks requiresStrictStatusChecks restrictsPushes restrictsReviewDismissals
 pushAllowances(first:100){...Push} reviewDismissalAllowances(first:100){...Dismiss}
 bypassForcePushAllowances(first:100){...Force} bypassPullRequestAllowances(first:100){...Pull}
 }}}
 fragment Push on PushAllowanceConnection{nodes{actor{... on Node{id}}} pageInfo{hasNextPage endCursor}}
 fragment Dismiss on ReviewDismissalAllowanceConnection{nodes{actor{... on Node{id}}} pageInfo{hasNextPage endCursor}}
 fragment Force on BypassForcePushAllowanceConnection{nodes{actor{... on Node{id}}} pageInfo{hasNextPage endCursor}}
 fragment Pull on BypassPullRequestAllowanceConnection{nodes{actor{... on Node{id}}} pageInfo{hasNextPage endCursor}}";
const ACTORS:&str="query ForgeProtectionActors($id:ID!,$cursor:String!){
 node(id:$id){__typename ... on BranchProtectionRule{
 id pattern repository{nameWithOwner viewerCanAdminister}
 actors:CONNECTION(first:100,after:$cursor){nodes{actor{... on Node{id}}} pageInfo{hasNextPage endCursor}}
 }}}";

// The nested rule is a GitHub input document. Preserve its field names verbatim.
const FLAGS: &[&str] = &[
    "allowsDeletions",
    "allowsForcePushes",
    "blocksCreations",
    "dismissesStaleReviews",
    "isAdminEnforced",
    "lockAllowsFetchAndMerge",
    "lockBranch",
    "requireLastPushApproval",
    "requiresApprovingReviews",
    "requiresCodeOwnerReviews",
    "requiresCommitSignatures",
    "requiresConversationResolution",
    "requiresDeployments",
    "requiresLinearHistory",
    "requiresStatusChecks",
    "requiresStrictStatusChecks",
    "restrictsPushes",
    "restrictsReviewDismissals",
];
const ALLOWANCES: [(&str, &str); 4] = [
    ("pushAllowances", "pushActorIds"),
    ("reviewDismissalAllowances", "reviewDismissalActorIds"),
    ("bypassForcePushAllowances", "bypassForcePushActorIds"),
    ("bypassPullRequestAllowances", "bypassPullRequestActorIds"),
];

fn valid(rule: &Value) -> bool {
    let nonempty = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty());
    let strings = |v: &Value| v.as_array().is_some_and(|items| items.iter().all(nonempty));
    rule.as_object()
        .is_some_and(|map| map.len() == FLAGS.len() + ALLOWANCES.len() + 4)
        && FLAGS.iter().all(|&key| rule[key].is_boolean())
        && ALLOWANCES.iter().all(|&(_, key)| strings(&rule[key]))
        && nonempty(&rule["pattern"])
        && rule
            .get("requiredApprovingReviewCount")
            .is_some_and(|count| {
                (count.is_null() && rule["requiresApprovingReviews"] == false)
                    || count.as_u64().is_some_and(|n| i32::try_from(n).is_ok())
            })
        && rule
            .get("requiredDeploymentEnvironments")
            .is_some_and(|environments| {
                (environments.is_null() && rule["requiresDeployments"] == false)
                    || strings(environments)
            })
        && match rule.get("requiredStatusChecks") {
            Some(Value::Null) => rule["requiresStatusChecks"] == false,
            Some(Value::Array(checks)) => checks.iter().all(|check| {
                check.as_object().is_some_and(|obj| obj.len() == 2)
                    && nonempty(&check["context"])
                    && nonempty(&check["appId"])
            }),
            _ => false,
        }
}

fn query(
    ctx: &ProviderContext,
    op: &str,
    doc: &str,
    vars: &[(&str, &str)],
) -> Result<Value, ForgeError> {
    let call = graphql_call(ctx, doc, vars, &[]).with_host(ctx.provider, &ctx.host);
    let mut response = read(ctx, op, call)?;
    if response
        .get("errors")
        .is_some_and(|e| e.as_array().is_none_or(|a| !a.is_empty()))
        || !response["data"].is_object()
    {
        return Err(unknown(op));
    }
    Ok(response["data"].take())
}

fn string<'a>(value: &'a Value, op: &str) -> Result<&'a str, ForgeError> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unknown(op))
}
fn owner(value: &Value, repo: &str) -> bool {
    value["nameWithOwner"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(repo))
}
fn next<'a>(
    page: &'a Value,
    seen: &mut HashSet<String>,
    op: &str,
) -> Result<Option<&'a str>, ForgeError> {
    let info = &page["pageInfo"];
    match info["hasNextPage"].as_bool() {
        Some(false) => Ok(None),
        Some(true) => {
            let cursor = string(&info["endCursor"], op)?;
            if !seen.insert(cursor.to_owned()) {
                return Err(unknown(op));
            }
            Ok(Some(cursor))
        }
        None => Err(unknown(op)),
    }
}

fn list(ctx: &ProviderContext, repo: &str, op: &str) -> Result<Value, ForgeError> {
    let (org, name) = repo.split_once('/').ok_or_else(|| unknown(op))?;
    let mut rules = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = None;
    loop {
        let mut vars = vec![("owner", org), ("name", name)];
        if let Some(c) = cursor.as_deref() {
            vars.push(("cursor", c));
        }
        let response = query(ctx, op, LIST, &vars)?;
        let repository = &response["repository"];
        if !owner(repository, repo) {
            return Err(unknown(op));
        }
        let page = &repository["branchProtectionRules"];
        for row in page["nodes"].as_array().ok_or_else(|| unknown(op))? {
            rules.push(json!({"id":string(&row["id"],op)?,"pattern":string(&row["pattern"],op)?}));
        }
        cursor = next(page, &mut seen, op)?.map(str::to_owned);
        if cursor.is_none() {
            if rules.is_empty() && repository["viewerCanAdminister"] != true {
                return Err(unknown(op));
            }
            return Ok(Value::Array(rules));
        }
    }
}

fn owned(node: &Value, id: &str, repo: &str) -> bool {
    node["__typename"] == "BranchProtectionRule"
        && node["id"] == id
        && owner(&node["repository"], repo)
        && node["repository"]["viewerCanAdminister"] == true
}
fn get(ctx: &ProviderContext, repo: &str, id: &str, op: &str) -> Result<Value, ForgeError> {
    github_write::selector(id, op)?;
    let mut node = query(ctx, op, GET, &[("id", id)])?["node"].take();
    if !owned(&node, id, repo) {
        return Err(unknown(op));
    }
    string(&node["pattern"], op)?;
    let fields = node.as_object_mut().ok_or_else(|| unknown(op))?;
    for k in ["id", "__typename", "repository"] {
        fields.remove(k);
    }
    // Preserve an explicit null for disabled checks. valid() below enforces
    // presence, type and the corresponding feature flag for every setting.
    if let Some(Value::Array(checks)) = fields.get_mut("requiredStatusChecks") {
        for check in checks {
            let context = string(&check["context"], op)?;
            // The display value cannot establish the binding for either
            // preflight or readback when the provider cannot resolve the app.
            let app_id = match check.get("app") {
                Some(Value::Null) if op == "repo.branch-protection.get" => "any",
                Some(Value::Null) => {
                    return Err(ForgeError::unavailable(
                        schema_version_for(BINARY, op, 1),
                        "protection_check_app_unknown",
                        format!(
                            "The provider did not state which app the required check {context:?} is bound to."
                        ),
                        None,
                    ));
                }
                Some(app) => string(&app["id"], op)?,
                None => return Err(unknown(op)),
            };
            *check = json!({"context":context,"appId":app_id});
        }
    }
    for (connection, key) in ALLOWANCES {
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        let mut page = fields.remove(connection).ok_or_else(|| unknown(op))?;
        loop {
            for entry in page["nodes"].as_array().ok_or_else(|| unknown(op))? {
                ids.push(string(&entry["actor"]["id"], op)?.to_owned());
            }
            let Some(cursor) = next(&page, &mut seen, op)? else {
                break;
            };
            let mut more = query(
                ctx,
                op,
                &ACTORS.replace("CONNECTION", connection),
                &[("id", id), ("cursor", cursor)],
            )?["node"]
                .take();
            if !owned(&more, id, repo) || more["pattern"] != fields["pattern"] {
                return Err(unknown(op));
            }
            page = more["actors"].take();
        }
        fields.insert(key.to_owned(), json!(ids));
    }
    if !valid(&node) {
        return Err(unknown(op));
    }
    Ok(node)
}

pub fn run(
    global: &GlobalFlags,
    cmd: BranchProtectionCommand,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let op = cmd.operation();
    let ctx = github_write::target(global, op)?;
    let repo = ctx.repo.as_deref().expect("resolved repository");
    let _guard = identity::protection::require(&ctx.host, repo)?;
    let mut data = json!({"provider":"github","host":ctx.host,"repo":repo});
    match cmd {
        BranchProtectionCommand::List => data["rules"] = list(&ctx, repo, op)?,
        BranchProtectionCommand::Replace { id, input } => {
            update::run(&ctx, repo, &id, input, global.dry_run, &mut data)?;
        }
        BranchProtectionCommand::Get { id } => {
            let rule = get(&ctx, repo, &id, op)?;
            data["id"] = json!(id);
            data["digest"] = json!(replace::fingerprint(json!(id), &rule));
            data["rule"] = rule;
        }
    }
    Ok(emit_success(
        schema_version_for(BINARY, op, 1),
        data,
        format,
        |v| println!("{v}"),
    ))
}
