use super::*;
use pretty_assertions::assert_eq;

fn desired() -> Value {
    let mut rule = current();
    for key in ["id", "source", "source_type"] {
        rule.as_object_mut().unwrap().remove(key);
    }
    rule["rules"] = json!([{"type":"required_status_checks","parameters":{"strict_required_status_checks_policy":true,"do_not_enforce_on_create":false,"required_status_checks":[{"context":"unit","integration_id":42}]}}]);
    rule["bypass_actors"] = json!([{"actor_type":"Team","actor_id":12,"bypass_mode":"always"}]);
    rule
}
fn setup(stub: &StubEnv, before: &Value, input: &Value) -> String {
    let dir = stub.tempdir.path();
    fs::write(dir.join("current"), before.to_string()).unwrap();
    fs::write(dir.join("file"), input.to_string()).unwrap();
    let get = invoke(stub, &["ruleset", "get", "7"]);
    assert_eq!(get.code, 0, "{get:?}");
    parse_envelope(&get.stdout)["data"]["digest"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn apply(stub: &StubEnv, digest: &str) -> CmdOutput {
    invoke(
        stub,
        &[
            "ruleset",
            "replace",
            "7",
            "--file",
            "file",
            "--expected-digest",
            digest,
        ],
    )
}
fn response(mut rule: Value) -> Value {
    rule["source"] = json!("example/widget");
    rule["source_type"] = json!("Repository");
    rule["id"] = json!(7);
    rule["updated_at"] = json!("later");
    rule
}
#[test]
fn stale_digest() {
    let stub = fixture(&with_protection(), "writer-a");
    let digest = setup(&stub, &current(), &desired());
    let mut changed = current();
    changed["enforcement"] = json!("disabled");
    fs::write(stub.tempdir.path().join("current"), changed.to_string()).unwrap();
    let out = apply(&stub, &digest);
    assert!(out.stdout.contains("protection_stale"));
    assert_ne!(out.code, 0);
    assert!(!calls(&stub).contains("PUT"));
}
#[test]
fn hidden_fields() {
    let stub = fixture(&with_protection(), "writer-a");
    let mut rule = current();
    rule.as_object_mut().unwrap().remove("bypass_actors");
    let out = apply(&stub, &setup(&stub, &rule, &desired()));
    assert!(out.stdout.contains("protection_unreadable"));
    assert_ne!(out.code, 0);
    assert!(!calls(&stub).contains("PUT"));
}
#[test]
fn inherited_ruleset() {
    let stub = fixture(&with_protection(), "writer-a");
    let mut rule = current();
    rule["source_type"] = json!("Organization");
    rule["source"] = json!("example");
    let out = apply(&stub, &setup(&stub, &rule, &desired()));
    assert!(out.stdout.contains("ruleset_inherited"));
    assert_ne!(out.code, 0);
    assert!(!calls(&stub).contains("PUT"));
}
#[test]
fn missing_write_scope() {
    let stub = fixture(
        &POLICY.replace("'api_read','api_write'", "'api_read'"),
        "writer-a",
    );
    let digest = setup(&stub, &current(), &desired());
    let preview = invoke(
        &stub,
        &["ruleset", "replace", "7", "--file", "file", "--dry-run"],
    );
    assert_eq!(preview.code, 0, "{preview:?}");
    let out = apply(&stub, &digest);
    assert!(out.stdout.contains("identity_operation_denied"));
    assert_ne!(out.code, 0);
    assert!(!calls(&stub).contains("PUT"));
}
#[test]
fn readback_mismatch() {
    for pointer in [
        "/enforcement",
        "/bypass_actors/0/actor_id",
        "/rules/0/parameters/required_status_checks/0/integration_id",
        "/rules/0/parameters/required_status_checks/0/context",
    ] {
        let stub = fixture(&with_protection(), "writer-a");
        let mut actual = response(desired());
        let field = actual.pointer_mut(pointer).unwrap();
        *field = if field.is_number() {
            json!(77)
        } else {
            json!("disabled")
        };
        fs::write(stub.tempdir.path().join("after"), actual.to_string()).unwrap();
        let digest = setup(&stub, &current(), &desired());
        let out = apply(&stub, &digest);
        assert!(out.stdout.contains("protection_readback_mismatch"));
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains(&digest));
        assert!(out.stdout.contains("observed_digest"));
        assert_eq!(calls(&stub).matches("PUT").count(), 1);
    }
}
#[test]
fn preview_noop_and_verified_write() {
    let stub = fixture(&with_protection(), "writer-a");
    let digest = setup(&stub, &current(), &desired());
    let preview = invoke(
        &stub,
        &["ruleset", "replace", "7", "--file", "file", "--dry-run"],
    );
    assert_eq!(preview.code, 0, "{preview:?}");
    let data = &parse_envelope(&preview.stdout)["data"];
    assert_eq!(data["changed"], false);
    assert_eq!(data["after"], desired());
    assert_eq!(data["before"]["rules"], current()["rules"]);
    assert_eq!(data["digest"], digest);
    assert!(!calls(&stub).contains("PUT"));
    fs::write(
        stub.tempdir.path().join("after"),
        response(desired()).to_string(),
    )
    .unwrap();
    let out = apply(&stub, &digest);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(parse_envelope(&out.stdout)["data"]["changed"], true);
    assert_eq!(
        serde_json::from_str::<Value>(
            &fs::read_to_string(stub.tempdir.path().join("sent")).unwrap()
        )
        .unwrap(),
        desired()
    );
    let log = calls(&stub);
    let rows: Vec<_> = log.lines().collect();
    assert_eq!(rows.len(), 5);
    assert!(rows[3].contains("rulesets/7 --method PUT"));
    assert!(rows[4].contains("rulesets/7?"));
    let noop = apply(&stub, data["desired_digest"].as_str().unwrap());
    assert_eq!(noop.code, 0, "{noop:?}");
    assert_eq!(parse_envelope(&noop.stdout)["data"]["changed"], false);
    assert_eq!(calls(&stub).matches("PUT").count(), 1);
}
#[test]
fn malformed_or_incomplete_files_never_write() {
    let stub = fixture(&with_protection(), "writer-a");
    for pointer in [
        "/bypass_actors",
        "/conditions",
        "/enforcement",
        "/rules/0/parameters/required_status_checks",
        "/rules/0/parameters/required_status_checks/0/context",
    ] {
        let mut bad = desired();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        bad.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(key);
        let out = apply(&stub, &setup(&stub, &current(), &bad));
        assert!(out.stdout.contains("protection_invalid"), "{out:?}");
    }
    let mut bad = desired();
    bad["rules"][0]["parameters"]["unknown"] = json!(true);
    assert!(
        apply(&stub, &setup(&stub, &current(), &bad))
            .stdout
            .contains("protection_invalid")
    );
    assert!(!calls(&stub).contains("PUT"));
}
#[test]
fn uncertain_write_is_never_replayed() {
    for mode in ["lost", "throttle"] {
        let policy = with_protection().replace(
            "[principals.writer-a]",
            "[principals.writer-a]\nread_fallback='writer-b'",
        );
        let stub = fixture(&policy, "writer-a")
            .env("ACK", mode)
            .env("FORGE_CLI_RATE_LIMIT_GATE", "on");
        let digest = setup(&stub, &current(), &desired());
        let out = apply(&stub, &digest);
        assert!(out.stdout.contains("protection_outcome_unknown"), "{out:?}");
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains("desired_digest") && out.stdout.contains(&digest));
        assert_eq!(calls(&stub).matches("PUT").count(), 1);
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
fn caller_bypass_mode_is_metadata_but_hidden_actors_are_explicit() {
    let stub = fixture(&with_protection(), "writer-a");
    let digest = setup(&stub, &current(), &desired());
    let mut rule = current();
    rule["current_user_can_bypass"] = json!("never");
    assert_eq!(setup(&stub, &rule, &desired()), digest);
    rule.as_object_mut().unwrap().remove("bypass_actors");
    setup(&stub, &rule, &desired());
    let get = invoke(&stub, &["ruleset", "get", "7"]);
    assert_eq!(
        parse_envelope(&get.stdout)["data"]["bypass_actors_visible"],
        false
    );
}

#[test]
fn absent_digest_and_partial_verification_are_refused() {
    let stub = fixture(&with_protection(), "writer-a");
    let digest = setup(&stub, &current(), &desired());
    let no_digest = invoke(&stub, &["ruleset", "replace", "7", "--file", "file"]);
    assert_ne!(no_digest.code, 0);
    assert!(!calls(&stub).contains("PUT"));
    let mut partial = response(desired());
    partial.as_object_mut().unwrap().remove("bypass_actors");
    fs::write(stub.tempdir.path().join("after"), partial.to_string()).unwrap();
    let out = apply(&stub, &digest);
    assert_ne!(out.code, 0);
    assert!(
        out.stdout.contains("protection_readback_unverified"),
        "{out:?}"
    );
    assert!(out.stdout.contains(&digest) && out.stdout.contains("desired_digest"));
    assert_eq!(calls(&stub).matches("PUT").count(), 1);
}

#[test]
fn non_existent_and_inaccessible_rulesets_never_become_writes() {
    for status in ["403", "404"] {
        let stub = fixture(&with_protection(), "writer-a").env("DENIED", status);
        fs::write(stub.tempdir.path().join("file"), desired().to_string()).unwrap();
        let out = apply(&stub, &"0".repeat(64));
        assert_ne!(out.code, 0);
        assert!(out.stdout.contains("protection_unknown"));
        assert!(!calls(&stub).contains("PUT"));
    }
}

#[test]
fn reordered_checks_are_equivalent_after_replacement() {
    let mut plan = desired();
    plan["rules"][0]["parameters"]["required_status_checks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"context":"lint","integration_id":1}));
    let mut observed = response(plan.clone());
    observed["rules"][0]["parameters"]["required_status_checks"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let stub = fixture(&with_protection(), "writer-a");
    fs::write(stub.tempdir.path().join("after"), observed.to_string()).unwrap();
    let digest = setup(&stub, &current(), &plan);
    let out = apply(&stub, &digest);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(calls(&stub).matches("PUT").count(), 1);
}

#[test]
fn optional_fields_round_trip_without_inventing_defaults() {
    let checks = json!({"type":"required_status_checks","parameters":{"strict_required_status_checks_policy":true,"required_status_checks":[{"context":"test"}]}});
    let review = json!({"type":"pull_request","parameters":{"required_approving_review_count":1,"require_last_push_approval":false,"dismiss_stale_reviews_on_push":true,"require_code_owner_review":true,"required_review_thread_resolution":false}});
    let mut extended = review.clone();
    extended["parameters"]["allowed_merge_methods"] = json!(["squash"]);
    extended["parameters"]["dismissal_restriction"] = json!({"allowed_actors":[],"enabled":false});
    extended["parameters"]["require_extra_approval_for_unattributed_changes"] = json!(true);
    extended["parameters"]["required_reviewers"] = json!([]);
    for (target, rules) in [
        ("branch", json!([checks, review])),
        (
            "branch",
            json!([checks,extended,{"type":"required_signatures"}]),
        ),
        ("tag", json!([{"type":"update"},{"type":"deletion"}])),
    ] {
        let stub = fixture(&with_protection(), "writer-a");
        let mut plan = desired();
        plan["target"] = json!(target);
        plan["rules"] = rules;
        if target == "tag" {
            plan["conditions"]["ref_name"]["include"] = json!(["refs/tags/v*"]);
        }
        let before = response(plan.clone());
        let old = setup(&stub, &before, &plan);
        let get = invoke(&stub, &["ruleset", "get", "7"]);
        assert_eq!(parse_envelope(&get.stdout)["data"]["ruleset"], before);
        let noop = apply(&stub, &old);
        assert!(noop.code == 0);
        assert_eq!(parse_envelope(&noop.stdout)["data"]["changed"], false);
        plan["name"] = json!("new policy");
        assert_eq!(setup(&stub, &before, &plan), old);
        let preview = invoke(
            &stub,
            &["ruleset", "replace", "7", "--dry-run", "--file", "file"],
        );
        assert_eq!(preview.code, 0, "{preview:?}");
        assert_eq!(parse_envelope(&preview.stdout)["data"]["after"], plan);
        assert!(!calls(&stub).contains("PUT"));
        fs::write(
            stub.tempdir.path().join("after"),
            response(plan.clone()).to_string(),
        )
        .unwrap();
        let out = apply(&stub, &old);
        assert_eq!(out.code, 0, "{out:?}");
        assert_eq!(calls(&stub).matches("PUT").count(), 1);
        assert_eq!(
            serde_json::from_str::<Value>(
                &fs::read_to_string(stub.tempdir.path().join("sent")).unwrap()
            )
            .unwrap(),
            plan
        );
        let mut explicit = before.clone();
        if target == "tag" {
            explicit["rules"][0]["parameters"] = json!({"update_allows_fetch_and_merge":false});
        } else {
            explicit["rules"][0]["parameters"]["required_status_checks"][0]["integration_id"] =
                json!(42);
        }
        assert_ne!(
            setup(&fixture(&with_protection(), "writer-a"), &explicit, &plan),
            old
        );
    }
}
#[test]
fn null_optional_values_are_not_omissions() {
    let stub = fixture(&with_protection(), "writer-a");
    for rule in [
        json!({"type":"update","parameters":null}),
        json!({"type":"required_status_checks","parameters":{"strict_required_status_checks_policy":true,"required_status_checks":[{"context":"test","integration_id":null}]}}),
    ] {
        let mut bad = desired();
        bad["rules"] = json!([rule]);
        let out = apply(&stub, &setup(&stub, &current(), &bad));
        assert!(out.stdout.contains("protection_invalid"));
        assert!(!calls(&stub).contains("PUT"));
    }
}

#[test]
fn identity_change_after_read_cannot_authorize_a_write() {
    let stub = fixture(&with_protection(), "writer-a");
    let digest = setup(&stub, &current(), &desired());
    let other = with_protection()
        .replace("expected_login='account-a'", "expected_login='account-b'")
        .replace("credential='a'", "credential='b'");
    fs::write(stub.tempdir.path().join("changed-policy"), other).unwrap();
    let out = apply(&stub, &digest);
    assert_ne!(out.code, 0);
    assert!(out.stdout.contains("identity_changed"), "{out:?}");
    assert!(!calls(&stub).contains("PUT"));
}

#[test]
fn optional_field_drift_is_a_readable_mismatch() {
    let reviews = json!({"type":"pull_request","parameters":{"allowed_merge_methods":["squash"],"required_approving_review_count":1,"require_last_push_approval":false,"dismiss_stale_reviews_on_push":true,"require_code_owner_review":true,"required_review_thread_resolution":false}});
    let mut extended = reviews.clone();
    extended["parameters"]["dismissal_restriction"] = json!({"allowed_actors":[],"enabled":false});
    extended["parameters"]["require_extra_approval_for_unattributed_changes"] = json!(true);
    extended["parameters"]["required_reviewers"] = json!([]);
    for (input, actual) in [
        (reviews, extended),
        (
            json!({"type":"update","parameters":{"update_allows_fetch_and_merge":false}}),
            json!({"type":"update"}),
        ),
    ] {
        let stub = fixture(&with_protection(), "writer-a");
        let mut plan = desired();
        plan["rules"] = json!([input]);
        let mut after = response(plan.clone());
        after["rules"] = json!([actual]);
        fs::write(stub.tempdir.path().join("after"), after.to_string()).unwrap();
        let out = apply(&stub, &setup(&stub, &current(), &plan));
        assert!(out.stdout.contains("protection_readback_mismatch"));
        assert_ne!(out.code, 0);
        assert_eq!(calls(&stub).matches("PUT").count(), 1);
    }
}

#[test]
fn ordinary_writes_do_not_grant_replacement() {
    let stub = fixture(POLICY, "writer-a");
    let digest = setup(&stub, &current(), &desired());
    fs::write(
        stub.tempdir.path().join("after"),
        response(desired()).to_string(),
    )
    .unwrap();
    let out = apply(&stub, &digest);
    assert!(out.stdout.contains("identity_operation_denied"));
    assert_ne!(out.code, 0);
    assert!(!calls(&stub).contains("PUT"));
    assert!(!stub.tempdir.path().join("sent").exists());
}

#[test]
fn ruleset_write_is_audited_without_general_write_access() {
    let stub = fixture(
        &POLICY.replace("'api_write'", "'protection_write'"),
        "writer-a",
    );
    let digest = setup(&stub, &current(), &desired());
    let dir = stub.tempdir.path();
    fs::write(dir.join("after"), response(desired()).to_string()).unwrap();
    let out = apply(&stub, &digest);
    assert_eq!(out.code, 0, "{out:?}");
    assert_eq!(calls(&stub).matches("PUT").count(), 1);
    let audit = fs::read_to_string(dir.join("xdg-state/forge-cli/identity-audit.jsonl")).unwrap();
    let operations: Vec<_> = audit
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["outcome"] == "execution_succeeded")
        .map(|row| row["operation"].clone())
        .collect();
    assert_eq!(
        operations,
        ["api_read", "api_read", "protection_write", "api_read"]
    );
}
