use super::super::{ReviewStatePayload, assert_refusal, check, inspection};
use super::*;
use pretty_assertions::assert_eq;
use review_state::{coordinator_transfer::Transfer, sha256_digest};

fn ownership_records() -> [ReviewStateRecord; 2] {
    let rows = records(handoff(Some("reviewer-closed")), Some(HEAD));
    let transfer = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        2,
        Some(rows[1].record_digest.clone()),
        ReviewStatePayload::ReviewCoordinatorTransfer {
            transfer: Transfer {
                old_coordinator_digest: handoff(None).coordinator_digest,
                new_coordinator_digest: sha256_digest(b"successor"),
            },
        },
    )
    .unwrap()
    .with_assignment_generation(Some(1))
    .unwrap();
    [rows[2].clone(), transfer]
}

fn second_publisher(marker: &ReviewStateRecord, require: bool, evidence: &str) -> StubEnv {
    // Bind the passing review to the first assignment, before the new App acts.
    let rows = records(handoff(None), Some(HEAD));
    let stub = publisher_fixture(&rows, REPOSITORY, |_, _| {});
    install_publishers(
        &stub,
        require,
        r#"
[[review_handoff_publishers."github.com/acme/widgets".allow]]
actor_id = 101
app_id = 201
[[review_handoff_publishers."github.com/acme/widgets".allow]]
actor_id = 102
app_id = 202"#,
    );
    let root = stub.tempdir.path();
    let path = root.join("publisher-ledger.json");
    let mut ledger: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let comments = &mut ledger["data"]["repository"]["pullRequest"]["comments"];
    let body = marker.marker().unwrap();
    let time = "2026-07-20T12:00:03Z";
    let id = FIRST_COMMENT + 2;
    comments["nodes"].as_array_mut().unwrap().push(json!({
        "fullDatabaseId": id.to_string(), "author": {"login": "next-app[bot]"},
        "authorAssociation": "NONE", "createdAt": time, "lastEditedAt": null, "body": body
    }));
    comments["totalCount"] = json!(3);
    fs::write(path, ledger.to_string()).unwrap();
    match evidence {
        "missing" => (),
        "denied" => fs::write(root.join("deny-publisher-read"), "").unwrap(),
        "allowed" | "outsider" => {
            let path = root.join("publisher-rest.json");
            let mut rest: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let actor = if evidence == "allowed" { 102 } else { 103 };
            rest.push(json!({
                "id": id, "user": {"id": actor, "login": "next-app[bot]", "type": "Bot"},
                "performed_via_github_app": {"id": 202},
                "created_at": time, "updated_at": time, "body": body
            }));
            fs::write(path, json!(rest).to_string()).unwrap();
        }
        _ => unreachable!(),
    }
    stub
}

