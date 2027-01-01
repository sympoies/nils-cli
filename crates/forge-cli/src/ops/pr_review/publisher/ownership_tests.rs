use super::*;
use crate::ops::pr_review_handoff::ReviewHandoff;
use pretty_assertions::assert_eq;
use review_state::{ReviewStateRecord, coordinator_transfer::Transfer, sha256_digest};

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[derive(Debug, Clone, Copy)]
enum Evidence {
    Outsider,
    Allowed,
    Actorless,
    Missing,
    Denied,
    NoId,
}

#[derive(Debug, Clone, Copy)]
enum Author {
    Other,
    Retained,
    Deleted,
    NoRetainedLogin,
}

// Each pair is [handoff, transfer]. The first pair is for ordinary reads, the second for inspection.
// A retained login or parent is possible only with a populated chain.
const I: bool = false;
const R: bool = true;
type Decisions = [[bool; 2]; 2];
const IGNORE: Decisions = [[I, I], [I, I]];
const REFUSE: Decisions = [[R, R], [R, R]];

fn expected(
    empty: bool,
    author: Author,
    linked: bool,
    bound: bool,
    evidence: Evidence,
    edited: bool,
) -> Decisions {
    use Author::*;
    use Evidence::*;
    let deleted = matches!(author, Deleted);
    let uncertain = !matches!(author, Other);
    match (empty, bound, evidence) {
        (true, false, _) | (true, true, Outsider) => [[I, deleted], [R, deleted]],
        (true, true, Missing | Denied) if !edited => REFUSE,
        (true, true, Missing | Denied | Actorless | NoId | Allowed) => [[I, R], [R, R]],
        (false, false, _) if uncertain => [[I, R], [R, R]],
        (false, false, _) => IGNORE,
        (false, true, Outsider) => [[I, deleted], [deleted, deleted]],
        (false, true, Allowed | Actorless | Missing | Denied | NoId) => {
            if linked || uncertain {
                REFUSE
            } else {
                IGNORE
            }
        }
    }
}

fn snapshot(author: Option<&str>, empty: bool) -> ReviewStateSnapshot {
    let state = review_state::observe_review_loop(None, HEAD, &[])
        .unwrap()
        .state;
    let record = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        0,
        None,
        ReviewStatePayload::ReviewLoop { state },
    )
    .unwrap();
    let trusted_comments: Vec<_> = (!empty)
        .then(|| ReviewStateComment {
            author: author.map(str::to_owned),
            body: record.marker().unwrap(),
            ..Default::default()
        })
        .into_iter()
        .collect();
    ReviewStateSnapshot {
        chain: review_state::parse_chain(
            trusted_comments.iter().map(|c| c.body.as_str()),
            "acme/widgets",
            7,
        )
        .unwrap(),
        trusted_comments,
        repository_scope: None,
        publisher_provenance: None,
        viewer_login: "reader".into(),
        end_cursor: None,
    }
}

fn body(transfer: bool, parent: Option<String>, valid: bool) -> String {
    let payload = if transfer {
        ReviewStatePayload::ReviewCoordinatorTransfer {
            transfer: Transfer {
                old_coordinator_digest: sha256_digest(b"owner"),
                new_coordinator_digest: sha256_digest(b"successor"),
            },
        }
    } else {
        ReviewStatePayload::ReviewHandoff {
            handoff: ReviewHandoff {
                coordinator_digest: sha256_digest(b"owner"),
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
        }
    };
    let mut record = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HEAD,
        u64::from(parent.is_some()),
        parent,
        payload,
    )
    .unwrap()
    .with_assignment_generation(Some(1))
    .unwrap();
    if !valid {
        record.record_digest = sha256_digest(b"invalid");
    }
    record.marker().unwrap()
}

fn publishers<'a>(
    scope: &'a RepositoryScope,
    policy: Option<(&str, bool)>,
    evidence: Evidence,
) -> Publishers<'a> {
    let mut comments = BTreeMap::new();
    if matches!(
        evidence,
        Evidence::Outsider | Evidence::Allowed | Evidence::Actorless
    ) {
        // The REST snapshot differs, so even an allowed identity cannot join replay.
        comments.insert(
            1,
            Some(IssueComment {
                user: (!matches!(evidence, Evidence::Actorless)).then_some(Actor {
                    id: if matches!(evidence, Evidence::Outsider) {
                        3
                    } else {
                        1
                    },
                    kind: Some("Bot".into()),
                }),
                performed_via_github_app: Some(App { id: 2 }),
                created_at: "before".into(),
                updated_at: "after".into(),
                body: "different".into(),
            }),
        );
    }
    Publishers {
        repository: "acme/widgets".into(),
        scope: Some(scope),
        comments,
        configured: policy.map(|(id, require)| ReviewHandoffPublishers {
            repository_id: id.into(),
            require,
            user_actor_ids: vec![],
            allow: vec![ReviewHandoffPublisher {
                actor_id: 1,
                app_id: 2,
            }],
        }),
    }
}

