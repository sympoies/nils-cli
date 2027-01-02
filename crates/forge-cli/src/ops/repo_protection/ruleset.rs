//! Repository rulesets whose complete writable state can be round-tripped.
use super::{
    replace::{Change, attempt, file, invalid},
    *,
};
use crate::cli::ProtectionInput;
use serde::{Deserialize, Serialize};

const OP: &str = "repo.ruleset.replace";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ruleset {
    name: String,
    target: String,
    enforcement: String,
    conditions: Conditions,
    bypass_actors: Vec<Actor>,
    rules: Vec<Rule>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Conditions {
    ref_name: Refs,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Refs {
    include: Vec<String>,
    exclude: Vec<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Actor {
    actor_type: String,
    actor_id: Value,
    bypass_mode: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "snake_case")]
enum Rule {
    Creation {},
    Deletion {},
    RequiredLinearHistory {},
    RequiredSignatures {},
    NonFastForward {},
    Update {
        #[serde(skip_serializing_if = "Option::is_none")]
        parameters: Option<Update>,
    },
    RequiredStatusChecks {
        parameters: Checks,
    },
    RequiredDeployments {
        parameters: Deployments,
    },
    PullRequest {
        parameters: Reviews,
    },
    MergeQueue {
        parameters: Queue,
    },
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Update {
    update_allows_fetch_and_merge: bool,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checks {
    strict_required_status_checks_policy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    do_not_enforce_on_create: Option<bool>,
    required_status_checks: Vec<Check>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Check {
    context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    integration_id: Option<i64>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Deployments {
    required_deployment_environments: Vec<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reviews {
    #[serde(skip_serializing_if = "Option::is_none")]
    allowed_merge_methods: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dismissal_restriction: Option<Dismissal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    require_extra_approval_for_unattributed_changes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    required_reviewers: Option<Vec<Reviewer>>,
    dismiss_stale_reviews_on_push: bool,
    require_code_owner_review: bool,
    require_last_push_approval: bool,
    required_approving_review_count: u32,
    required_review_thread_resolution: bool,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Dismissal {
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    allowed_actors: Option<Vec<ReviewActor>>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reviewer {
    file_patterns: Vec<String>,
    minimum_approvals: u32,
    reviewer: ReviewActor,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReviewActor {
    id: u64,
    r#type: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Queue {
    check_response_timeout_minutes: u32,
    grouping_strategy: String,
    max_entries_to_build: u32,
    max_entries_to_merge: u32,
    merge_method: String,
    min_entries_to_merge: u32,
    min_entries_to_merge_wait_minutes: u32,
}

fn supported(fields: &Value) -> bool {
    let Ok(rule) = serde_json::from_value::<Ruleset>(fields.clone()) else {
        return false;
    };
    serde_json::to_value(&rule).is_ok_and(|v| v == *fields)
        && !rule.name.is_empty()
        && matches!(rule.target.as_str(), "branch" | "tag")
        && matches!(
            rule.enforcement.as_str(),
            "active" | "disabled" | "evaluate"
        )
        && rule.bypass_actors.iter().all(|a| {
            matches!(a.bypass_mode.as_str(), "always" | "pull_request" | "exempt")
                && match a.actor_type.as_str() {
                    "OrganizationAdmin" | "DeployKey" => a.actor_id.is_null(),
                    "Team" | "Integration" | "RepositoryRole" | "User" => {
                        a.actor_id.as_u64().is_some_and(|id| id > 0)
                    }
                    _ => false,
                }
        })
}

fn writable(ctx: &ProviderContext, repo: &str, id: u64) -> Result<Value, ForgeError> {
    let obj = get_ruleset(ctx, OP, repo, id)?;
    if obj["source_type"] != "Repository" {
        return Err(github_write::invalid(
            OP,
            "ruleset_inherited",
            "Only repository-owned rulesets can be replaced.",
        ));
    }
    let fields = ruleset_fields(&obj);
    if !supported(&fields) {
        return Err(github_write::invalid(
            OP,
            "protection_unreadable",
            "Current ruleset has hidden, incomplete or unsupported fields.",
        ));
    }
    Ok(fields)
}

pub(super) fn replace(
    ctx: &ProviderContext,
    repo: &str,
    id: u64,
    input: ProtectionInput,
    dry: bool,
    data: &mut Value,
) -> Result<(), ForgeError> {
    let after = file::<Ruleset>(OP, &input)?;
    if !supported(&after) {
        return Err(invalid(OP));
    }
    let before = writable(ctx, repo, id)?;
    let payload = after.to_string();
    Change {
        op: OP,
        id: json!(id),
        input: &input,
        before,
        after,
    }
    .apply(
        dry,
        data,
        || {
            let file = github_write::payload_file(payload.as_bytes(), OP)?;
            let path = file.path().to_str().ok_or_else(|| invalid(OP))?;
            let call = api(
                ctx,
                format!("repos/{repo}/rulesets/{id}"),
                &["--method", "PUT", "--input", path],
            );
            attempt(call, |obj| obj["id"] == id)
        },
        || writable(ctx, repo, id),
    )
}
