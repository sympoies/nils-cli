use super::*;
use crate::ops::pr_review_handoff::ReviewHandoff;
use pretty_assertions::assert_eq;
use serde_json::json;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn assignment() -> ReviewStateRecord {
    ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        0,
        None,
        ReviewStatePayload::ReviewHandoff {
            handoff: ReviewHandoff {
                coordinator_digest: sha256_digest(b"a"),
                reviewer_digest: sha256_digest(b"reviewer"),
                review_author: "reviewer".into(),
                assigned_head: HEAD.into(),
                base_sha: "b".repeat(40),
                base_ref: "main".into(),
                assignment_generation: 1,
                surrendered: false,
                returned_reason: None,
                approval_policy: Default::default(),
                coordinator_transfer: None,
            },
        },
    )
    .unwrap()
}

// Exercise the wire contract independently of the writer, including validly
// digested records whose transition is invalid for their predecessor.
fn event(parent: Option<&ReviewStateRecord>, old: &str, new: &str, generation: u64) -> String {
    let mut row = json!({"schema":REVIEW_STATE_SCHEMA,"repository":"acme/widgets","pr":7,
        "expected_head":HEAD,"generation":parent.map_or(0,|r|r.generation+1),
        "previous_digest":parent.map(|r|&r.record_digest),
        "payload":{"kind":"review-coordinator-transfer","transfer":{
            "old_coordinator_digest":old,"new_coordinator_digest":new}},
        "assignment_generation":generation});
    row["record_digest"] = json!(sha256_digest(&serde_json::to_vec(&row).unwrap()));
    format!(
        "{STATE_MARKER_OPEN}{}{STATE_MARKER_CLOSE}",
        hex_encode(&serde_json::to_vec(&row).unwrap())
    )
}

fn read(bodies: &[&str]) -> Result<ReviewStateChain, ForgeError> {
    parse_chain(bodies.iter().copied(), "acme/widgets", 7)
}

#[test]
fn transfer_replay_deduplicates_and_rejects_wrong_owner_generation_and_forks() {
    let root = assignment();
    let first = root.marker().unwrap();
    let a = sha256_digest(b"a");
    let b = sha256_digest(b"b");
    let c = sha256_digest(b"c");
    let second = event(Some(&root), &a, &b, 1);
    let parsed = read(&[&second, &first, &second]);
    assert!(
        parsed.is_ok(),
        "assertion failed: valid coordinator transfer must replay: {parsed:?}"
    );
    let chain = parsed.unwrap();
    assert_eq!(chain.records.len(), 2);
    assert_eq!(chain.records[0], root);
    let transferred = &chain.records[1];
    assert_eq!(transferred.marker().unwrap(), second);
    let third = event(Some(transferred), &b, &c, 1);
    assert!(read(&[&first, &second, &third]).is_ok());
    assert!(read(&[&first, &second, &event(Some(transferred), &a, &c, 1)]).is_err());
    assert!(read(&[&event(None, &a, &b, 1)]).is_err());
    for invalid in [
        event(Some(&root), &a, &a, 1),
        event(Some(&root), &b, &c, 1),
        event(Some(&root), &a, "malformed", 1),
        event(Some(&root), &a, &b, 2),
        event(Some(&root), &a, &sha256_digest(b"reviewer"), 1),
    ] {
        assert!(read(&[&first, &invalid]).is_err());
    }
    let competing = event(Some(&root), &a, &c, 1);
    assert!(read(&[&first, &second, &competing]).is_err());
    let observation = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        1,
        Some(root.record_digest.clone()),
        ReviewStatePayload::ReviewLoop {
            state: observe_review_loop(None, HEAD, &[]).unwrap().state,
        },
    )
    .unwrap()
    .with_assignment_generation(Some(1))
    .unwrap()
    .marker()
    .unwrap();
    assert!(read(&[&first, &second, &observation]).is_err());
}

#[test]
fn only_effective_coordinators_recovery_wins_a_race() {
    let root = assignment();
    let first = root.marker().unwrap();
    let a = sha256_digest(b"a");
    let b = sha256_digest(b"b");
    let second = event(Some(&root), &a, &b, 1);
    let parsed = read(&[&first, &second]);
    assert!(
        parsed.is_ok(),
        "assertion failed: transfer must precede recovery: {parsed:?}"
    );
    let chain = parsed.unwrap();
    let parent = &chain.records[1];
    let third = event(Some(parent), &b, &sha256_digest(b"c"), 1);
    let recovery = |owner: &str| {
        let ReviewStatePayload::ReviewHandoff { mut handoff } = root.payload.clone() else {
            unreachable!()
        };
        handoff.assignment_generation = 2;
        handoff.coordinator_digest = owner.into();
        handoff.returned_reason = Some("reviewer-closed".into());
        ReviewStateRecord::new(
            "acme/widgets",
            7,
            HEAD,
            2,
            Some(parent.record_digest.clone()),
            ReviewStatePayload::ReviewHandoff { handoff },
        )
        .unwrap()
    };
    let stale = recovery(&a).marker().unwrap();
    assert!(read(&[&first, &second, &stale]).is_err());
    assert!(read(&[&first, &second, &third, &stale]).is_err());
    let winner = recovery(&b);
    let recovered = winner.marker().unwrap();
    let result = read(&[&first, &second, &third, &recovered]).unwrap();
    assert_eq!(result.records.last(), Some(&winner));
    assert_eq!(result.ignored_stale_records.len(), 1);
    assert!(
        read(&[
            &first,
            &second,
            &recovered,
            &event(Some(&winner), &b, &a, 2)
        ])
        .is_err()
    );
}
