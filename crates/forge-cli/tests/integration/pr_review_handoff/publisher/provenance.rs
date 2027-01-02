use super::*;
use pretty_assertions::assert_eq;

fn verify_reads(stub: &StubEnv, case: &str, expected: &str, failures: &mut Vec<String>) {
    let merge = run_forge_cli(
        stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "--dry-run",
            "pr",
            "merge",
            "7",
        ],
    );
    for (reader, output) in [
        ("check", check(stub, HEAD)),
        ("inspect", inspect_handoff(stub)),
        ("ownership-only", inspection::ownership(stub)),
        ("merge preview", merge),
    ] {
        let result = parse_envelope(&output.stdout);
        let exit = if expected == "review_state_conflict" {
            65
        } else {
            69
        };
        if output.code != exit || result["error"]["code"] != expected {
            failures.push(format!(
                "{case} {reader} expected {exit} {expected}, got {} status={} error={}",
                output.code, result["data"]["status"], result["error"]["code"]
            ));
        }
    }
}

#[test]
fn ownership_provenance_across_an_edited_observation() {
    let mut failures = Vec::new();
    let rows = records(handoff(None), Some(HEAD));
    let mut middle = rows[1].clone();
    middle.generation = 2;
    middle.previous_digest = Some(rows[1].record_digest.clone());
    middle.record_digest = middle.compute_digest().unwrap();
    let [mut revocation, _] = ownership_records();
    revocation.generation = 3;
    revocation.previous_digest = Some(middle.record_digest.clone());
    revocation.record_digest = revocation.compute_digest().unwrap();
    for require in [false, true] {
        for evidence in ["allowed", "missing", "denied", "unusable"] {
            let stub = second_publisher(
                &revocation,
                require,
                if evidence == "unusable" {
                    "allowed"
                } else {
                    evidence
                },
            );
            let path = stub.tempdir.path().join("publisher-ledger.json");
            let mut ledger: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let comments = &mut ledger["data"]["repository"]["pullRequest"]["comments"];
            comments["nodes"].as_array_mut().unwrap().insert(
                2,
                json!({
                    "author":{"login":"next-app[bot]"}, "authorAssociation":"NONE",
                    "fullDatabaseId":FIRST_COMMENT + 3, "body":middle.marker().unwrap(),
                    "createdAt":"2026-07-20T12:00:02Z", "lastEditedAt":"2026-07-20T12:00:04Z"
                }),
            );
            comments["totalCount"] = json!(4);
            fs::write(path, ledger.to_string()).unwrap();
            if evidence == "unusable" {
                change_identity(&stub, Value::Null, json!({"id":202}));
            }
            let expected = if evidence == "allowed" {
                "review_state_conflict"
            } else {
                "review_publisher_unavailable"
            };
            verify_reads(
                &stub,
                &format!("require={require} {evidence}"),
                expected,
                &mut failures,
            );
        }
    }
    assert!(
        failures.is_empty(),
        "assertion failed: {}",
        failures.join("\n")
    );
}

fn change_identity(stub: &StubEnv, user: Value, app: Value) {
    let path = stub.tempdir.path().join("publisher-rest.json");
    let mut rest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    rest[2]["user"] = user;
    rest[2]["performed_via_github_app"] = app;
    fs::write(path, rest.to_string()).unwrap();
}

#[test]
fn ownership_provenance_requires_the_listed_actor_and_app_together() {
    let mut failures = Vec::new();
    for marker in ownership_records() {
        for require in [false, true] {
            for (kind, app) in [("Bot", Some(203)), ("Bot", None), ("User", Some(202))] {
                let stub = second_publisher(&marker, require, "allowed");
                if kind == "User" {
                    let path = stub
                        .tempdir
                        .path()
                        .join("xdg-config/forge-cli/identity.toml");
                    let policy = fs::read_to_string(&path).unwrap();
                    let (binding, apps) = policy.split_once("[[review_handoff_publishers").unwrap();
                    fs::write(
                        path,
                        format!(
                            "{binding}user_actor_ids = [104]\n[[review_handoff_publishers{apps}"
                        ),
                    )
                    .unwrap();
                }
                let actor = if kind == "User" { 104 } else { 102 };
                change_identity(
                    &stub,
                    json!({"id":actor, "type":kind}),
                    json!(app.map(|id| json!({"id":id}))),
                );
                verify_reads(
                    &stub,
                    &format!("{} require={require} {kind} {app:?}", marker.payload.kind()),
                    "review_publisher_unavailable",
                    &mut failures,
                );
            }
        }
    }
    assert!(
        failures.is_empty(),
        "assertion failed: {}",
        failures.join("\n")
    );
}

