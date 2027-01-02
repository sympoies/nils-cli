//! Compare reads of the same provider history without using the decision table.
use super::*;
use crate::ops::pr_review_handoff::CoordinatorTransfer;
use pretty_assertions::assert_eq;
use review_state::coordinator_transfer::effective_handoff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Observation,
    Assignment,
    Recovery(&'static str),
    Surrender,
    Transfer,
}

pub(super) fn history(events: &[Event]) -> Vec<ReviewStateComment> {
    let mut previous = None;
    let mut generation = None;
    let mut coordinator = sha256_digest(b"owner");
    let mut comments = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let payload = match event {
            Event::Observation => ReviewStatePayload::ReviewLoop {
                state: review_state::observe_review_loop(None, HEAD, &[])
                    .unwrap()
                    .state,
            },
            Event::Assignment | Event::Recovery(_) | Event::Surrender => {
                let mut handoff = assignment();
                handoff.surrendered = *event == Event::Surrender;
                if let Event::Recovery(reason) = event {
                    handoff.returned_reason = Some((*reason).into());
                    if *reason == "coordinator-retired" {
                        let successor = sha256_digest(b"replacement");
                        handoff.coordinator_transfer = Some(CoordinatorTransfer {
                            old_coordinator_digest: coordinator,
                            new_coordinator_digest: successor.clone(),
                            lifecycle_source_digest: sha256_digest(b"board"),
                            reason: (*reason).into(),
                            supervisor_digest: None,
                            supervisor_attestation: None,
                            retirement_evidence: None,
                        });
                        coordinator = successor;
                    }
                }
                handoff.coordinator_digest = coordinator.clone();
                handoff.assignment_generation = match event {
                    Event::Surrender => generation.unwrap(),
                    Event::Recovery(_) => generation.unwrap_or(1) + 1,
                    _ => generation.unwrap_or(0) + 1,
                };
                generation = Some(handoff.assignment_generation);
                ReviewStatePayload::ReviewHandoff { handoff }
            }
            Event::Transfer => {
                let successor = sha256_digest(&[index as u8]);
                ReviewStatePayload::ReviewCoordinatorTransfer {
                    transfer: Transfer {
                        old_coordinator_digest: std::mem::replace(
                            &mut coordinator,
                            successor.clone(),
                        ),
                        new_coordinator_digest: successor,
                    },
                }
            }
        };
        let record =
            ReviewStateRecord::new("acme/widgets", 7, HEAD, index as u64, previous, payload)
                .unwrap()
                .with_assignment_generation(generation)
                .unwrap();
        previous = Some(record.record_digest.clone());
        comments.push(ReviewStateComment {
            comment_id: Some(index as u64 + 1),
            author: Some(format!("writer-{index}")),
            unedited: true,
            body: record.marker().unwrap(),
            ..Default::default()
        });
    }
    comments
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Member,
    Allowed,
    Edited,
    Outsider,
    WrongApp,
    NoApp,
    UserViaApp,
    Missing,
    Actorless,
    NoId,
    // The remaining variants describe removal or evidence loss.
    Removed,
    MemberMissing,
    MemberActorless,
    EditedMissing,
    EditedActorless,
}

use Row::*;

fn rest(comment: &ReviewStateComment, row: Row) -> Option<IssueComment> {
    if matches!(
        row,
        Removed | Missing | NoId | MemberMissing | EditedMissing
    ) {
        return None;
    }
    Some(IssueComment {
        user: (!matches!(row, Actorless | MemberActorless | EditedActorless)).then_some(Actor {
            id: match row {
                Outsider => 3,
                UserViaApp => 4,
                _ => 1,
            },
            kind: Some(if row == UserViaApp { "User" } else { "Bot" }.into()),
        }),
        performed_via_github_app: (row != NoApp).then_some(App {
            id: if row == WrongApp { 5 } else { 2 },
        }),
        created_at: comment.created_at.clone(),
        updated_at: comment.created_at.clone(),
        body: comment.body.clone(),
    })
}

const ROWS: &[Row] = &[
    Member,
    Allowed,
    Edited,
    Outsider,
    WrongApp,
    NoApp,
    UserViaApp,
    Missing,
    Actorless,
    NoId,
    Removed,
    MemberMissing,
    MemberActorless,
    EditedMissing,
    EditedActorless,
];

