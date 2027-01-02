use super::*;
use pretty_assertions::assert_eq;
pub(super) fn connection(nodes: Value, more: bool) -> Value {
    json!({"nodes":nodes,"pageInfo":{"hasNextPage":more,"endCursor":if more{Some("NEXT")}else{None}}})
}
pub(super) fn node() -> Value {
    let mut n = json!({
    "__typename":"BranchProtectionRule","id":"RULE","pattern":"release/*",
    "repository":{"nameWithOwner":"example/widget","viewerCanAdminister":true},
    "allowsDeletions":false,"allowsForcePushes":false,"blocksCreations":false,
    "dismissesStaleReviews":false,"isAdminEnforced":true,"lockAllowsFetchAndMerge":false,"lockBranch":false,
    "requireLastPushApproval":false,"requiredApprovingReviewCount":1,"requiredDeploymentEnvironments":[],
    "requiredStatusChecks":[{"context":"unit","app":{"id":"APP"}}],
    "requiresApprovingReviews":true,"requiresCodeOwnerReviews":false,"requiresCommitSignatures":true,
    "requiresConversationResolution":true,"requiresDeployments":false,"requiresLinearHistory":false,
    "requiresStatusChecks":true,"requiresStrictStatusChecks":true,"restrictsPushes":true,"restrictsReviewDismissals":false
    });
    for key in [
        "pushAllowances",
        "reviewDismissalAllowances",
        "bypassForcePushAllowances",
        "bypassPullRequestAllowances",
    ] {
        n[key] = connection(json!([]), false);
    }
    n
}
pub(super) fn write(stub: &StubEnv, name: &str, v: Value) {
    fs::write(stub.tempdir.path().join(name), v.to_string()).unwrap();
}
fn page(nodes: Value, more: bool, admin: bool) -> Value {
    json!({"data":{"repository":{"nameWithOwner":"example/widget","viewerCanAdminister":admin,"branchProtectionRules":connection(nodes,more)}}})
}
#[test]
fn list_checks_visibility_and_paginates_patterns() {
    let stub = fixture(POLICY, "writer-a");
    write(
        &stub,
        "list",
        page(json!([{"id":"RULE","pattern":"release/*"}]), true, true),
    );
    write(
        &stub,
        "list2",
        page(json!([{"id":"OTHER","pattern":"main"}]), false, true),
    );
    let out = invoke(&stub, &["branch-protection", "list"]);
    assert_eq!(out.code, 0, "{out:?}");
    let result = parse_envelope(&out.stdout);
    assert_eq!(
        result["schema_version"],
        "cli.forge-cli.repo.branch-protection.list.v1"
    );
    assert_eq!(result["data"]["rules"][1]["id"], "OTHER");
    let log = calls(&stub);
    assert!(
        log.contains("owner=example") && log.contains("name=widget") && log.contains("cursor=NEXT")
    );
    write(&stub, "list", page(json!([]), false, false));
    let out = invoke(&stub, &["branch-protection", "list"]);
    assert!(out.stdout.contains("protection_unknown"));
    assert_ne!(out.code, 0);
    write(&stub, "list", page(json!([]), false, true));
    let out = invoke(&stub, &["branch-protection", "list"]);
    assert_eq!(parse_envelope(&out.stdout)["data"]["rules"], json!([]));
}
#[test]
fn partial_or_unowned_nodes_are_unknown() {
    let stub = fixture(POLICY, "writer-a");
    for (path, value) in [
        ("/__typename", json!("Repository")),
        ("/id", json!("WRONG")),
        ("/repository/nameWithOwner", json!("other/project")),
        ("/requiredStatusChecks/0/app/id", Value::Null),
        ("/pushAllowances/nodes", Value::Null),
        ("/requiredDeploymentEnvironments", json!([null])),
    ] {
        let mut n = node();
        *n.pointer_mut(path).unwrap() = value;
        write(&stub, "node", json!({"data":{"node":n}}));
        let out = invoke(&stub, &["branch-protection", "get", "RULE"]);
        assert!(out.stdout.contains("protection_unknown"));
        assert_ne!(out.code, 0);
    }
    write(
        &stub,
        "node",
        json!({"data":{"node":node()},"errors":[{"message":"private detail"}]}),
    );
    let out = invoke(&stub, &["branch-protection", "get", "RULE"]);
    assert!(out.stdout.contains("protection_unknown") && !out.stdout.contains("private detail"));
}
#[test]
fn get_collects_all_four_actor_connections_and_app_ids() {
    let stub = fixture(POLICY, "writer-a");
    let mut n = node();
    for key in [
        "pushAllowances",
        "reviewDismissalAllowances",
        "bypassForcePushAllowances",
        "bypassPullRequestAllowances",
    ] {
        n[key] = connection(json!([{"actor":{"id":"TEAM"}}]), true);
    }
    write(&stub, "node", json!({"data":{"node":n}}));
    write(
        &stub,
        "actors",
        json!({"data":{"node":{"__typename":"BranchProtectionRule","id":"RULE","pattern":"release/*","repository":{"nameWithOwner":"example/widget","viewerCanAdminister":true},"actors":connection(json!([{"actor":{"id":"USER"}}]),false)}}}),
    );
    let out = invoke(&stub, &["branch-protection", "get", "RULE"]);
    assert_eq!(out.code, 0, "{out:?}");
    let result = parse_envelope(&out.stdout);
    assert_eq!(
        result["schema_version"],
        "cli.forge-cli.repo.branch-protection.get.v1"
    );
    let rule = &result["data"]["rule"];
    for key in [
        "pushActorIds",
        "reviewDismissalActorIds",
        "bypassForcePushActorIds",
        "bypassPullRequestActorIds",
    ] {
        assert_eq!(rule[key], json!(["TEAM", "USER"]));
    }
    assert_eq!(rule["requiredStatusChecks"][0]["appId"], "APP");
    assert_eq!(rule["pattern"], "release/*");
    assert_eq!(result["data"]["digest"].as_str().unwrap().len(), 64);
    let log = calls(&stub);
    assert_eq!(log.matches("cursor=NEXT").count(), 4);
    assert!(log.contains("id=RULE") && !log.contains("requiredStatusCheckContexts"));
}

