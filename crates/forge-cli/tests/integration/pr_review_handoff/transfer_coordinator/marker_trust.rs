use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use review_state::coordinator_transfer::Transfer;

fn transfer(parent: &ReviewStateRecord) -> ReviewStateRecord {
    ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        parent.generation + 1,
        Some(parent.record_digest.clone()),
        ReviewStatePayload::ReviewCoordinatorTransfer {
            transfer: Transfer {
                old_coordinator_digest: sha256_digest(A.as_bytes()),
                new_coordinator_digest: sha256_digest(B.as_bytes()),
            },
        },
    )
    .unwrap()
    .with_assignment_generation(Some(1))
    .unwrap()
}

fn with_candidate(
    rows: &[ReviewStateRecord],
    candidate: &ReviewStateRecord,
    author: Option<&str>,
) -> StubEnv {
    let report = bound_publication(7, "2026-07-20T12:00:02Z", "pass", &rows[0].record_digest);
    let stub = setup(rows, vec![report]);
    let gh = stub.tempdir.path().join("gh");
    let provider = fs::read_to_string(&gh).unwrap();
    let node = json!({
        "author": author.map(|login| json!({"login": login})), "authorAssociation": "NONE",
        "createdAt": "2026-07-20T12:00:03Z", "fullDatabaseId": 900,
        "lastEditedAt": null, "body": candidate.marker().unwrap()
    });
    let updated = provider.replace(
        "    print(json.dumps({'data':",
        "    nodes.append(json.loads(os.environ['CANDIDATE']))\n    print(json.dumps({'data':",
    );
    assert_ne!(provider, updated);
    fs::write(gh, updated).unwrap();
    stub.env("CANDIDATE", node.to_string())
        .env("AGENT_SESSION_ID", REVIEWER_UUID)
}

fn assert_unrelated_marker_ignored(rows: &[ReviewStateRecord], candidate: &ReviewStateRecord) {
    let stub = with_candidate(rows, candidate, Some("outsider"));
    for out in [check(&stub, HEAD), inspect_handoff(&stub)] {
        assert!(
            out.code == 0,
            "assertion failed: unrelated marker changed the reviewed assignment: {out:?}"
        );
        let view = data(out);
        assert_eq!(view["handoff_digest"], rows[0].record_digest);
        assert_eq!(view["state_tip_digest"], rows[1].record_digest);
        assert_eq!(
            view["handoff"]["coordinator_digest"],
            sha256_digest(A.as_bytes())
        );
        assert!(view["approval"].is_object());
    }
    data(observe(&stub, HEAD));
    let recovered = data(recover(&stub, A, &rows[1].record_digest));
    assert_eq!(recovered["handoff"]["assignment_generation"], 2);
    assert_eq!(bodies(&stub).len(), 3);
}

#[test]
fn unrelated_transfer_marker_preserves_review_and_recovery() {
    let rows = seed(true);
    let mut candidate = transfer(&rows[1]);
    candidate.previous_digest = Some("junk".into());
    candidate.record_digest = "junk".into();
    assert_unrelated_marker_ignored(&rows, &candidate);
}

#[test]
fn valid_links_do_not_make_an_unrelated_author_a_publisher() {
    let rows = seed(true);
    assert_unrelated_marker_ignored(&rows, &transfer(&rows[1]));
    let ReviewStatePayload::ReviewHandoff { mut handoff } = rows[0].payload.clone() else {
        unreachable!()
    };
    handoff.surrendered = true;
    let surrender = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        2,
        Some(rows[1].record_digest.clone()),
        ReviewStatePayload::ReviewHandoff { handoff },
    )
    .unwrap();
    assert_unrelated_marker_ignored(&rows, &surrender);
}

#[test]
fn missing_transfer_author_cannot_restore_the_outgoing_coordinator() {
    let rows = seed(true);
    let stub = with_candidate(&rows, &transfer(&rows[1]), None);
    for out in [
        inspect_handoff(&stub),
        check(&stub, HEAD),
        recover(&stub, A, &rows[1].record_digest),
    ] {
        assert_refusal(&out, 69, "review_publisher_unavailable");
    }
    assert_eq!(bodies(&stub).len(), 2);
}

#[test]
fn unrelated_assignment_marker_preserves_review_and_recovery() {
    let rows = seed(true);
    let mut candidate = rows[0].clone();
    candidate.record_digest = "junk".into();
    assert_unrelated_marker_ignored(&rows, &candidate);
}

#[test]
fn competing_observation_and_transfer_remain_visible_in_pr_comments() {
    let mut rows = seed(true);
    rows.push(transfer(&rows[0]));
    let stub = setup(&rows, vec![]);
    assert_refusal(&inspect_handoff(&stub), 65, "review_state_conflict");
    let gh = stub.tempdir.path().join("gh");
    let provider = fs::read_to_string(&gh).unwrap();
    let route = "if args[:2] == ['api', 'repos/acme/widgets/issues/7/comments']:";
    let comments_api = r#"if args == ['api', '--paginate', 'repos/acme/widgets/issues/7/comments?per_page=100']:
    print(json.dumps([{'body': b} for b in json.loads(ledger.read_text())]))
elif args[:2] == ['api', 'repos/acme/widgets/issues/7/comments']:"#;
    fs::write(gh, provider.replace(route, comments_api)).unwrap();
    let result = data(run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "comments",
            "7",
        ],
    ));
    let comments = result["comments"].as_array().unwrap();
    assert_eq!(comments.len(), rows.len());
    for (comment, row) in comments.iter().zip(rows) {
        let body = comment["body"].as_str().unwrap();
        assert_eq!(review_state::parse_state_marker(body).unwrap(), Some(row));
    }
}