fn fixture<'a>(
    scope: &'a RepositoryScope,
    policy: Option<bool>,
    snapshot: &ReviewStateSnapshot,
    comment: &ReviewStateComment,
    row: Row,
) -> (Publishers<'a>, LedgerComments) {
    let mut publishers = publishers(
        scope,
        policy.map(|require| ("bound", require)),
        Evidence::Missing,
    );
    let mut ledger = LedgerComments {
        trusted: vec![],
        candidates: vec![],
        ownership: vec![],
    };
    for other in &snapshot.trusted_comments {
        if other.comment_id != comment.comment_id {
            publishers
                .comments
                .insert(other.comment_id.unwrap(), rest(other, Member));
        }
    }
    if row != Removed {
        let mut comment = comment.clone();
        if let Some(value) = rest(&comment, row) {
            publishers
                .comments
                .insert(comment.comment_id.unwrap(), Some(value));
        }
        if matches!(row, Member | MemberMissing | MemberActorless) {
            ledger.trusted.push(comment);
        } else {
            comment.unedited = !matches!(row, Edited | EditedMissing | EditedActorless);
            if row == NoId {
                comment.comment_id = None;
            }
            if let Some(marker) = comment.ownership_marker("acme/widgets", 7) {
                ledger.ownership.push(marker);
            }
            if comment.unedited && comment.comment_id.is_some() {
                ledger.candidates.push((0, comment));
            }
        }
    }
    (publishers, ledger)
}

// Cache replay by the selected comments. Publisher verification checks each
// candidate independently against that same snapshot, so cache those reads too.
struct Reads {
    selected: Vec<Vec<bool>>,
    snapshots: Vec<Option<ReviewHandoff>>,
    accepted: Vec<Vec<Vec<bool>>>,
}

impl Reads {
    fn new(comments: &[ReviewStateComment], policy: Option<bool>, provenance: bool) -> Self {
        let scope = RepositoryScope {
            id: "bound".into(),
            owner_id: "owner".into(),
        };
        let mut selected = vec![vec![false; ROWS.len()]; comments.len()];
        let mut snapshots = Vec::new();
        let mut accepted = Vec::new();
        for mask in 0..1usize << comments.len() {
            let mut checks = vec![vec![false; ROWS.len()]; comments.len()];
            let trusted_comments: Vec<_> = comments
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, c)| c.clone())
                .collect();
            let chain = review_state::parse_chain(
                trusted_comments.iter().map(|c| c.body.as_str()),
                "acme/widgets",
                7,
            );
            let Ok(chain) = chain else {
                snapshots.push(None);
                accepted.push(checks);
                continue;
            };
            snapshots.push(effective_handoff(&chain));
            let snapshot = ReviewStateSnapshot {
                trusted_comments,
                chain,
                viewer_login: "reader".into(),
                end_cursor: None,
                repository_scope: None,
                publisher_provenance: None,
            };
            for (i, comment) in comments.iter().enumerate() {
                let retained = mask & (1 << i) != 0;
                for &row in ROWS {
                    let (publishers, mut ledger) = fixture(&scope, policy, &snapshot, comment, row);
                    if publishers
                        .select_candidates(&mut ledger, "acme/widgets", 7)
                        .is_err()
                    {
                        continue;
                    }
                    let admitted = !ledger.trusted.is_empty();
                    selected[i][row as usize] = admitted;
                    if admitted == retained {
                        checks[i][row as usize] =
                            verify_publishers(&publishers, &snapshot, provenance, ledger.ownership)
                                .is_ok();
                    }
                }
            }
            accepted.push(checks);
        }
        Self {
            selected,
            snapshots,
            accepted,
        }
    }

    fn read(&self, rows: &[Row]) -> Result<Option<&ReviewHandoff>, ()> {
        let mut mask = 0;
        for (i, &row) in rows.iter().enumerate() {
            if self.selected[i][row as usize] {
                mask |= 1 << i;
            }
        }
        if rows
            .iter()
            .enumerate()
            .all(|(i, &row)| self.accepted[mask][i][row as usize])
        {
            Ok(self.snapshots[mask].as_ref())
        } else {
            Err(())
        }
    }
}

fn loss(row: Row, unusable: bool) -> Row {
    match row {
        Member if unusable => MemberActorless,
        Member => MemberMissing,
        Edited if unusable => EditedActorless,
        Edited => EditedMissing,
        NoId => NoId,
        _ if unusable => Actorless,
        _ => Missing,
    }
}

