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
fn pattern_missing_fields_legacy_checks_and_unknowns_never_write() {
    let stub = fixture(POLICY, "writer-a");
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
    let stub = fixture(POLICY, "writer-a");
    let (_, digest) = change(&stub);
    let mut before = node();
    before["isAdminEnforced"] = json!(false);
    write(&stub, "node", json!({"data":{"node":before}}));
    assert!(apply(&stub, &digest).stdout.contains("protection_stale"));
    for path in [
        "/repository/nameWithOwner",
        "/__typename",
        "/requiredStatusChecks/0/app",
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
    for mode in ["mismatch", "lost", "partial", "unverified"] {
        let stub = fixture(POLICY, "writer-a").env("ACK", mode);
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
    }
}
#[test]
fn simultaneous_principals_bind_every_request_payload_and_audit() {
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for (principal, actor) in [("writer-a", "account-a"), ("writer-b", "account-b")] {
            let barrier = &barrier;
            scope.spawn(move || {
                let stub = fixture(POLICY, principal).env("FORGE_CLI_RATE_LIMIT_GATE", "on");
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
                            "api_write"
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
    let stub = fixture(POLICY, "writer-a");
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
