//! The native start and close routines hold their session lock across both
//! effects. Do both external reads before taking that lock. Each step still
//! has a separate local decision, expiry check, attempted bit and readback.
use super::*;

pub(super) struct Steps {
    pub op: Operation,
    candidate: Candidate,
    answers: [Vec<authority::Answer>; 2],
    settings: policy::Settings,
}

impl Steps {
    pub(super) fn prepare(
        context: &CliContext,
        op: Operation,
        settings: policy::Settings,
    ) -> Result<Option<Self>> {
        let writer = Writer::new(context);
        let Inspection::Eligible(candidate) = native::exchange(writer.inspect(&op))? else {
            return Ok(None);
        };
        if candidate.position != 0 {
            return Err(uncertain());
        }
        // Consume a separate answer for each step. Renew outside all native
        // locks and check again at each effect boundary under those locks.
        let renew = || {
            let answers = native::exchange(writer.query(&op, &candidate.managed))?;
            if authority::generations(&answers, now())? != candidate.generations
                || versions(&answers) != candidate.versions
            {
                return Err(changed());
            }
            let fresh = evidence::Snapshot::collect(context, &op, 0)?;
            if fresh.managed != candidate.managed
                || fresh.parent_present != candidate.parent_present
            {
                return Err(changed());
            }
            fresh.evaluate(&op, 0, &answers, Some(&candidate.decisions))?;
            Ok(answers)
        };
        let answers = [renew()?, renew()?];
        Ok(Some(Self {
            op,
            candidate,
            answers,
            settings,
        }))
    }

    // The caller holds the native lineage and record locks plus the admission
    // gate on reserve or the turn and mailbox fences during close.
    pub(super) fn begin(&self, context: &CliContext, step: Step) -> Result<()> {
        let op = &self.op;
        let position = op
            .steps()
            .iter()
            .position(|s| *s == step)
            .ok_or_else(uncertain)?;
        let answers = &self.answers[position];
        let mut store = receipts::Store::open(context, op)?;
        store.check(op, position, &self.candidate.generations)?;
        if policy::read(context)?.as_ref() != Some(&self.settings) {
            return Err(changed());
        }
        let snapshot = evidence::Snapshot::collect(context, op, position)?;
        if snapshot.managed != self.candidate.managed
            || snapshot.parent_present != self.candidate.parent_present
        {
            return Err(changed());
        }
        if position == 0 || step == Step::Delete {
            // A removal must also see exactly the local state which admitted
            // the freeze, including the identities of acknowledged orphans.
            snapshot.evaluate(op, 0, answers, Some(&self.candidate.decisions))?;
        }
        if position != 0 {
            snapshot.evaluate(op, position, answers, None)?;
        }
        store.attempt(|| {
            if authority::generations(answers, now())? != self.candidate.generations {
                return Err(changed());
            }
            Ok(())
        })
    }

    pub(super) fn confirm(&self, context: &CliContext, step: Step) -> Result<()> {
        let mut store = receipts::Store::open(context, &self.op)?;
        store.confirm(context, &self.op, Proof::expected(&self.op, step)?)
    }
}
