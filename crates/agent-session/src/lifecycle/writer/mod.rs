//! Internal, first-party writer boundary. Only the native transport adapters
//! authenticate principals and preallocate records. Neither operations, proofs
//! nor inspections can be deserialized from a request.
use super::{identifier as code, valid_work_id};
use crate::{CliContext, SessionRecord};
use nils_common::lifecycle::*;
use serde::{Deserialize, Serialize};

mod authority;
#[cfg(test)]
mod authority_tests;
pub(crate) mod close;
mod evidence;
pub(crate) mod native;
#[cfg(test)]
mod native_tests;
pub(crate) mod policy;
mod receipts;
#[cfg(test)]
mod recovery_tests;
pub(crate) mod start;
mod steps;
#[cfg(test)]
mod tests;

const POLICY: Revision = Revision(1);

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn digest(data: &impl Serialize) -> String {
    crate::coordination::digest_bytes(&serde_json::to_vec(data).expect("typed writer metadata"))
}

#[derive(Debug)]
pub(crate) struct Refusal {
    pub outcome: Outcome,
    pub code: &'static str,
}

fn missing(code: &'static str) -> Refusal {
    Refusal {
        outcome: Outcome::EvidenceNeeded,
        code,
    }
}
fn changed() -> Refusal {
    Refusal {
        outcome: Outcome::Changed,
        code: "evidence-changed",
    }
}
fn uncertain() -> Refusal {
    Refusal {
        outcome: Outcome::Reconcile,
        code: "readback-required",
    }
}
type Result<T> = std::result::Result<T, Refusal>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    machine: String,
    session_id: String,
    created_at: String,
    incarnation: String,
    runtime_generation: u64,
}

impl Target {
    pub(crate) fn from_record(record: &SessionRecord) -> Result<Self> {
        let runtime = record.runtime.as_ref().ok_or_else(|| missing("runtime"))?;
        let lineage = record.lineage.as_ref().ok_or_else(|| missing("lineage"))?;
        let target = Self {
            machine: lineage.machine.clone(),
            session_id: record.id.clone(),
            created_at: record.created_at.clone(),
            incarnation: runtime.launch_id.clone(),
            runtime_generation: runtime.generation,
        };
        if !code(&target.machine)
            || !code(&target.incarnation)
            || !code(&target.session_id)
            || runtime.generation == 0
            || crate::validate_id(&record.id).is_err()
        {
            return Err(missing("identity"));
        }
        target.identity()?;
        Ok(target)
    }

    fn identity(&self) -> Result<Identity> {
        Ok(Identity {
            machine: self.machine.clone(),
            session_id: self.session_id.clone(),
            created_at: self
                .created_at
                .parse::<jiff::Timestamp>()
                .map_err(|_| missing("creation-time"))?
                .as_second(),
            incarnation: self.incarnation.clone(),
        })
    }
}

#[derive(Serialize)]
pub(crate) enum Change {
    Start {
        work_id: String,
    },
    Reparent {
        successor: Target,
        work_id: String,
        if_revision: u64,
    },
    ClearParent {
        if_revision: u64,
    },
    Close {
        orphan_children: bool,
    },
}

/// No request-side actor conversion. Session credentials are consumed by
/// the native broker and never become part of the operation or receipt.
pub(crate) struct Principal(Identity);

impl Principal {
    pub(crate) fn session(context: &CliContext, id: &str, capability: &str) -> Result<Self> {
        let (record, _) =
            crate::coordination::authenticate_token_observational(context, id, capability)
                .map_err(|_| Refusal {
                    outcome: Outcome::Denied,
                    code: "actor-unauthenticated",
                })?;
        Ok(Self(Target::from_record(&record)?.identity()?))
    }
}

#[derive(Serialize)]
pub(crate) struct Operation {
    actor: Identity,
    request_id: String,
    target: Target,
    managed: bool,
    parent: Option<crate::lineage::SessionRef>,
    parent_revision: u64,
    change: Change,
    parameters: String,
    #[serde(skip)]
    capacity: Option<(std::path::PathBuf, Option<String>)>,
}

fn management(record: &SessionRecord) -> Result<bool> {
    record
        .extra
        .get("lifecycle_managed")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| missing("management-unclassified"))
}

fn parent(record: &SessionRecord) -> Option<crate::lineage::SessionRef> {
    crate::lineage::parent_of(record).cloned()
}

impl Operation {
    fn local_parent(&self) -> Option<&crate::lineage::SessionRef> {
        self.parent
            .as_ref()
            .filter(|p| p.machine == self.target.machine)
    }