fn exercise(events: &[Event], failures: &mut Vec<String>) {
    let comments = history(events);
    let choices = &ROWS[..Removed as usize];
    // For transfer followed by an ending, keep the first three records trusted.
    let fixed = if events.len() == 4 { 3 } else { 0 };
    if matches!(
        events,
        [
            Event::Assignment,
            ..,
            Event::Recovery(_) | Event::Surrender,
            Event::Assignment
        ]
    ) {
        let chain =
            review_state::parse_chain(comments.iter().map(|c| c.body.as_str()), "acme/widgets", 7)
                .unwrap();
        assert_eq!(chain.records.len(), events.len());
    }
    for policy in [None, Some(false), Some(true)] {
        for provenance in [false, true] {
            let reads = Reads::new(&comments, policy, provenance);
            for mut n in 0..choices.len().pow((events.len() - fixed) as u32) {
                let rows: Vec<_> = (0..events.len())
                    .map(|i| {
                        if i < fixed {
                            return Member;
                        }
                        let row = choices[n % choices.len()];
                        n /= choices.len();
                        row
                    })
                    .collect();
                let before = reads.read(&rows);
                // On these linear histories every unselected handoff is distinct and non-stale.
                if provenance
                    && let Ok(owner) = before
                    && owner.is_none_or(|h| h.surrendered || h.returned_reason.is_some())
                {
                    for (i, &row) in rows.iter().enumerate() {
                        if matches!(
                            events[i],
                            Event::Assignment | Event::Recovery(_) | Event::Surrender
                        ) && !reads.selected[i][row as usize]
                            && !(policy.is_some() && row == Outsider)
                        {
                            failures.push(format!("{events:?} {rows:?} {policy:?} ignored handoff {i} without an active assignment"));
                        }
                    }
                }
                let compare = |after: Result<Option<&ReviewHandoff>, ()>,
                               change: &str,
                               failures: &mut Vec<String>| {
                    if after != before {
                        failures.push(format!("{events:?} {rows:?} {policy:?} provenance={provenance} {change} {before:?} -> {after:?}"));
                    }
                };
                for (i, &row) in rows.iter().enumerate() {
                    let mut changed = rows.clone();
                    if row == Outsider && policy.is_some() {
                        changed[i] = Removed;
                        let without = reads.read(&changed);
                        if matches!(without, Ok(Some(_))) || matches!(before, Ok(Some(_))) {
                            compare(without, "remove outsider", failures);
                        }
                    }
                    for unusable in [false, true] {
                        changed[i] = loss(row, unusable);
                        let after = reads.read(&changed);
                        if after.is_ok() && after != before {
                            compare(after, &format!("row {i} {:?}", changed[i]), failures);
                        }
                    }
                }
                let denied: Vec<_> = rows.iter().map(|&row| loss(row, false)).collect();
                let after = reads.read(&denied);
                if after.is_ok() {
                    compare(after, "denied", failures);
                }
            }
        }
    }
}

#[test]
fn review_state_short_ledgers_preserve_ownership_when_evidence_changes() {
    use Event::*;
    let events = [
        Observation,
        Assignment,
        Recovery("reviewer-closed"),
        Transfer,
    ];
    let mut failures = Vec::new();
    for length in 0..=3 {
        for mut n in 0..4usize.pow(length) {
            let ledger: Vec<_> = (0..length)
                .map(|_| {
                    let event = events[n % 4];
                    n /= 4;
                    event
                })
                .collect();
            exercise(&ledger, &mut failures);
        }
    }
    for ending in [
        Surrender,
        Recovery("publisher-unavailable"),
        Recovery("reviewer-closed"),
        Recovery("reviewer-unreachable"),
        Recovery("reviewer-declined"),
        Recovery("reviewer-timeout"),
        Recovery("coordinator-retired"),
    ] {
        if ending != Recovery("reviewer-closed") {
            exercise(&[Assignment, ending, Assignment], &mut failures);
        }
        exercise(&[Assignment, Transfer, ending, Assignment], &mut failures);
    }
    assert!(
        failures.is_empty(),
        "assertion failed: {} reads changed\n{}",
        failures.len(),
        failures.join("\n")
    );
}
