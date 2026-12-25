//! Which sessions the next observation batch reads. All list requests share one
//! pace, so more clients do not cause more observations.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::activity::{TurnPhase, TurnState};

/// For an idle session without a boundary, which a client may wait for.
const WAITING_FOR_BOUNDARY: Duration = Duration::from_secs(2);
/// For every other session whose list view did not change.
const UNCHANGED: Duration = Duration::from_secs(5);

/// What the list shows about one session that can be observed.
#[derive(Clone, Debug)]
pub(in crate::serve) struct Candidate {
    pub(super) id: String,
    pub(super) incarnation: String,
    turn: Option<Turn>,
    interval: Duration,
}

/// The parts of a turn state whose change can make a session ready, or no
/// longer ready. Progress within a turn is not one of them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Turn {
    phase: TurnPhase,
    phase_changed_at: String,
    current: Option<String>,
    last: Option<String>,
    event: Option<String>,
    shadow: Option<String>,
}

impl Turn {
    fn of(state: &TurnState) -> Self {
        let event = state.semantic_event.as_ref();
        let shadow = state.shadow_observation.as_ref();
        Self {
            phase: state.phase.clone(),
            phase_changed_at: state.phase_changed_at.clone(),
            current: state
                .current_turn
                .as_ref()
                .map(|turn| turn.started_at.clone()),
            last: state
                .last_turn
                .as_ref()
                .map(|turn| turn.completed_at.clone()),
            event: event.map(|event| event.kind.clone()),
            shadow: shadow.map(|shadow| shadow.projection.clone()),
        }
    }
}

impl Candidate {
    pub(in crate::serve) fn new(
        id: &str,
        incarnation: &str,
        turn_state: Option<&TurnState>,
        has_boundary: bool,
    ) -> Self {
        let idle = turn_state
            .is_some_and(|turn| turn.phase == TurnPhase::Waiting && turn.current_turn.is_none());
        Self {
            id: id.to_owned(),
            incarnation: incarnation.to_owned(),
            turn: turn_state.map(Turn::of),
            interval: if idle && !has_boundary {
                WAITING_FOR_BOUNDARY
            } else {
                UNCHANGED
            },
        }
    }
}

#[derive(Default)]
pub(super) struct Pace {
    /// Only the sessions of the last list request.
    sessions: HashMap<String, Session>,
    selected: u64,
    #[cfg(test)]
    unpaced: bool,
}

#[derive(Default)]
struct Session {
    /// The number of the last selection. The lowest one is next.
    selected: u64,
    observed: Option<Observed>,
}

struct Observed {
    at: Instant,
    incarnation: String,
    turn: Option<Turn>,
}

impl Pace {
    /// Select up to `limit` sessions that are due, the longest waiting first.
    pub(super) fn select(
        &mut self,
        candidates: Vec<Candidate>,
        limit: usize,
        now: Instant,
    ) -> Vec<Candidate> {
        let listed: HashSet<_> = candidates.iter().map(|found| found.id.as_str()).collect();
        self.sessions.retain(|id, _| listed.contains(id.as_str()));
        let mut due: Vec<_> = candidates
            .into_iter()
            .filter(|candidate| self.is_due(candidate, now))
            .collect();
        due.sort_by_key(|candidate| {
            let known = self.sessions.get(&candidate.id);
            known.map_or(0, |session| session.selected)
        });
        due.truncate(limit);
        for candidate in &due {
            self.selected += 1;
            let session = self.sessions.entry(candidate.id.clone()).or_default();
            session.selected = self.selected;
        }
        due
    }

    /// Record that the probe of `candidate` ran, whatever it found.
    pub(super) fn observed(&mut self, candidate: Candidate, at: Instant) {
        if let Some(session) = self.sessions.get_mut(&candidate.id) {
            session.observed = Some(Observed {
                at,
                incarnation: candidate.incarnation,
                turn: candidate.turn,
            });
        }
    }

    fn is_due(&self, candidate: &Candidate, now: Instant) -> bool {
        #[cfg(test)]
        if self.unpaced {
            return true;
        }
        let known = self.sessions.get(&candidate.id);
        known
            .and_then(|session| session.observed.as_ref())
            .is_none_or(|last| {
                last.incarnation != candidate.incarnation
                    || last.turn != candidate.turn
                    || now.saturating_duration_since(last.at) >= candidate.interval
            })
    }

