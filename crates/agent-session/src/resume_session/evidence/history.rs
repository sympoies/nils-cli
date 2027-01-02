//! Replay only the native attempts owned by this pair. The broker and
//! record advance independently after a failed launch.
use super::*;
use crate::coordination::handover::Identity;
use crate::coordination::resume_link::Writer;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Step {
    from: Identity,
    from_generation: u64,
    to: Identity,
    to_generation: u64,
    outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    restored: Option<Restoration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    launch_state: Option<LaunchState>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct Restoration {
    identity: Identity,
    runtime_generation: u64,
}

pub(crate) fn require_saved(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    if store::load(&context.state_dir, &record.id)
        .ok()
        .flatten()
        .is_some_and(|ledger| ledger.describes(record) && !ledger.gap)
    {
        return Ok(());
    }
    Err(unavailable(&record.id))
}

pub(crate) fn verified(
    context: &CliContext,
    h: &str,
    base: &Identity,
    generation: u64,
    mut sequence: u64,
    tip: &starting::Endpoint,
) -> Option<Vec<Step>> {
    let ledger = store::load(&context.state_dir, &base.session_id).ok()??;
    if ledger.machine != base.machine
        || ledger.session_created_at != base.session_created_at
        || ledger.pending() != 0
        || ledger.gap
    {
        return None;
    }
    let mut record = Position {
        session_incarnation: base.session_incarnation.clone(),
        runtime_generation: generation,
    };
    let mut broker = record.clone();
    let mut seen = std::collections::HashSet::from([record.session_incarnation.clone()]);
    let identity = |v: &Position| Identity {
        session_incarnation: v.session_incarnation.clone(),
        ..base.clone()
    };
    let mut steps = vec![];
    for a in ledger
        .attempts
        .iter()
        .filter(|a| a.handover_id.as_deref() == Some(h))
    {
        let before = a.from_broker.as_ref()?;
        let settlement = a.settlement.as_ref()?;
        if a.from_record.position != record
            || before.position != broker
            || before.link.as_ref()?.sequence != sequence
            || !seen.insert(a.to.session_incarnation.clone())
            || a.to.runtime_generation != record.runtime_generation.checked_add(1)?
        {
            return None;
        }
        let mut step = Step {
            from: identity(&broker),
            from_generation: broker.runtime_generation,
            to: identity(&a.to),
            to_generation: a.to.runtime_generation,
            outcome: settlement.outcome,
            restored: None,
            launch_state: None,
        };
        if a.succeeded != (settlement.outcome == Outcome::Resumed) {
            return None;
        }
        match settlement.outcome {
            Outcome::NoStep | Outcome::FailedRecordOnly => {
                if settlement.broker_move.is_some() {
                    return None;
                }
                let proof = a.launch.proof()?;
                if settlement.outcome == Outcome::NoStep {
                    continue;
                }
                if settlement.launch_state != Some(proof) {
                    return None;
                }
                step.launch_state = Some(proof);
                record = a.to.clone();
            }
            Outcome::FailedRestored | Outcome::FailedKept | Outcome::Resumed => {
                let link = settlement.broker_move.as_ref()?;
                sequence = sequence.checked_add(1)?;
                if link.from.as_ref() != Some(&broker)
                    || link.writer != Writer::Resume
                    || link.sequence != sequence
                    || (!a.succeeded && a.launch != Launch::Stopped)
                {
                    return None;
                }
                if settlement.outcome == Outcome::FailedRestored {
                    if settlement.restored.as_ref() != Some(&record) {
                        return None;
                    }
                    step.restored = Some(Restoration {
                        identity: identity(&record),
                        runtime_generation: record.runtime_generation,
                    });
                } else {
                    record = a.to.clone();
                }
                broker = a.to.clone();
            }
        }
        steps.push(step);
    }
    (record == tip.position
        && broker == record
        && sequence == tip.carry_sequence
        && steps.last().is_none_or(|s| s.outcome == Outcome::Resumed))
    .then_some(steps)
}
