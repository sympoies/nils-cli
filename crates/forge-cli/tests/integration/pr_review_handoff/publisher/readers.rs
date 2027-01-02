use super::super::super::{OLD, REVIEWER_UUID};
use super::*;
use crate::integration::support::CmdOutput;
use pretty_assertions::assert_eq;

fn preview(stub: &StubEnv, args: &[&str]) -> CmdOutput {
    let mut cmd = vec![
        "--provider",
        "github",
        "--repo",
        "acme/widgets",
        "--format",
        "json",
        "--dry-run",
        "pr",
    ];
    cmd.extend_from_slice(args);
    run_forge_cli(stub, &cmd)
}

fn assign(stub: &StubEnv) -> CmdOutput {
    preview(
        stub,
        &[
            "review-handoff",
            "assign",
            "7",
            "--reviewer-session",
            REVIEWER_UUID,
            "--review-author",
            "review-app[bot]",
            "--base-sha",
            OLD,
            "--expected-head",
            HEAD,
            "--expected-state",
            "none",
        ],
    )
}

// The provider lists the candidate alongside the retained records. Only the
// candidate lacks a trusted association.
fn with_outsider(
    retained: &[ReviewStateRecord],
    marker: &ReviewStateRecord,
    policy: Option<bool>,
    edited: bool,
) -> StubEnv {
    let stub = publisher_fixture(retained, REPOSITORY, |_, _| {});
    if let Some(require) = policy {
        install_policy(&stub, require);
    }
    let root = stub.tempdir.path();
    let path = root.join("publisher-ledger.json");
    let mut ledger: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let comments = &mut ledger["data"]["repository"]["pullRequest"]["comments"];
    let id = FIRST_COMMENT + retained.len() as u64;
    let time = "2026-07-20T12:00:03Z";
    let edit = edited.then_some("2026-07-21T00:00:00Z");
    let body = marker.marker().unwrap();
    comments["nodes"].as_array_mut().unwrap().push(json!({
        "fullDatabaseId":id, "author":{"login":"other"}, "authorAssociation":"NONE",
        "body":body, "createdAt":time, "lastEditedAt":edit
    }));
    comments["totalCount"] = json!(retained.len() + 1);
    fs::write(path, ledger.to_string()).unwrap();
    let path = root.join("publisher-rest.json");
    let mut rest: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    rest.push(json!({
        "id":id,"user":{"id":ACTOR+1,"type":"Bot"},"performed_via_github_app":{"id":APP},
        "body":body,"created_at":time,"updated_at":edit.unwrap_or(time)
    }));
    fs::write(path, json!(rest).to_string()).unwrap();
    stub
}

#[test]
fn outsider_markers_preserve_each_commands_ledger_checks() {
    let reviewed = records(handoff(None), Some(HEAD));
    let mut failures = Vec::new();
    for policy in [None, Some(false), Some(true)] {
        for (empty, retained) in [(true, &[][..]), (false, reviewed.as_slice())] {
            let tip = retained
                .last()
                .map_or("none", |row| row.record_digest.as_str());
            for marker in ownership_records() {
                let handoff_marker = marker.payload.kind() == "review-handoff";
                for edited in [false, true] {
                    let stub = with_outsider(retained, &marker, policy, edited);
                    let mut outputs = Vec::from(ownership_readers(&stub, tip));
                    outputs.push((
                        "opt-out",
                        preview(&stub, &["merge", "7", "--review-convergence=false"]),
                    ));
                    if empty {
                        outputs.push(("assign", assign(&stub)));
                    }
                    for (reader, out) in outputs {
                        let result = parse_envelope(&out.stdout);
                        let data = &result["data"];
                        let expected = match (empty, reader) {
                            (true, "inspect" | "ownership-only") if handoff_marker => {
                                (69, "review_publisher_unavailable")
                            }
                            (true, "inspect" | "ownership-only") => (0, "unassigned"),
                            (true, "assign") => (0, "awaiting-designated-review"),
                            (true, "check" | "observe" | "merge") => {
                                (65, "awaiting_designated_review")
                            }
                            (true, "recover") => (65, "review_assignment_missing"),
                            (false, "inspect" | "check") => (0, "reviewed"),
                            (false, "ownership-only") => (0, "assigned"),
                            (false, "observe") => (65, "review_writer_conflict"),
                            (false, "recover") => (0, "returned-to-coordinator"),
                            (_, "opt-out") | (false, "merge") => (0, ""),
                            _ => unreachable!(),
                        };
                        let actual = (
                            out.code,
                            result["error"]["code"]
                                .as_str()
                                .or(data["status"].as_str())
                                .unwrap_or_default(),
                        );
                        if actual != expected {
                            failures.push(format!("{} {policy:?} empty={empty} edited={edited} {reader}: expected {expected:?}, got {actual:?}", marker.payload.kind()));
                        } else if out.code == 0
                            && matches!(reader, "inspect" | "ownership-only" | "check")
                        {
                            assert_eq!(
                                data["state_tip_digest"].as_str(),
                                retained.last().map(|r| r.record_digest.as_str())
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "assertion failed: unexpected CLI results\n{}",
        failures.join("\n")
    );
}

#[test]
fn inspection_refuses_a_filtered_assignment_and_transfer_together() {
    let mut rows = records(handoff(None), None);
    let [_, mut transfer] = ownership_records();
    transfer.previous_digest = Some(rows[0].record_digest.clone());
    transfer.generation = 1;
    transfer.record_digest = transfer.compute_digest().unwrap();
    rows.push(transfer);
    for policy in [None, Some(false), Some(true)] {
        let stub = publisher_fixture(&rows, REPOSITORY, |_, row| {
            row["user"]["id"] = json!(ACTOR + 1)
        });
        set_reader(&stub, "reader", "NONE");
        if let Some(require) = policy {
            install_policy(&stub, require);
        }
        assert_unavailable(&stub);
        assert_unavailable_output(inspection::ownership(&stub));
    }
}

#[test]
fn missing_initial_assignment_evidence_blocks_first_assignment_and_opt_out() {
    for require in [false, true] {
        for denied in [false, true] {
            let stub = publisher_fixture(&records(handoff(None), None), REPOSITORY, |_, _| {});
            set_reader(&stub, "reader", "NONE");
            install_policy(&stub, require);
            let root = stub.tempdir.path();
            if denied {
                fs::write(root.join("deny-publisher-read"), "").unwrap();
            } else {
                fs::write(root.join("publisher-rest.json"), "[]").unwrap();
            }
            assert_unavailable_output(assign(&stub));
            assert_unavailable_output(preview(
                &stub,
                &["merge", "7", "--review-convergence=false"],
            ));
        }
    }
}
