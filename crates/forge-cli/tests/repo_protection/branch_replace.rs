use super::{
    branch::{connection, node, write},
    *,
};
use pretty_assertions::assert_eq;
fn setup(stub: &StubEnv) -> (Value, String) {
    write(stub, "node", json!({"data":{"node":node()}}));
    let get = invoke(stub, &["branch-protection", "get", "RULE"]);
    assert_eq!(get.code, 0, "{get:?}");
    let data = &parse_envelope(&get.stdout)["data"];
    (
        data["rule"].clone(),
        data["digest"].as_str().unwrap().to_owned(),
    )
}
fn change(stub: &StubEnv) -> (Value, String) {
    let (mut input, digest) = setup(stub);
    input["pushActorIds"] = json!(["TEAM"]);
    write(stub, "plan", input.clone());
    let mut after = node();
    after["pushAllowances"] = connection(json!([{"actor":{"id":"TEAM"}}]), false);
    write(stub, "after", json!({"data":{"node":after}}));
    (input, digest)
}
fn apply(stub: &StubEnv, digest: &str) -> CmdOutput {
    invoke(
        stub,
        &[
            "branch-protection",
            "replace",
            "RULE",
            "--file",
            "plan",
            "--expected-digest",
            digest,
        ],
    )
}
#[test]
fn pattern_missing_fields_context_only_checks_and_unknowns_never_write() {
    let stub = fixture(&with_protection(), "writer-a");
    let (input, digest) = change(&stub);
    for (field, value) in [
        ("pattern", Some(json!("main"))),
        ("branchProtectionRuleId", Some(json!("OTHER"))),
        ("requiredStatusCheckContexts", Some(json!([]))),
        ("reviewDismissalActorIds", None),
        ("requiredStatusChecks", Some(json!([{"context":"unit"}]))),
        ("pushActorIds", Some(Value::Null)),
    ] {
        let mut bad = input.clone();
        if let Some(v) = value {
            bad[field] = v;
        } else {
            bad.as_object_mut().unwrap().remove(field);
        }
        write(&stub, "plan", bad);
        let out = apply(&stub, &digest);
        assert!(out.stdout.contains(if field == "pattern" {
            "protection_pattern_changed"
        } else {
            "protection_invalid"
        }));
        assert_ne!(out.code, 0);
    }
    assert!(!calls(&stub).contains("--input"));
}
#[test]
fn stale_or_unreadable_node_never_writes() {
    let stub = fixture(&with_protection(), "writer-a");
    let (_, digest) = change(&stub);
    let mut before = node();
    before["isAdminEnforced"] = json!(false);
    write(&stub, "node", json!({"data":{"node":before}}));
    assert!(apply(&stub, &digest).stdout.contains("protection_stale"));
    for path in [
        "/repository/nameWithOwner",
        "/__typename",
        "/requiredStatusChecks/0/app/id",
        "/bypassPullRequestAllowances/nodes",
    ] {
        let mut bad = node();
        *bad.pointer_mut(path).unwrap() = Value::Null;
        write(&stub, "node", json!({"data":{"node":bad}}));
        assert!(apply(&stub, &digest).stdout.contains("protection_unknown"));
    }
    assert!(!calls(&stub).contains("--input"));
}
#[test]
fn preview_noop_and_missing_write_scope() {
    let stub = fixture(
        &POLICY.replace("'api_read','api_write'", "'api_read'"),
        "writer-a",
    );
    let (input, digest) = change(&stub);
    let preview = invoke(
        &stub,
        &[
            "branch-protection",
            "replace",
            "RULE",
            "--file",
            "plan",
            "--dry-run",
        ],
    );
    assert_eq!(preview.code, 0, "{preview:?}");
    let data = &parse_envelope(&preview.stdout)["data"];
    assert_eq!(data["digest"], digest);
    assert_eq!(data["after"], input);
    assert_eq!(data["changed"], false);
    let denied = apply(&stub, &digest);
    assert_ne!(denied.code, 0);
    assert!(denied.stdout.contains("identity_operation_denied"));
    write(&stub, "plan", data["before"].clone());
    let noop = apply(&stub, &digest);
    assert_eq!(noop.code, 0, "{noop:?}");
    assert_eq!(parse_envelope(&noop.stdout)["data"]["changed"], false);
    assert!(!calls(&stub).contains("--input"));
}
#[test]
fn mismatch_and_unknown_outcomes_are_never_replayed() {
    for mode in ["mismatch", "lost", "partial", "unverified", "throttle"] {
        let policy = with_protection().replace(
            "[principals.writer-a]",
            "[principals.writer-a]\nread_fallback='writer-b'",
        );
        let stub = fixture(&policy, "writer-a")
            .env("ACK", mode)
            .env("FORGE_CLI_RATE_LIMIT_GATE", "on");
        let (_, digest) = change(&stub);
        let expected = match mode {
            "mismatch" => {
                let mut after = node();
                after["pushAllowances"] = connection(json!([{"actor":{"id":"TEAM"}}]), false);
                after["requiredStatusChecks"][0]["app"]["id"] = json!("OTHER");
                write(&stub, "after", json!({"data":{"node":after}}));
                "protection_readback_mismatch"
            }
            "unverified" => {
                write(&stub, "after", json!({"data":{"node":null}}));
                "protection_readback_unverified"
            }
            _ => "protection_outcome_unknown",
        };
        let out = apply(&stub, &digest);
        assert!(out.stdout.contains(expected));
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains(&digest) && out.stdout.contains("desired_digest"));
        assert!(!out.stdout.contains("do not expose"));
        assert_eq!(calls(&stub).matches("--input").count(), 1);
        assert!(!calls(&stub).contains("account-b"));
        let audit = fs::read_to_string(
            stub.tempdir
                .path()
                .join("xdg-state/forge-cli/identity-audit.jsonl"),
        )
        .unwrap();
        assert!(!audit.contains("write_queued"));
        assert!(!audit.contains("read_fallback"));
    }
}
#[test]
fn simultaneous_principals_bind_every_request_payload_and_audit() {
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for (principal, actor) in [("writer-a", "account-a"), ("writer-b", "account-b")] {
            let barrier = &barrier;
            scope.spawn(move || {
                let stub = fixture(
                    &POLICY.replace("'api_write'", "'protection_write'"),
                    principal,
                )
                .env("FORGE_CLI_RATE_LIMIT_GATE", "on");
                barrier.wait();
                let (mut input, digest) = change(&stub);
                let out = apply(&stub, &digest);
                assert_eq!(out.code, 0, "{out:?}");
                let result = parse_envelope(&out.stdout);
                assert_eq!(result["data"]["changed"], true);
                assert_eq!(
                    result["data"]["desired_digest"],
                    result["data"]["observed_digest"]
                );
                let dir = stub.tempdir.path();
                let sent: Value =
                    serde_json::from_str(&fs::read_to_string(dir.join("sent")).unwrap()).unwrap();
                input["branchProtectionRuleId"] = json!("RULE");
                assert_eq!(sent["variables"]["input"], input);
                assert!(
                    sent["query"]
                        .as_str()
                        .unwrap()
                        .contains("updateBranchProtectionRule")
                );
                let log = calls(&stub);
                assert!(
                    log.lines()
                        .all(|line| line.starts_with(&format!("{actor} api ")))
                );
                assert_eq!(log.matches("--input").count(), 1);
                assert_eq!(log.matches("ForgeProtectionGet").count(), 3);
                let audit =
                    fs::read_to_string(dir.join("xdg-state/forge-cli/identity-audit.jsonl"))
                        .unwrap();
                let rows: Vec<Value> = audit
                    .lines()
                    .map(|l| serde_json::from_str::<Value>(l).unwrap())
                    .filter(|r| r["outcome"] == "execution_succeeded")
                    .collect();
                assert_eq!(rows.len(), log.lines().count());
                for (record, line) in rows.iter().zip(log.lines()) {
                    assert_eq!(record["principal"], principal);
                    assert_eq!(record["actor"], actor);
                    assert_eq!(
                        record["operation"],
                        if line.contains("--input") {
                            "protection_write"
                        } else {
                            "api_read"
                        }
                    );
                }
                for token in ["fixture-a", "fixture-b", "ambient"] {
                    assert!(!format!("{audit}{log}{}{}", out.stderr, out.stdout).contains(token));
                }
            });
        }
    });
}

