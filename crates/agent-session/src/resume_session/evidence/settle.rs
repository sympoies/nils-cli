//! Settlement from native proof and exact readback.
use super::*;

/// What one attempt left committed.
struct Readback {
    record: Position,
    broker: Option<Position>,
    link: Option<BrokerLink>,
    revoked: bool,
    /// An interrupted termination still owns the record.
    terminating: bool,
    carried_before_move: bool,
}

/// The one result the proof allows, or `None` while any proof is missing.
fn classify(attempt: &Attempt, now: &Readback) -> Option<Settlement> {
    let restored = now.record == attempt.from_record.position;
    let kept = now.record == attempt.to;
    let unmoved = now.broker.as_ref() == attempt.from_broker.as_ref().map(|from| &from.position);
    let moved = now.broker.as_ref() == Some(&attempt.to);
    let launch = attempt.launch.proof();
    let outcome = match (restored, kept, unmoved, moved) {
        (false, true, false, true) if attempt.succeeded => Outcome::Resumed,
        _ if attempt.succeeded => return None,
        (true, false, true, false) if launch.is_some() && !now.carried_before_move => {
            Outcome::NoStep
        }
        (false, true, true, false)
            if launch.is_some() && !now.carried_before_move && !now.terminating =>
        {
            Outcome::FailedRecordOnly
        }
        (true, false, false, true) if launch == Some(LaunchState::Stopped) && now.revoked => {
            Outcome::FailedRestored
        }
        (false, true, false, true)
            if launch == Some(LaunchState::Stopped) && now.revoked && !now.terminating =>
        {
            Outcome::FailedKept
        }
        _ => return None,
    };
    Some(Settlement {
        outcome,
        launch_state: launch.filter(|_| outcome == Outcome::FailedRecordOnly),
        restored: (outcome == Outcome::FailedRestored).then(|| now.record.clone()),
        broker_move: now.link.clone().filter(|_| moved),
    })
}

fn readback(
    attempt: &Attempt,
    record: &SessionRecord,
    position: &Position,
    committed: &Committed,
    broker: Option<&CommittedBroker>,
) -> Readback {
    Readback {
        record: position.clone(),
        broker: broker.map(|broker| broker.position.clone()),
        link: broker.and_then(|broker| broker.link.clone()),
        revoked: broker.is_some_and(|broker| broker.revoked),
        terminating: unfinished_termination(record),
        carried_before_move: carried(attempt, &record.id, committed),
    }
}

fn carried(attempt: &Attempt, session_id: &str, committed: &Committed) -> bool {
    attempt.from_broker.as_ref().is_some_and(|from| {
        committed.carried(
            session_id,
            &from.position.session_incarnation,
            &attempt.to.session_incarnation,
        )
    })
}

pub(super) fn unfinished_termination(record: &SessionRecord) -> bool {
    !matches!(
        persisted_tmux_termination_state(record),
        Ok(None | Some(TmuxTerminationState::KillConfirmed { .. }))
    )
}

/// Settle the attempt this resume recorded. A kept launch that provably never
/// ran also gets the launch-specific marker the native stop checks read.
pub(super) fn settle_current(context: &CliContext, session_id: &str, launch_id: &str) {
    let state_dir = &context.state_dir;
    let Ok(Some(mut ledger)) = store::load(state_dir, session_id) else {
        return;
    };
    let Ok(mut record) = load_session_record(context, session_id) else {
        return;
    };
    let (Some(position), Ok(committed)) = (Position::of(&record), Committed::read(context)) else {
        return;
    };
    let broker = committed.broker(&record);
    let Some(attempt) = ledger
        .attempt_mut(launch_id)
        .filter(|attempt| attempt.settlement.is_none())
    else {
        return;
    };
    let now = readback(attempt, &record, &position, &committed, broker.as_ref());
    let Some(settlement) = classify(attempt, &now) else {
        return;
    };
    let outcome = settlement.outcome;
    let never_launched = settlement.launch_state == Some(LaunchState::NeverLaunched);
    attempt.settlement = Some(settlement);
    if never_launched && !runtime_is_proven_never_launched(&record) {
        mark_tmux_runtime_never_launched(&mut record);
        // The evidence keeps the proof, so a later resume can repeat this.
        let _ = write_session_record(context, &record);
    }
    ledger.observe(&record, &position, broker.as_ref());
    if outcome == Outcome::Resumed {
        let linked = now.link.is_some();
        if ledger.gap && linked {
            ledger.history_from = Some(position);
        }
        ledger.gap = !linked;
    }
    let _ = store::save(state_dir, &mut ledger);
}

/// Before the native stop checks: restore the marker of a launch that was
/// interrupted before its spawn, and settle what saved evidence alone proves.
pub(in crate::resume_session) fn recover(
    context: &CliContext,
    record: &mut SessionRecord,
    tmux_bin: &Path,
) {
    let Some(position) = Position::of(record) else {
        return;
    };
    let never_launched = store::load(&context.state_dir, &record.id)
        .ok()
        .flatten()
        .filter(|ledger| ledger.describes(record))
        .is_some_and(|ledger| {
            ledger.attempts.iter().any(|attempt| {
                attempt.to == position && attempt.launch.proof() == Some(LaunchState::NeverLaunched)
            })
        });
    if never_launched && !runtime_is_proven_never_launched(record) {
        mark_tmux_runtime_never_launched(record);
        let _ = write_session_record(context, record);
    }
    let _ = reconcile(context, record, tmux_bin, false);
}