    /// Observe at every list request, for tests about something else.
    #[cfg(test)]
    pub(super) fn unpaced() -> Self {
        Self {
            unpaced: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    fn turn_state(phase: &str, changed: &str) -> TurnState {
        serde_json::from_value(json!({
            "schema_version": "agent-session.turn-state.v1", "phase": phase,
            "phase_changed_at": changed, "revision": 1,
            "source": {"kind": "provider_hook", "confidence": "observed"},
        }))
        .unwrap()
    }

    /// An idle session with a boundary, or without one.
    fn idle(id: &str, has_boundary: bool) -> Candidate {
        let state = turn_state("waiting", "2026-12-24T00:00:00Z");
        Candidate::new(id, "runtime", Some(&state), has_boundary)
    }

    fn ids(selected: &[Candidate]) -> Vec<&str> {
        selected.iter().map(|found| found.id.as_str()).collect()
    }

    /// Whether `next` is due `after` an observation of `first`.
    fn is_due(first: Candidate, next: Candidate, after: Duration) -> bool {
        let (mut pace, start) = (Pace::default(), Instant::now());
        let selected = pace.select(vec![first], 4, start).remove(0);
        pace.observed(selected, start);
        !pace.select(vec![next], 4, start + after).is_empty()
    }

    #[test]
    fn an_unchanged_session_waits_for_its_interval() {
        let working = || {
            let state = turn_state("working", "2026-12-24T00:00:00Z");
            Candidate::new("one", "runtime", Some(&state), false)
        };
        let unknown = || Candidate::new("one", "runtime", None, false);
        let almost = Duration::from_millis(1);
        for (session, interval) in [
            (idle("one", false), 2),
            (idle("one", true), 5),
            (working(), 5),
            (unknown(), 5),
        ] {
            let interval = Duration::from_secs(interval);
            let due = |after| is_due(session.clone(), session.clone(), after);
            assert!(!due(Duration::ZERO), "{session:?}");
            assert!(!due(interval - almost), "{session:?}");
            assert!(due(interval), "{session:?}");
        }
    }

    #[test]
    fn an_idle_session_that_loses_its_boundary_waits_only_two_seconds() {
        let due = |after| {
            is_due(
                idle("one", true),
                idle("one", false),
                Duration::from_secs(after),
            )
        };
        assert!(!due(1));
        assert!(due(2));
    }

    #[test]
    fn a_changed_turn_or_runtime_is_due_at_once() {
        let first = turn_state("working", "2026-12-24T00:00:00Z");
        let candidate = |state: &TurnState| Candidate::new("one", "runtime", Some(state), false);
        let due = |next| is_due(candidate(&first), next, Duration::ZERO);

        assert!(due(Candidate::new("one", "other", Some(&first), false)));
        assert!(due(candidate(&turn_state(
            "waiting",
            "2026-12-24T00:00:09Z"
        ))));
        for change in [
            json!({"current_turn": {"started_at": "2026-12-24T00:00:01Z"}}),
            json!({"last_turn": {"completed_at": "2026-12-24T00:00:01Z", "outcome": "completed"}}),
            json!({"semantic_event": {"kind": "stop_observed",
                "observed_at": "2026-12-24T00:00:01Z"}}),
            json!({"shadow_observation": {"observer_version": "v", "rule_id": "r",
                "observed_at": "2026-12-24T00:00:01Z", "projection": "waiting",
                "disagrees": true}}),
        ] {
            let mut state = serde_json::to_value(&first).unwrap();
            let fields = change.as_object().unwrap().clone();
            state.as_object_mut().unwrap().extend(fields);
            assert!(
                due(candidate(&serde_json::from_value(state).unwrap())),
                "{change}"
            );
        }
    }

    #[test]
    fn progress_within_a_turn_is_no_change() {
        let state = |revision: u64, progress: &str| {
            let mut state = turn_state("working", "2026-12-24T00:00:00Z");
            state.revision = revision;
            let mut value = serde_json::to_value(&state).unwrap();
            value["current_turn"] =
                json!({"started_at": "2026-12-24T00:00:00Z", "last_progress_at": progress});
            serde_json::from_value::<TurnState>(value).unwrap()
        };
        let candidate = |state: TurnState| Candidate::new("one", "runtime", Some(&state), false);
        assert!(!is_due(
            candidate(state(1, "2026-12-24T00:00:01Z")),
            candidate(state(2, "2026-12-24T00:00:02Z")),
            Duration::from_secs(4),
        ));
    }

    /// The probe did not run, for example because the record lock was busy.
    #[test]
    fn a_session_that_was_not_observed_is_due_again() {
        let (mut pace, now) = (Pace::default(), Instant::now());
        for _ in 0..3 {
            let selected = pace.select(vec![idle("one", false)], 4, now);
            assert_eq!(ids(&selected), ["one"]);
        }
    }

    #[test]
    fn every_due_session_gets_its_turn() {
        const ALL: [&str; 10] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        let (mut pace, now) = (Pace::default(), Instant::now());
        let candidates = || ALL.map(|id| idle(id, false)).to_vec();
        let mut seen = Vec::new();
        for _ in 0..3 {
            for candidate in pace.select(candidates(), 4, now) {
                seen.push(candidate.id.clone());
                // The lock of the first four is always busy.
                if !["a", "b", "c", "d"].contains(&candidate.id.as_str()) {
                    pace.observed(candidate, now);
                }
            }
        }
        assert_eq!(seen[..10], ALL);
        // Now only the four busy ones are due.
        let selected = pace.select(candidates(), 4, now);
        let mut left = ids(&selected);
        left.sort_unstable();
        assert_eq!(left, ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_session_that_left_the_list_is_forgotten() {
        let (mut pace, now) = (Pace::default(), Instant::now());
        for candidate in pace.select(vec![idle("one", true), idle("two", true)], 4, now) {
            pace.observed(candidate, now);
        }
        assert!(pace.select(vec![idle("two", true)], 4, now).is_empty());
        assert_eq!(pace.sessions.keys().collect::<Vec<_>>(), ["two"]);
        assert!(pace.select(Vec::new(), 4, now).is_empty());
        assert!(pace.sessions.is_empty());
    }
}
