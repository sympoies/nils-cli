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
    WrongApp,
    NullApp,
    UserViaApp,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ledger {
    Empty,
    Observed,
    Assigned,
}

fn expected(
    ledger: Ledger,
    author: Author,
    valid: bool,
    bound: bool,
    evidence: Evidence,
    edited: bool,
) -> Decisions {
    use Author::*;
    use Evidence::*;
    let deleted = matches!(author, Deleted);
    let uncertain = !matches!(author, Other);
    match (ledger, bound, evidence) {
        (Ledger::Empty, false, _) | (Ledger::Empty, true, Outsider) => [[I, deleted], [R, deleted]],
        (Ledger::Empty, true, NoId) => [[I, R], [R, R]],
        (Ledger::Empty, true, _) if !edited => REFUSE,
        (Ledger::Empty, true, _) => [[I, R], [R, R]],
        (_, false, _) if uncertain => [[I, R], [R, R]],
        (Ledger::Observed, false, _) => [[I, I], [R, I]],
        (Ledger::Assigned, false, _) => IGNORE,
        (_, true, Outsider) => [[I, deleted], [deleted, deleted]],
        (_, true, _) if valid || uncertain => REFUSE,
        (Ledger::Observed, true, _) => [[I, I], [R, I]],
        (Ledger::Assigned, true, _) => IGNORE,
    }
}

fn snapshot(author: Option<&str>, ledger: Ledger) -> ReviewStateSnapshot {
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
    let trusted_comments: Vec<_> = (ledger != Ledger::Empty)
        .then(|| ReviewStateComment {
            author: author.map(str::to_owned),
            body: if ledger == Ledger::Assigned {
                ReviewStateRecord::new(
                    "acme/widgets",
                    7,
                    HEAD,
                    0,
                    None,
                    ReviewStatePayload::ReviewHandoff {
                        handoff: assignment(),
                    },
                )
                .unwrap()
                .marker()
                .unwrap()
            } else {
                record.marker().unwrap()
            },
            comment_id: Some(2),
            unedited: true,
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

fn assignment() -> ReviewHandoff {
    ReviewHandoff {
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
                reviewer_digest: sha256_digest(b"other-reviewer"),
                ..assignment()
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
        Evidence::Outsider
            | Evidence::Allowed
            | Evidence::Actorless
            | Evidence::WrongApp
            | Evidence::NullApp
            | Evidence::UserViaApp
    ) {
        // The REST snapshot differs, so even an allowed identity cannot join replay.
        comments.insert(
            1,
            Some(IssueComment {
                user: (!matches!(evidence, Evidence::Actorless)).then_some(Actor {
                    id: match evidence {
                        Evidence::Outsider => 3,
                        Evidence::UserViaApp => 4,
                        _ => 1,
                    },
                    kind: Some(
                        if matches!(evidence, Evidence::UserViaApp) {
                            "User"
                        } else {
                            "Bot"
                        }
                        .into(),
                    ),
                }),
                performed_via_github_app: (!matches!(evidence, Evidence::NullApp)).then_some(App {
                    id: if matches!(evidence, Evidence::WrongApp) {
                        5
                    } else {
                        2
                    },
                }),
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
            user_actor_ids: vec![4],
            allow: vec![ReviewHandoffPublisher {
                actor_id: 1,
                app_id: 2,
            }],
        }),
    }
}

struct Case<'a> {
    ledger: &'a ReviewStateSnapshot,
    state: Ledger,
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
            for evidence in [
                Outsider, Allowed, Actorless, WrongApp, NullApp, UserViaApp, Missing, Denied, NoId,
            ] {
                let mut publishers = publishers(&scope, policy, evidence);
                if let Some(retained) = self.ledger.trusted_comments.first() {
                    publishers.comments.insert(
                        2,
                        Some(IssueComment {
                            user: Some(Actor {
                                id: 1,
                                kind: Some("Bot".into()),
                            }),
                            performed_via_github_app: Some(App { id: 2 }),
                            body: retained.body.clone(),
                            created_at: String::new(),
                            updated_at: String::new(),
                        }),
                    );
                }
                comment.comment_id = (!matches!(evidence, NoId)).then_some(1);
                for edited in [false, true] {
                    comment.unedited = !edited;
                    let decisions =
                        expected(self.state, self.author, self.valid, bound, evidence, edited);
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
                                "{:?} {:?} parent={:?} valid={} transfer={} {policy:?} {evidence:?} edited={edited} inspect={inspect} refused={}",
                                self.state, self.author, self.parent, self.valid, self.transfer, result.is_err()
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
    for state in [Ledger::Empty, Ledger::Observed, Ledger::Assigned] {
        let authors: &[Author] = if state == Ledger::Empty {
            &[Other, Deleted]
        } else {
            &[Other, Retained, Deleted, NoRetainedLogin]
        };
        for &author in authors {
            let chain_author = (!matches!(author, NoRetainedLogin)).then_some("writer");
            let ledger = snapshot(chain_author, state);
            let other = sha256_digest(b"other");
            let excluded = ledger.chain.tip_digest.as_ref().map(|tip| {
                let state = review_state::observe_review_loop(None, HEAD, &[])
                    .unwrap()
                    .state;
                ReviewStateRecord::new(
                    "acme/widgets",
                    7,
                    HEAD,
                    1,
                    Some(tip.clone()),
                    ReviewStatePayload::ReviewLoop { state },
                )
                .unwrap()
                .record_digest
            });
            let parents = [None, Some(&other)]
                .into_iter()
                .chain(ledger.chain.tip_digest.as_ref().map(Some))
                .chain(excluded.as_ref().map(Some));
            for parent in parents {
                for valid in [false, true] {
                    for transfer in [false, true] {
                        count += Case {
                            ledger: &ledger,
                            state,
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
    }
    assert_eq!(count, 36 * 2 * 2 * 4 * 9 * 2 * 2);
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
            let mut ledger = snapshot(Some("writer"), Ledger::Observed);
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

#[path = "ledgers.rs"]
mod ledgers;