struct Case<'a> {
    ledger: &'a ReviewStateSnapshot,
    author: Author,
    parent: Option<&'a String>,
    valid: bool,
    transfer: bool,
}

impl Case<'_> {
    fn exercise(&self, failures: &mut Vec<String>) -> usize {
        use Author::*;
        use Evidence::*;
        let scope = RepositoryScope {
            id: "bound".into(),
            owner_id: "owner".into(),
        };
        let empty = self.ledger.chain.records.is_empty();
        let linked = self.valid && !empty && self.parent == self.ledger.chain.tip_digest.as_ref();
        let login = match self.author {
            Other | NoRetainedLogin => Some("other"),
            Retained => Some("writer"),
            Deleted => None,
        };
        let mut comment = ReviewStateComment {
            author: login.map(str::to_owned),
            body: body(self.transfer, self.parent.cloned(), self.valid),
            ..Default::default()
        };
        let mut count = 0;
        for policy in [
            None,
            Some(("other", false)),
            Some(("bound", false)),
            Some(("bound", true)),
        ] {
            let bound = matches!(policy, Some(("bound", _)));
            for evidence in [Outsider, Allowed, Actorless, Missing, Denied, NoId] {
                let publishers = publishers(&scope, policy, evidence);
                comment.comment_id = (!matches!(evidence, NoId)).then_some(1);
                for edited in [false, true] {
                    comment.unedited = !edited;
                    let decisions = expected(empty, self.author, linked, bound, evidence, edited);
                    for inspect in [false, true] {
                        let marker = comment.ownership_marker("acme/widgets", 7).unwrap();
                        let result =
                            verify_publishers(&publishers, self.ledger, inspect, vec![marker]);
                        if let Err(error) = &result {
                            assert_eq!(error.kind(), "review_publisher_unavailable");
                        }
                        count += 1;
                        if result.is_err() != decisions[inspect as usize][self.transfer as usize] {
                            failures.push(format!(
                                "empty={empty} {:?} parent={:?} valid={} transfer={} {policy:?} {evidence:?} edited={edited} inspect={inspect} refused={}",
                                self.author, self.parent, self.valid, self.transfer, result.is_err()
                            ));
                        }
                    }
                }
            }
        }
        count
    }
}

#[test]
fn review_state_ownership_decision_table() {
    use Author::*;
    let mut failures = Vec::new();
    let mut count = 0;
    for (empty, author) in [
        (true, Other),
        (true, Deleted),
        (false, Other),
        (false, Retained),
        (false, Deleted),
        (false, NoRetainedLogin),
    ] {
        let chain_author = (!matches!(author, NoRetainedLogin)).then_some("writer");
        let ledger = snapshot(chain_author, empty);
        let other = sha256_digest(b"other");
        let parents = [None, Some(&other)]
            .into_iter()
            .chain(ledger.chain.tip_digest.as_ref().map(Some));
        for parent in parents {
            for valid in [false, true] {
                for transfer in [false, true] {
                    count += Case {
                        ledger: &ledger,
                        author,
                        parent,
                        valid,
                        transfer,
                    }
                    .exercise(&mut failures);
                }
            }
        }
    }
    assert_eq!(count, 16 * 2 * 2 * 4 * 6 * 2 * 2);
    assert!(
        failures.is_empty(),
        "assertion failed: {} ownership decisions disagreed with the table\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn review_state_accounted_digests_do_not_require_another_publisher() {
    let scope = RepositoryScope {
        id: "bound".into(),
        owner_id: "owner".into(),
    };
    let publishers = publishers(&scope, Some(("bound", true)), Evidence::Missing);
    for transfer in [false, true] {
        let comment = ReviewStateComment {
            body: body(transfer, None, true),
            ..Default::default()
        };
        for stale in [false, true] {
            let mut ledger = snapshot(Some("writer"), false);
            let mut marker = comment.ownership_marker("acme/widgets", 7).unwrap();
            if stale {
                ledger
                    .chain
                    .ignored_stale_records
                    .push(marker.digest.clone());
            } else {
                marker.digest = ledger.chain.tip_digest.clone().unwrap();
            }
            assert!(verify_publishers(&publishers, &ledger, true, vec![marker]).is_ok());
        }
    }
}