/// After the native stop checks passed for `previous`.
pub(super) fn reconcile_stopped(
    context: &CliContext,
    previous: &SessionRecord,
    tmux_bin: &Path,
) -> Option<Ledger> {
    let position = Position::of(previous)?;
    // `previous` no longer carries a finished termination's marker. Save that
    // before a settlement relies on it.
    let relied_on = store::load(&context.state_dir, &previous.id)
        .ok()?
        .is_some_and(|ledger| {
            ledger
                .attempts
                .iter()
                .any(|attempt| attempt.settlement.is_none() && attempt.to == position)
        });
    let cleared = !relied_on || write_session_record(context, previous).is_ok();
    reconcile(context, previous, tmux_bin, cleared)
}

/// Detect gaps, settle pending attempts that are now proved and move the tips
/// to what is committed. `None` when the result could not be saved.
fn reconcile(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
    proven_stopped: bool,
) -> Option<Ledger> {
    let position = Position::of(record)?;
    let committed = Committed::read(context).ok()?;
    let broker = committed.broker(record);
    let saved = store::load(&context.state_dir, &record.id)
        .ok()?
        .filter(|ledger| ledger.describes(record));
    let mut ledger = match saved.clone() {
        Some(ledger) => ledger,
        None if proven_stopped => Ledger::new(context, record, &position),
        None => return None,
    };
    ledger.gap |= !explained(&ledger, &position, broker.as_ref());
    for index in 0..ledger.attempts.len() {
        if ledger.attempts[index].settlement.is_some() {
            continue;
        }
        let next = ledger.attempts.get(index + 1).cloned();
        let attempt = &mut ledger.attempts[index];
        prove_launch(attempt, record, &position, tmux_bin, proven_stopped);
        let mut now = readback(attempt, record, &position, &committed, broker.as_ref());
        if let Some(next) = next {
            // The next attempt began from what this one left.
            now.record = next.from_record.position;
            now.terminating = false;
            let left = next.from_broker;
            // Replacing a broker removes its capability for good.
            now.revoked |= now.broker != left.as_ref().map(|broker| broker.position.clone());
            now.link = left.as_ref().and_then(|broker| broker.link.clone());
            now.broker = left.map(|broker| broker.position);
        }
        attempt.settlement = classify(attempt, &now);
        if attempt
            .settlement
            .as_ref()
            .is_some_and(|settled| settled.outcome == Outcome::Resumed)
            && index + 1 == ledger.attempts.len()
            && now.link.is_some()
            && ledger.gap
        {
            ledger.gap = false;
            ledger.history_from = Some(position.clone());
        }
    }
    ledger.observe(record, &position, broker.as_ref());
    if saved.as_ref() != Some(&ledger) {
        store::save(&context.state_dir, &mut ledger).ok()?;
    }
    Some(ledger)
}

/// Whether the committed positions are the ones the evidence leads to. Any
/// other writer, or a release that dropped the link, makes a new gap.
fn explained(ledger: &Ledger, record: &Position, broker: Option<&CommittedBroker>) -> bool {
    let Some(broker) = broker else {
        return false;
    };
    let Some(link) = broker.link.as_ref() else {
        return false;
    };
    let known = ledger.broker.as_ref().is_some_and(|known| {
        known.position == broker.position && known.link.as_ref() == Some(link)
    });
    match ledger
        .attempts
        .last()
        .filter(|attempt| attempt.settlement.is_none())
    {
        None => ledger.record.position == *record && known,
        Some(attempt) => {
            let moved = broker.position == attempt.to
                && link.from.as_ref() == attempt.from_broker.as_ref().map(|from| &from.position);
            (*record == attempt.from_record.position || *record == attempt.to) && (known || moved)
        }
    }
}

/// Advance a launch to its native proof. A missing pane, an empty process
/// scan or a timeout is never one.
fn prove_launch(
    attempt: &mut Attempt,
    record: &SessionRecord,
    position: &Position,
    tmux_bin: &Path,
    proven_stopped: bool,
) {
    if !matches!(attempt.launch, Launch::Consumed | Launch::Launched) {
        return;
    }
    if proven_stopped && attempt.to == *position {
        // The native checks accepted exactly one of these for this launch.
        attempt.stopped_identity = record.extra.get(DELETE_TMUX_IDENTITY_KEY).cloned();
        attempt.launch = if runtime_is_proven_never_launched(record) {
            Launch::NotCreated
        } else {
            Launch::Stopped
        };
    } else if let Some(identity) = attempt.runtime_identity.as_ref() {
        let stopped =
            serde_json::from_value::<TmuxRuntimeIdentity>(identity.clone()).is_ok_and(|identity| {
                identity.has_valid_persisted_structure(false)
                    && verify_stopped_tmux_runtime(
                        tmux_bin,
                        &record.tmux_session,
                        &identity,
                        Duration::ZERO,
                    )
                    .is_ok()
            });
        if stopped {
            attempt.stopped_identity = Some(identity.clone());
            attempt.launch = Launch::Stopped;
        }
    } else if rebooted(attempt.boot_id.as_deref()) {
        attempt.launch = Launch::Stopped;
    }
}

/// A state directory belongs to one host, so a different valid boot ID means
/// that every process of the recorded boot is gone. An unreadable, missing or
/// malformed ID on either side proves nothing.
fn rebooted(recorded: Option<&str>) -> bool {
    let current = runtime_environment::boot_recovery::current_boot_id();
    let valid = |id: &&str| uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == *id);
    matches!(
        (recorded.filter(valid), current.as_deref().filter(valid)),
        (Some(recorded), Some(current)) if recorded != current
    )
}