    /// Bind a fresh record. Existing sessions enter through for_target
    /// so retries can recover even after the record is gone.
    pub(crate) fn new(
        authenticated_actor: Principal,
        request_id: &str,
        record: &SessionRecord,
        change: Change,
    ) -> Result<Self> {
        let actor = authenticated_actor.0;
        let target = Target::from_record(record)?;
        let parent_revision = record
            .lineage
            .as_ref()
            .ok_or_else(|| missing("lineage"))?
            .parent_revision;
        if ![
            &actor.machine,
            &actor.session_id,
            &actor.incarnation,
            request_id,
        ]
        .into_iter()
        .all(code)
        {
            return Err(missing("principal-or-request"));
        }
        if let Change::ClearParent { if_revision } = &change
            && (*if_revision != parent_revision || *if_revision == u64::MAX)
        {
            return Err(changed());
        }
        if let Change::Reparent {
            successor,
            if_revision,
            ..
        } = &change
            && (*if_revision != parent_revision
                || *if_revision == u64::MAX
                || successor.session_id == target.session_id)
        {
            return Err(changed());
        }
        if let Change::Start { work_id } | Change::Reparent { work_id, .. } = &change
            && !valid_work_id(work_id)
        {
            return Err(missing("work-id"));
        }
        Ok(Self {
            actor,
            request_id: request_id.into(),
            target,
            managed: management(record)?,
            parent: parent(record),
            parent_revision,
            change,
            parameters: String::new(),
            capacity: None,
        })
    }

    fn action(&self) -> Result<Action> {
        Ok(match &self.change {
            Change::Start { work_id } => Action::Start {
                work_id: work_id.clone(),
            },
            Change::Reparent {
                successor, work_id, ..
            } => Action::Transfer {
                successor: successor.identity()?,
                work_id: work_id.clone(),
            },
            Change::ClearParent { .. } => Action::ClearParent,
            Change::Close { .. } => Action::Close,
        })
    }

    fn steps(&self) -> &'static [Step] {
        match self.change {
            Change::Start { .. } => &[Step::Reserve, Step::Launch],
            Change::Reparent { .. } | Change::ClearParent { .. } => &[Step::Reparent],
            Change::Close { .. } => &[Step::Freeze, Step::Delete],
        }
    }
}

/// Supplied by the trusted native readback owner. Removed must come from an
/// identity-bound removal commit, never from absence of a session directory.
#[derive(PartialEq, Eq, Serialize)]
pub(crate) enum Proof {
    Reserved(Target),
    Launched(Target),
    Reparented {
        child: Target,
        parent: Target,
        revision: u64,
    },
    Cleared {
        child: Target,
        revision: u64,
    },
    Frozen(Target),
    Removed(Target),
}

impl Proof {
    fn expected(op: &Operation, step: Step) -> Result<Self> {
        let target = op.target.clone();
        Ok(match (step, &op.change) {
            (Step::Reserve, _) => Self::Reserved(target),
            (Step::Launch, _) => Self::Launched(target),
            (Step::Reparent, Change::ClearParent { if_revision }) => Self::Cleared {
                child: target,
                revision: if_revision + 1,
            },
            (Step::Freeze, _) => Self::Frozen(target),
            (Step::Delete, _) => Self::Removed(target),
            (
                Step::Reparent,
                Change::Reparent {
                    successor,
                    if_revision,
                    ..
                },
            ) => Self::Reparented {
                child: target,
                parent: successor.clone(),
                revision: if_revision + 1,
            },
            _ => return Err(uncertain()),
        })
    }

    fn verify(&self, ctx: &CliContext, op: &Operation, step: Step) -> Result<()> {
        if *self != Self::expected(op, step)? {
            return Err(uncertain());
        }
        // The removal commit is the only evidence that survives deletion.
        if matches!(self, Self::Removed(_)) {
            return Ok(());
        }
        let record =
            crate::load_session_record(ctx, &op.target.session_id).map_err(|_| uncertain())?;
        if Target::from_record(&record).ok().as_ref() != Some(&op.target) {
            return Err(uncertain());
        }
        if let Self::Cleared { revision, .. } = self
            && (parent(&record).is_some()
                || record.lineage.as_ref().map(|l| l.parent_revision) != Some(*revision))
        {
            return Err(uncertain());
        }
        if let Self::Reparented {
            parent: successor,
            revision,
            ..
        } = self
        {
            let link = crate::lineage::parent_of(&record).ok_or_else(uncertain)?;
            if link.machine != successor.machine
                || link.session_id != successor.session_id
                || link.session_created_at != successor.created_at
                || record.lineage.as_ref().map(|l| l.parent_revision) != Some(*revision)
            {
                return Err(uncertain());
            }
        }
        Ok(())
    }
}