#[test]
fn ownership_provenance_beside_an_observation() {
    let mut failures = Vec::new();
    let state = review_state::observe_review_loop(None, HEAD, &[])
        .unwrap()
        .state;
    let observation = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        0,
        None,
        ReviewStatePayload::ReviewLoop { state },
    )
    .unwrap();
    for bound in [false, true] {
        let mut assignment = records(handoff(None), None).remove(0);
        if !bound {
            assignment.generation = 1;
            assignment.previous_digest = Some(observation.record_digest.clone());
            assignment.record_digest = assignment.compute_digest().unwrap();
        }
        let stub = publisher_fixture(&[observation.clone(), assignment], REPOSITORY, |_, _| {});
        let root = stub.tempdir.path();
        let path = root.join("publisher-ledger.json");
        let mut ledger: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let extra = &mut ledger["data"]["repository"]["pullRequest"]["comments"]["nodes"][1];
        extra["authorAssociation"] = json!("NONE");
        extra["author"]["login"] = json!("other");
        fs::write(path, ledger.to_string()).unwrap();
        if bound {
            install_policy(&stub, false);
            fs::write(root.join("publisher-rest.json"), "[]").unwrap();
        }
        for (reader, output) in [
            ("inspect", inspect_handoff(&stub)),
            ("ownership-only", inspection::ownership(&stub)),
        ] {
            let result = parse_envelope(&output.stdout);
            if output.code != 69 || result["error"]["code"] != "review_publisher_unavailable" {
                failures.push(format!(
                    "bound={bound} {reader} exit {} status={} error={}",
                    output.code, result["data"]["status"], result["error"]["code"]
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "assertion failed: {}",
        failures.join("\n")
    );
}

#[test]
fn verified_detached_ownership_conflicts_while_an_outsider_has_no_effect() {
    let mut failures = Vec::new();
    for mut marker in ownership_records() {
        marker.previous_digest = Some(sha256_digest(b"unrelated"));
        marker.record_digest = marker.compute_digest().unwrap();
        let verified = second_publisher(&marker, true, "allowed");
        verify_reads(
            &verified,
            marker.payload.kind(),
            "review_state_conflict",
            &mut failures,
        );
        let outsider = second_publisher(&marker, true, "outsider");
        for output in [check(&outsider, HEAD), inspect_handoff(&outsider)] {
            assert_eq!(output.code, 0, "{}", output.stdout);
            assert_eq!(parse_envelope(&output.stdout)["data"]["status"], "reviewed");
        }
    }
    assert!(
        failures.is_empty(),
        "assertion failed: {}",
        failures.join("\n")
    );
}

#[test]
fn ownership_provenance_after_assignment_ends() {
    let mut failures = Vec::new();
    for reason in [Some("publisher-unavailable"), Some("reviewer-closed"), None] {
        let mut rows = records(handoff(None), None);
        let mut ending = handoff(reason);
        ending.surrendered = reason.is_none();
        let mut next = handoff(None);
        next.assignment_generation = ending.assignment_generation + 1;
        for handoff in [ending, next] {
            rows.push(
                ReviewStateRecord::new(
                    "acme/widgets",
                    7,
                    HEAD,
                    rows.len() as u64,
                    Some(rows.last().unwrap().record_digest.clone()),
                    ReviewStatePayload::ReviewHandoff { handoff },
                )
                .unwrap(),
            );
        }
        let ended = publisher_fixture(&rows[..2], REPOSITORY, |_, _| {});
        let output = inspect_handoff(&ended);
        assert_eq!(output.code, 0, "{}", output.stdout);
        let data = &parse_envelope(&output.stdout)["data"];
        assert_eq!(
            data["status"],
            if reason.is_some() {
                "returned-to-coordinator"
            } else {
                "surrendered"
            }
        );
        assert_eq!(
            data["publisher_provenance"]["records"][1]["record_digest"],
            rows[1].record_digest
        );

        let stub = publisher_fixture(&rows, REPOSITORY, |_, _| {});
        let path = stub.tempdir.path().join("publisher-ledger.json");
        let mut ledger: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let extra = &mut ledger["data"]["repository"]["pullRequest"]["comments"]["nodes"][2];
        extra["authorAssociation"] = json!("NONE");
        extra["author"]["login"] = json!("other");
        fs::write(path, ledger.to_string()).unwrap();
        for output in [inspect_handoff(&stub), inspection::ownership(&stub)] {
            let result = parse_envelope(&output.stdout);
            if output.code != 69 || result["error"]["code"] != "review_publisher_unavailable" {
                failures.push(format!(
                    "{reason:?} exit {} status={} error={}",
                    output.code, result["data"]["status"], result["error"]["code"]
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "assertion failed: {}",
        failures.join("\n")
    );
}