#[test]
fn duplicate_pattern_or_app_fields_never_reach_github() {
    let stub = fixture(&with_protection(), "writer-a");
    let (input, digest) = change(&stub);
    for key in ["pattern", "appId"] {
        let name = format!(r#""{key}":"#);
        let duplicate = input
            .to_string()
            .replacen(&name, &format!(r#"{name}"OTHER",{name}"#), 1);
        fs::write(stub.tempdir.path().join("plan"), duplicate).unwrap();
        let out = apply(&stub, &digest);
        assert!(out.stdout.contains("protection_invalid"), "{out:?}");
        assert!(!calls(&stub).contains("--input"));
    }
}

#[test]
fn nullable_state_survives_noop_and_verified_change() {
    for field in [
        "requiredStatusChecks",
        "requiredApprovingReviewCount",
        "requiredDeploymentEnvironments",
    ] {
        let stub = fixture(&with_protection(), "writer-a");
        let mut current = node();
        match field {
            "requiredStatusChecks" => {
                current["requiresStatusChecks"] = json!(false);
                current["requiresStrictStatusChecks"] = json!(false);
                current[field] = Value::Null;
            }
            "requiredApprovingReviewCount" => {
                current["requiresApprovingReviews"] = json!(false);
                current[field] = Value::Null;
            }
            _ => current[field] = Value::Null,
        }
        write(&stub, "node", json!({"data":{"node":current}}));
        let get = invoke(&stub, &["branch-protection", "get", "RULE"]);
        assert!(get.code == 0);
        let data = &parse_envelope(&get.stdout)["data"];
        let digest = data["digest"].as_str().unwrap();
        let mut plan = data["rule"].clone();
        assert_eq!(plan.get(field), Some(&Value::Null));
        write(&stub, "plan", plan.clone());
        let noop = apply(&stub, digest);
        assert_eq!(noop.code, 0, "{noop:?}");
        assert_eq!(parse_envelope(&noop.stdout)["data"]["changed"], false);
        assert!(!calls(&stub).contains("--input"));
        plan["allowsDeletions"] = json!(true);
        current["allowsDeletions"] = json!(true);
        write(&stub, "plan", plan.clone());
        write(&stub, "after", json!({"data":{"node":current}}));
        let out = apply(&stub, digest);
        assert_eq!(out.code, 0, "{out:?}");
        let sent: Value =
            serde_json::from_str(&fs::read_to_string(stub.tempdir.path().join("sent")).unwrap())
                .unwrap();
        plan["branchProtectionRuleId"] = json!("RULE");
        assert_eq!(sent["variables"]["input"], plan);
        assert_eq!(calls(&stub).matches("--input").count(), 1);
    }
}
#[test]
fn hidden_actors_and_null_enabled_settings_cannot_be_written() {
    let stub = fixture(&with_protection(), "writer-a");
    let (input, digest) = change(&stub);
    for permission in [json!(false), Value::Null] {
        let mut hidden = node();
        hidden["repository"]["viewerCanAdminister"] = permission;
        write(&stub, "node", json!({"data":{"node":hidden}}));
        let out = apply(&stub, &digest);
        assert!(out.stdout.contains("protection_unknown"));
        assert_ne!(out.code, 0);
        assert!(!calls(&stub).contains("--input"));
    }
    write(&stub, "node", json!({"data":{"node":node()}}));
    for (flag, key) in [
        ("requiresApprovingReviews", "requiredApprovingReviewCount"),
        ("requiresDeployments", "requiredDeploymentEnvironments"),
        ("requiresStatusChecks", "requiredStatusChecks"),
    ] {
        let mut bad = input.clone();
        bad[flag] = json!(true);
        bad[key] = Value::Null;
        write(&stub, "plan", bad.clone());
        assert!(apply(&stub, &digest).stdout.contains("protection_invalid"));
        bad[flag] = json!(false);
        bad.as_object_mut().unwrap().remove(key);
        bad["unknown"] = Value::Null;
        write(&stub, "plan", bad);
        assert!(apply(&stub, &digest).stdout.contains("protection_invalid"));
    }
    assert!(!calls(&stub).contains("--input"));
}

#[test]
fn explicit_null_check_list_needs_disabled_status_checks() {
    let stub = fixture(&with_protection(), "writer-a");
    let (mut input, digest) = setup(&stub);
    input["requiredStatusChecks"] = Value::Null;
    input["requiresStatusChecks"] = json!(false);
    input["requiresStrictStatusChecks"] = json!(false);
    write(&stub, "plan", input);
    let preview = invoke(
        &stub,
        &[
            "branch-protection",
            "replace",
            "RULE",
            "--file",
            "plan",
            "--dry-run",
        ],
    );
    assert!(preview.code == 0);
    assert_eq!(
        parse_envelope(&preview.stdout)["data"]["after"].get("requiredStatusChecks"),
        Some(&Value::Null)
    );
    for enabled in [true, false] {
        let mut bad = node();
        bad["requiresStatusChecks"] = json!(enabled);
        if enabled {
            bad["requiredStatusChecks"] = Value::Null;
        } else {
            bad.as_object_mut().unwrap().remove("requiredStatusChecks");
        }
        write(&stub, "node", json!({"data":{"node":bad}}));
        let out = apply(&stub, &digest);
        assert!(out.stdout.contains("protection_unknown"), "{out:?}");
        assert_ne!(out.code, 0);
    }
    assert!(!calls(&stub).contains("--input"));
}

#[test]
fn null_check_app_blocks_preview_noop_and_unrelated_changes() {
    let stub = fixture(&with_protection(), "writer-a");
    let mut current = node();
    current["requiredStatusChecks"][0]["app"] = Value::Null;
    write(&stub, "node", json!({"data":{"node":current}}));
    let get = invoke(&stub, &["branch-protection", "get", "RULE"]);
    assert_eq!(get.code, 0);
    let data = &parse_envelope(&get.stdout)["data"];
    let digest = data["digest"].as_str().unwrap();
    let mut plan = data["rule"].clone();
    assert_eq!(plan["requiredStatusChecks"][0]["appId"], "any");
    write(&stub, "plan", plan.clone());
    let noop = apply(&stub, digest);
    plan["allowsDeletions"] = json!(true);
    current["allowsDeletions"] = json!(true);
    write(&stub, "plan", plan);
    write(&stub, "after", json!({"data":{"node":current}}));
    let preview = invoke(
        &stub,
        &[
            "branch-protection",
            "replace",
            "RULE",
            "--file",
            "plan",
            "--dry-run",
        ],
    );
    let changed = apply(&stub, digest);
    assert!(!calls(&stub).contains("--input"));
    for out in [changed, preview, noop] {
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains("protection_check_app_unknown"));
        assert!(out.stdout.contains("unit"));
        assert!(out.stdout.contains("did not state which app"));
    }
}

#[test]
fn null_check_app_cannot_verify_a_write_even_for_any_source() {
    let stub = fixture(&with_protection(), "writer-a");
    let (mut plan, digest) = setup(&stub);
    plan["requiredStatusChecks"][0]["appId"] = json!("any");
    write(&stub, "plan", plan);
    let mut after = node();
    after["requiredStatusChecks"][0]["app"] = Value::Null;
    write(&stub, "after", json!({"data":{"node":after}}));
    let out = apply(&stub, &digest);
    assert!(out.stdout.contains("protection_readback_unverified"));
    assert_ne!(out.code, 0);
    assert!(out.stdout.contains(&digest) && out.stdout.contains("desired_digest"));
    assert_eq!(calls(&stub).matches("--input").count(), 1);
}

#[test]
fn ordinary_writes_do_not_grant_replacement() {
    let stub = fixture(POLICY, "writer-a");
    let (_, digest) = change(&stub);
    let out = apply(&stub, &digest);
    assert!(out.stdout.contains("identity_operation_denied"));
    assert_ne!(out.code, 0);
    assert!(!calls(&stub).contains("--input"));
    assert!(!stub.tempdir.path().join("sent").exists());
}