#[test]
fn get_requires_confirmed_admin_visibility_on_each_page() {
    let stub = fixture(POLICY, "writer-a");
    for visibility in [json!(false), Value::Null] {
        for continuation in [false, true] {
            let mut first = node();
            if continuation {
                first["pushAllowances"] = connection(json!([]), true);
                let more = json!({"__typename":"BranchProtectionRule","id":"RULE","pattern":"release/*","repository":{"nameWithOwner":"example/widget","viewerCanAdminister":visibility},"actors":connection(json!([]),false)});
                write(&stub, "actors", json!({"data":{"node":more}}));
            } else {
                first["repository"]["viewerCanAdminister"] = visibility.clone();
            }
            write(&stub, "node", json!({"data":{"node":first}}));
            let out = invoke(&stub, &["branch-protection", "get", "RULE"]);
            assert!(out.stdout.contains("protection_unknown"));
            assert_ne!(out.code, 0);
            assert!(!out.stdout.contains("digest"));
        }
    }
}
#[test]
fn explicit_null_app_means_any_but_missing_app_is_unknown() {
    let stub = fixture(POLICY, "writer-a");
    let mut n = node();
    n["requiredStatusChecks"][0]["app"] = Value::Null;
    write(&stub, "node", json!({"data":{"node":n}}));
    let out = invoke(&stub, &["branch-protection", "get", "RULE"]);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(
        parse_envelope(&out.stdout)["data"]["rule"]["requiredStatusChecks"][0]["appId"],
        "any"
    );
    n["requiredStatusChecks"][0]
        .as_object_mut()
        .unwrap()
        .remove("app");
    write(&stub, "node", json!({"data":{"node":n}}));
    assert!(
        invoke(&stub, &["branch-protection", "get", "RULE"])
            .stdout
            .contains("protection_unknown")
    );
}
#[test]
fn nullable_settings_require_explicitly_disabled_features() {
    let stub = fixture(POLICY, "writer-a");
    for (flag, key) in [
        ("requiresApprovingReviews", "requiredApprovingReviewCount"),
        ("requiresDeployments", "requiredDeploymentEnvironments"),
    ] {
        let mut n = node();
        n[flag] = json!(false);
        n[key] = Value::Null;
        write(&stub, "node", json!({"data":{"node":n}}));
        let out = invoke(&stub, &["branch-protection", "get", "RULE"]);
        assert_eq!(out.code, 0, "{out:?}");
        assert_eq!(
            parse_envelope(&out.stdout)["data"]["rule"].get(key),
            Some(&Value::Null)
        );
        n[flag] = json!(true);
        write(&stub, "node", json!({"data":{"node":n}}));
        assert!(
            invoke(&stub, &["branch-protection", "get", "RULE"])
                .stdout
                .contains("protection_unknown")
        );
        n[flag] = json!(false);
        n.as_object_mut().unwrap().remove(key);
        write(&stub, "node", json!({"data":{"node":n}}));
        assert!(
            invoke(&stub, &["branch-protection", "get", "RULE"])
                .stdout
                .contains("protection_unknown")
        );
    }
}