pub(crate) enum Inspection {
    Complete(Proof),
    Eligible(Candidate),
}

pub(crate) struct Candidate {
    binding: String,
    position: usize,
    decisions: Vec<Decision>,
    parent_present: bool,
    generations: Vec<u64>,
    managed: Vec<Target>,
    versions: Vec<(String, Revision)>,
}

pub(crate) struct Writer<'a> {
    context: &'a CliContext,
    #[cfg(test)]
    host: Option<authority::Host>,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(context: &'a CliContext) -> Self {
        Self {
            context,
            #[cfg(test)]
            host: None,
        }
    }

    #[cfg(test)]
    fn fixture(context: &'a CliContext, host: authority::Host) -> Self {
        Self {
            context,
            host: Some(host),
        }
    }

    async fn query(&self, op: &Operation, targets: &[Target]) -> Result<Vec<authority::Answer>> {
        if targets.is_empty() {
            return Ok(vec![]);
        }
        #[cfg(test)]
        if let Some(host) = &self.host {
            return host.query(op, targets).await;
        }
        let host = authority::Host::resolve(self.context)?;
        host.query(op, targets).await
    }

    pub(crate) async fn inspect(&self, op: &Operation) -> Result<Inspection> {
        let position = match receipts::Store::open(self.context, op)?.position(op) {
            Ok(index) => index,
            Err(stop) if stop.outcome == Outcome::Complete => {
                return Ok(Inspection::Complete(Proof::expected(
                    op,
                    *op.steps().last().unwrap(),
                )?));
            }
            Err(stop) => return Err(stop),
        };
        let native = evidence::Snapshot::collect(self.context, op, position)?;
        let answers = self.query(op, &native.managed).await?;
        let generations = authority::generations(&answers, now())?;
        let decisions = native.evaluate(op, position, &answers, None)?;
        let binding = digest(op);
        receipts::Store::open(self.context, op)?.intent(op, position, &generations)?;
        Ok(Inspection::Eligible(Candidate {
            binding,
            position,
            decisions,
            generations,
            managed: native.managed,
            parent_present: native.parent_present,
            versions: versions(&answers),
        }))
    }

    /// The command runs between a short receipt read and the commit gates. Gates
    /// stay live through local effect and readback. No permit escapes.
    pub(crate) async fn execute(
        &self,
        op: &Operation,
        checked: Inspection,
        effect: impl FnOnce(Step) -> Option<Proof>,
    ) -> Result<()> {
        let Inspection::Eligible(checked) = checked else {
            // The caller already has the confirmed result.
            return Err(Refusal {
                outcome: Outcome::Complete,
                code: "confirmed",
            });
        };
        if checked.binding != digest(op) {
            return Err(changed());
        }
        let position = checked.position;
        receipts::Store::open(self.context, op)?.check(op, position, &checked.generations)?;
        let managed = evidence::managed_targets(self.context, op, position)?;
        if managed != checked.managed {
            return Err(changed());
        }
        let answers = self.query(op, &managed).await?;
        let mut store = receipts::Store::open(self.context, op)?;
        store.check(op, position, &checked.generations)?;
        let _gates = evidence::Gates::acquire(self.context, op, position)?;
        let native = evidence::Snapshot::collect(self.context, op, position)?;
        if native.managed != managed
            || native.parent_present != checked.parent_present
            || versions(&answers) != checked.versions
            || authority::generations(&answers, now())? != checked.generations
        {
            return Err(changed());
        }
        native.evaluate(op, position, &answers, Some(&checked.decisions))?;
        let step = op.steps()[position];
        store.attempt(|| {
            if authority::generations(&answers, now())? != checked.generations {
                return Err(changed());
            }
            Ok(())
        })?;
        let proof = effect(step).ok_or_else(uncertain)?;
        store.confirm(self.context, op, proof)
    }

    #[cfg(test)]
    pub(crate) fn reconcile(&self, op: &Operation, proof: Proof) -> Result<()> {
        let mut store = receipts::Store::open(self.context, op)?;
        let _record = crate::try_acquire_session_record_lock(self.context, &op.target.session_id)
            .ok()
            .flatten()
            .ok_or_else(uncertain)?;
        store.confirm(self.context, op, proof)
    }
}

fn versions(answers: &[authority::Answer]) -> Vec<(String, Revision)> {
    answers
        .iter()
        .map(|answer| {
            let (source, revision) = answer.version();
            (source.to_owned(), revision)
        })
        .collect()
}