#[test]
fn linked_ownership_needs_second_publisher_evidence_on_every_read() {
    let rows = records(handoff(None), Some(HEAD));
    let mut failures = Vec::new();
    for marker in ownership_records() {
        for require in [false, true] {
            for evidence in ["missing", "denied"] {
                let stub = second_publisher(&marker, require, evidence);
                let findings = stub.tempdir.path().join("clean.json");
                fs::write(&findings, "[]").unwrap();
                let run = |args: &[&str]| {
                    let mut cmd = vec![
                        "--provider",
                        "github",
                        "--repo",
                        "acme/widgets",
                        "--format",
                        "json",
                    ];
                    cmd.extend_from_slice(args);
                    run_forge_cli(&stub, &cmd)
                };
                for (reader, out) in [
                    ("check", check(&stub, HEAD)),
                    ("inspect", inspect_handoff(&stub)),
                    ("ownership-only", inspection::ownership(&stub)),
                    (
                        "observe",
                        run(&[
                            "pr",
                            "review-loop",
                            "observe",
                            "7",
                            "--expected-head",
                            HEAD,
                            "--auto-state",
                            "--findings-file",
                            findings.to_str().unwrap(),
                        ]),
                    ),
                    ("merge", run(&["--dry-run", "pr", "merge", "7"])),
                    (
                        "recover",
                        run(&[
                            "--dry-run",
                            "pr",
                            "review-handoff",
                            "recover",
                            "7",
                            "--expected-head",
                            HEAD,
                            "--expected-state",
                            &rows[1].record_digest,
                            "--reason",
                            "reviewer-closed",
                        ]),
                    ),
                ] {
                    let result = parse_envelope(&out.stdout);
                    if out.code != 69 || result["error"]["code"] != "review_publisher_unavailable" {
                        failures.push(format!(
                            "{} {evidence} require={require} {reader}: exit {} status={} error={}",
                            marker.payload.kind(),
                            out.code,
                            result["data"]["status"],
                            result["error"]["code"]
                        ));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "expected exit 69 review_publisher_unavailable:\n{}",
        failures.join("\n")
    );
}

#[test]
fn verified_second_publisher_updates_ownership() {
    let [revocation, transfer] = ownership_records();
    for require in [false, true] {
        let stub = second_publisher(&revocation, require, "allowed");
        for out in [inspect_handoff(&stub), inspection::ownership(&stub)] {
            assert_eq!(out.code, 0, "{}", out.stdout);
            let view = &parse_envelope(&out.stdout)["data"];
            assert_eq!(view["state_tip_digest"], revocation.record_digest);
            assert_eq!(view["handoff"]["assignment_generation"], 2);
            assert_eq!(view["status"], "returned-to-coordinator");
        }
        assert_refusal(&check(&stub, HEAD), 69, "designated_reviewer_unavailable");
        let stub = second_publisher(&transfer, require, "allowed");
        for out in [
            inspect_handoff(&stub),
            inspection::ownership(&stub),
            check(&stub, HEAD),
        ] {
            assert_eq!(out.code, 0, "{}", out.stdout);
            let view = &parse_envelope(&out.stdout)["data"];
            assert_eq!(view["state_tip_digest"], transfer.record_digest);
            assert_eq!(
                view["handoff"]["coordinator_digest"],
                sha256_digest(b"successor")
            );
            assert_eq!(view["handoff"]["assignment_generation"], 1);
        }
    }
}

#[test]
fn outsider_or_unlinked_marker_preserves_review_under_policy() {
    let rows = records(handoff(None), Some(HEAD));
    for mut marker in ownership_records() {
        for case in ["outsider", "invalid digest", "unlinked"] {
            let evidence = match case {
                "outsider" => "outsider",
                "invalid digest" => {
                    marker.record_digest = sha256_digest(b"invalid");
                    "missing"
                }
                _ => {
                    marker.previous_digest = Some(sha256_digest(b"unrelated"));
                    marker.record_digest = marker.compute_digest().unwrap();
                    "missing"
                }
            };
            let stub = second_publisher(&marker, true, evidence);
            for out in [inspect_handoff(&stub), check(&stub, HEAD)] {
                if case == "unlinked" {
                    assert_refusal(&out, 69, "review_publisher_unavailable");
                    continue;
                }
                assert_eq!(out.code, 0, "{case}: {}", out.stdout);
                let view = &parse_envelope(&out.stdout)["data"];
                assert_eq!(view["state_tip_digest"], rows[1].record_digest);
                assert_eq!(view["status"], "reviewed");
            }
        }
    }
}

fn edit_second_marker(stub: &StubEnv) {
    let root = stub.tempdir.path();
    let edited = json!("2026-07-20T12:00:04Z");
    let path = root.join("publisher-ledger.json");
    let mut ledger: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    ledger["data"]["repository"]["pullRequest"]["comments"]["nodes"][2]["lastEditedAt"] =
        edited.clone();
    fs::write(path, ledger.to_string()).unwrap();

    let path = root.join("publisher-rest.json");
    let mut rest: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    if let Some(row) = rest.get_mut(2) {
        row["updated_at"] = edited;
        fs::write(path, json!(rest).to_string()).unwrap();
    }
}

fn ownership_readers(
    stub: &StubEnv,
    tip: &str,
) -> [(&'static str, crate::integration::support::CmdOutput); 6] {
    let findings = stub.tempdir.path().join("clean.json");
    fs::write(&findings, "[]").unwrap();
    let run = |args: &[&str]| {
        let mut cmd = vec![
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
        ];
        cmd.extend_from_slice(args);
        run_forge_cli(stub, &cmd)
    };
    [
        ("check", check(stub, HEAD)),
        ("inspect", inspect_handoff(stub)),
        ("ownership-only", inspection::ownership(stub)),
        (
            "observe",
            run(&[
                "pr",
                "review-loop",
                "observe",
                "7",
                "--expected-head",
                HEAD,
                "--auto-state",
                "--findings-file",
                findings.to_str().unwrap(),
            ]),
        ),
        ("merge", run(&["--dry-run", "pr", "merge", "7"])),
        (
            "recover",
            run(&[
                "--dry-run",
                "pr",
                "review-handoff",
                "recover",
                "7",
                "--expected-head",
                HEAD,
                "--expected-state",
                tip,
                "--reason",
                "reviewer-closed",
            ]),
        ),
    ]
}

#[test]
fn outsider_edits_preserve_the_review_on_every_read() {
    let rows = records(handoff(None), Some(HEAD));
    let tip = &rows[1].record_digest;
    let mut failures = Vec::new();
    for marker in ownership_records() {
        for require in [false, true] {
            for edited in [false, true] {
                let stub = second_publisher(&marker, require, "outsider");
                if edited {
                    edit_second_marker(&stub);
                }
                for (reader, out) in ownership_readers(&stub, tip) {
                    let result = parse_envelope(&out.stdout);
                    let view = &result["data"];
                    let passed = match reader {
                        // The fixture's writer is not the reviewer. This check follows replay.
                        "observe" => {
                            out.code == 65 && result["error"]["code"] == "review_writer_conflict"
                        }
                        "merge" | "recover" => out.code == 0 && result["ok"] == true,
                        _ => {
                            let status = if reader == "ownership-only" {
                                "assigned"
                            } else {
                                "reviewed"
                            };
                            let provenance = &view["publisher_provenance"]["records"];
                            out.code == 0
                                && (reader == "check"
                                    || provenance
                                        .as_array()
                                        .is_some_and(|records| records.len() == 2))
                                && view["status"] == status
                                && view["state_tip_digest"] == *tip
                                && view["handoff"]["assignment_generation"] == 1
                                && view["handoff"]["coordinator_digest"]
                                    == handoff(None).coordinator_digest
                        }
                    };
                    if !passed {
                        failures.push(format!("{} require={require} edited={edited} {reader}: exit {} status={} error={}",
                            marker.payload.kind(), out.code, view["status"], result["error"]["code"]));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "expected outsider markers to preserve the reviewed ledger:\n{}",
        failures.join("\n")
    );
}

#[test]
fn linked_edits_require_evidence_of_an_outsider_on_every_read() {
    let rows = records(handoff(None), Some(HEAD));
    for marker in ownership_records() {
        for require in [false, true] {
            for evidence in ["missing", "denied", "allowed"] {
                let stub = second_publisher(&marker, require, evidence);
                edit_second_marker(&stub);
                for (reader, out) in ownership_readers(&stub, &rows[1].record_digest) {
                    let result = parse_envelope(&out.stdout);
                    assert_eq!(
                        (out.code, result["error"]["code"].as_str()),
                        (69, Some("review_publisher_unavailable")),
                        "{} require={require} {evidence} {reader}: {}",
                        marker.payload.kind(),
                        out.stdout
                    );
                }
            }
        }
    }
}

#[test]
fn an_edit_cannot_be_verified_by_an_older_rest_snapshot() {
    for marker in ownership_records() {
        let stub = second_publisher(&marker, false, "allowed");
        let path = stub.tempdir.path().join("publisher-rest.json");
        let original = fs::read(&path).unwrap();
        edit_second_marker(&stub);
        fs::write(path, original).unwrap();
        assert_refusal(&check(&stub, HEAD), 69, "review_publisher_unavailable");
    }
}

#[test]
fn an_edited_marker_without_a_rest_actor_cannot_be_classified_as_unrelated() {
    for marker in ownership_records() {
        let stub = second_publisher(&marker, false, "outsider");
        edit_second_marker(&stub);
        let path = stub.tempdir.path().join("publisher-rest.json");
        let mut rest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        rest[2]["user"] = Value::Null;
        fs::write(path, rest.to_string()).unwrap();
        assert_refusal(&check(&stub, HEAD), 69, "review_publisher_unavailable");
    }
}

#[path = "readers.rs"]
mod readers;

#[path = "provenance.rs"]
mod provenance;
