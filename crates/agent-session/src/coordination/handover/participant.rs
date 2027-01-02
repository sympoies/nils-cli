//! Local half of the relay protocol. Only authenticated relay ingress can
//! supply a decision. No native writer creates, expires or clears an effect.
use super::{Identity, lock_registry_observational, origin};
use crate::{CliContext, CliError, LockedSessionAuthority, SessionRecord, coordination};
use nils_common::fs::{SECRET_FILE_MODE, write_atomic};
use serde::{Deserialize, Serialize};
use std::{fs::File, io, path::Path};

use crate::resume_session::evidence::history::{self, Step};

#[cfg(test)]
thread_local! {
    static INTERRUPT: std::cell::Cell<Option<bool>> = const {std::cell::Cell::new(None)};
}

#[cfg(test)]
pub(crate) fn interrupt_publication(published: bool) {
    INTERRUPT.set(Some(published));
}

mod checks;
use checks::sample;

const FILE: &str = "handover.json";
const MAX_BYTES: u64 = 1024 * 1024;
const SCHEMA: &str = "agent-session.handover-participant.v1";

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Child {
    pub identity: Identity,
    pub runtime_generation: u64,
    pub if_revision: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    pub source_message_id: String,
    pub source_revision: u64,
}

/// The digest covers the complete client object, including direction,
/// operation-specific options and selectors. Never retain the request body.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Operation {
    pub owner: String,
    pub handover_id: String,
    pub request_id: String,
    pub effect_id: String,
    pub caller: Identity,
    pub source: Identity,
    pub destination: Identity,
    pub digest: String,
    pub child: Option<Child>,
    pub row: Option<Row>,
}

impl Operation {
    fn endpoints(&self) -> [&Identity; 2] {
        [&self.source, &self.destination]
    }
    fn local<'a>(&'a self, machine: &'a str) -> impl Iterator<Item = &'a Identity> {
        self.endpoints()
            .into_iter()
            .chain((!self.endpoints().contains(&&self.caller)).then_some(&self.caller))
            .chain(self.child.iter().map(|c| &c.identity))
            .filter(move |i| i.machine == machine)
    }
    fn same_request(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.caller == other.caller
            && self.digest == other.digest
            && self.handover_id == other.handover_id
            && self.endpoints() == other.endpoints()
            && self.child == other.child
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Runtime {
    pub identity: Identity,
    pub runtime_generation: u64,
    pub role: Option<String>,
    pub lifecycle_managed: Option<bool>,
    pub display_revision: u64,
    pub stopped: bool,
    pub ready: bool,
    pub carry_sequence: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Observation {
    operation: Operation,
    pub runtimes: Vec<Runtime>,
    pub lifecycle_enforced: bool,
    pub predecessor_resumes: Option<Vec<Step>>,
    pub successor_resumes: Option<Vec<Step>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    Absent,
    Prepared,
    Committed,
    Aborted,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Effect {
    operation: Operation,
    machine: String,
    runtimes: Vec<Runtime>,
    lifecycle_enforced: Option<bool>,
    state: State,
    prepared_at: Option<i64>,
    decided_at: Option<i64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Store {
    schema_version: String,
    effects: Vec<Effect>,
}

fn same_session(a: &Identity, b: &Identity) -> bool {
    a.machine == b.machine
        && a.session_id == b.session_id
        && a.session_created_at == b.session_created_at
}

fn conflict() -> CliError {
    CliError::data(
        "handover-binding-conflict",
        "The handover binding conflicts with a retained operation",
        None,
    )
}

fn reconcile() -> CliError {
    CliError::with_exit_code(
        "handover-reconcile-required",
        "Reconcile the reserved handover before retrying",
        None,
        75,
    )
}

fn unavailable() -> CliError {
    CliError::unavailable(
        "handover-evidence-unavailable",
        "Required evidence is unavailable",
        Some(serde_json::json!({"cause":"missing-evidence"})),
    )
}

impl Store {
    fn read(root: &Path) -> Result<Self, CliError> {
        let bytes = match coordination::read_private_file(&root.join(FILE), MAX_BYTES) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    schema_version: SCHEMA.into(),
                    effects: vec![],
                });
            }
            Err(_) => return Err(reconcile()),
        };
        let store: Self = serde_json::from_slice(&bytes).map_err(|_| reconcile())?;
        if store.schema_version != SCHEMA
            || store.effects.iter().any(|e| {
                e.state == State::Absent
                    || e.machine.is_empty()
                    || e.operation.handover_id.is_empty()
                    || e.prepared_at.is_some() != e.lifecycle_enforced.is_some()
                    || (e.state == State::Prepared) != e.decided_at.is_none()
                    || (e.state != State::Aborted
                        && (e.prepared_at.is_none()
                            || e.operation
                                .local(&e.machine)
                                .ne(e.runtimes.iter().map(|r| &r.identity))
                            || e.runtimes.is_empty()))
            })
        {
            return Err(reconcile());
        }
        Ok(store)
    }

    fn save(&self, root: &Path) -> Result<(), CliError> {
        let bytes = serde_json::to_vec(self).map_err(|_| unavailable())?;
        // Leave space for every pending decision (null to an i64 and
        // prepared to committed), even if another request fills the store.
        let pending = self
            .effects
            .iter()
            .filter(|e| e.state == State::Prepared)
            .count();
        if (bytes.len() + pending * 17) as u64 > MAX_BYTES {
            return Err(unavailable());
        }
        #[cfg(test)]
        if INTERRUPT.get() == Some(false) {
            INTERRUPT.set(None);
            return Err(unavailable());
        }
        write_atomic(&root.join(FILE), &bytes, SECRET_FILE_MODE).map_err(|_| unavailable())?;
        Self::sync(root)
    }

    // A previous reply can be lost between rename and directory sync.
    // Seeing the new inode is insufficient to acknowledge its durability.
    fn sync(root: &Path) -> Result<(), CliError> {
        #[cfg(test)]
        if INTERRUPT.get() == Some(true) {
            INTERRUPT.set(None);
            return Err(reconcile());
        }
        File::open(root)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| reconcile())
    }

    fn lookup(&self, op: &Operation, machine: &str) -> Result<Option<usize>, CliError> {
        for (index, e) in self.effects.iter().enumerate() {
            let old = &e.operation;
            if old.effect_id == op.effect_id {
                // Only prepare carries the selected row. Decisions name
                // that exact effect and use its saved row, never a new one.
                if old.request_id != op.request_id
                    || !old.same_request(op)
                    || op.row.is_some() && old.row != op.row && e.state != State::Aborted
                    || e.machine != machine
                {
                    return Err(conflict());
                }
                return Ok(Some(index));
            }
            if old.request_id == op.request_id && !old.same_request(op) {
                return Err(conflict());
            }
        }
        Ok(None)
    }

    fn check_pair(&self, op: &Operation, machine: &str) -> Result<(), CliError> {
        for e in self.effects.iter().filter(|e| e.state != State::Aborted) {
            let old = &e.operation;
            if old.handover_id == op.handover_id {
                if old.owner != op.owner
                    || old.source != op.source
                    || !same_session(&old.destination, &op.destination)
                    || e.machine != machine
                {
                    return Err(conflict());
                }
            } else if old
                .endpoints()
                .iter()
                .any(|a| op.endpoints().iter().any(|b| same_session(a, b)))
            {
                return Err(conflict());
            }
            if e.state == State::Prepared
                && old.effect_id != op.effect_id
                && old
                    .local(machine)
                    .any(|a| op.local(machine).any(|b| same_session(a, b)))
            {
                return Err(reconcile());
            }
        }
        Ok(())
    }
}

/// Readers already hold the native record lock. Prepare holds that same
/// lock until the entire participant document has been published.
pub(crate) fn binding(root: &Path, id: &str) -> Result<Option<String>, CliError> {
    let mut binding = None;
    for e in Store::read(root)?.effects {
        let op = &e.operation;
        if e.state == State::Prepared && op.local(&e.machine).any(|v| v.session_id == id) {
            return Err(reconcile());
        }
        if e.state == State::Committed
            && op
                .endpoints()
                .iter()
                .any(|i| i.machine == e.machine && i.session_id == id)
        {
            binding = Some(op.handover_id.clone());
        }
    }
    Ok(binding)
}

pub(crate) fn unreserved(context: &CliContext, id: &str) -> Result<(), CliError> {
    if binding(&context.state_dir, id)?.is_some() {
        return Err(reconcile());
    }
    Ok(())
}

pub(crate) fn publishing(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    if record.lineage.as_ref().is_some_and(|l| l.parent.is_some()) {
        unreserved(context, &record.id)?;
    }
    Ok(())
}

pub(crate) fn manual_resume(context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
    if binding(&context.state_dir, &record.id)?.is_some() {
        checks::root(record)?;
        history::require_saved(context, record)?;
    }
    Ok(())
}

/// No released constructor until activation. The relay transport owns
/// authentication, continuity and the identity of the receiving machine.
pub(crate) struct Participant<'a> {
    context: &'a CliContext,
    tmux: &'a Path,
    machine: String,
    boot_excluded: Vec<String>,
    boot_disabled: bool,
}

impl<'a> Participant<'a> {
    #[cfg(test)]
    pub(crate) fn fixture(context: &'a CliContext, tmux: &'a Path, machine: String) -> Self {
        Self {
            context,
            tmux,
            machine,
            boot_excluded: vec![],
            boot_disabled: true,
        }
    }

    pub(crate) fn observe(
        &self,
        op: &Operation,
        token: Option<&str>,
    ) -> Result<Observation, CliError> {
        self.checked(op, token, |observation, _| Ok(observation))
    }

    pub(crate) fn prepare(
        &self,
        op: &Operation,
        prior: &Observation,
        token: Option<&str>,
    ) -> Result<State, CliError> {
        self.checked(op, token, |mut current, mut store| {
            // A transfer observation is for the batch. The relay selects
            // one row for prepare and the locked registry rechecks it.
            if prior.operation.row.is_none() {
                current.operation.row = None;
            }
            if current != *prior {
                return Err(CliError::with_exit_code(
                    "lifecycle-changed",
                    "The observed runtime changed",
                    None,
                    75,
                ));
            }
            if let Some(i) = store.lookup(op, &self.machine)? {
                let e = &store.effects[i];
                if e.state == State::Prepared
                    && (e.runtimes != current.runtimes
                        || e.operation.row != op.row
                        || e.lifecycle_enforced != Some(current.lifecycle_enforced))
                {
                    return Err(reconcile());
                }
                Store::sync(&self.context.state_dir)?;
                return Ok(e.state);
            }
            store.effects.push(Effect {
                operation: op.clone(),
                machine: self.machine.clone(),
                runtimes: current.runtimes,
                lifecycle_enforced: Some(current.lifecycle_enforced),
                state: State::Prepared,
                prepared_at: Some(coordination::now_epoch()),
                decided_at: None,
            });
            store.save(&self.context.state_dir)?;
            Ok(State::Prepared)
        })
    }

    fn checked<T>(
        &self,
        op: &Operation,
        token: Option<&str>,
        finish: impl FnOnce(Observation, Store) -> Result<T, CliError>,
    ) -> Result<T, CliError> {
        if same_session(&op.source, &op.destination)
            || !op.local(&self.machine).all(Identity::valid)
        {
            return Err(conflict());
        }
        let _lineage = op
            .child
            .as_ref()
            .map(|_| crate::lifecycle::writer::policy::mutation_lock(self.context))
            .transpose()
            .map_err(|_| unavailable())?;
        let mut ids: Vec<_> = op
            .local(&self.machine)
            .map(|i| i.session_id.as_str())
            .collect();
        if ids.is_empty() {
            return Err(unavailable());
        }
        ids.sort_unstable();
        ids.dedup();
        let locked = ids
            .into_iter()
            .map(|id| {
                crate::lock_exact_session_authority(self.context, id)?.ok_or_else(unavailable)
            })
            .collect::<Result<Vec<_>, CliError>>()?;
        if op.caller.machine == self.machine {
            let caller = locked
                .iter()
                .find(|a| a.record.id == op.caller.session_id)
                .ok_or_else(super::unauthorized)?;
            let registry = lock_registry_observational(self.context)?;
            if origin(
                self.context,
                &self.machine,
                caller,
                &registry,
                token.ok_or_else(super::unauthorized)?,
            )? != op.caller
            {
                return Err(super::unauthorized());
            }
        }
        // starting::check briefly takes the registry lock. Pin the final
        // registry snapshot again through the local reservation write.
        let existing = Store::read(&self.context.state_dir)?;
        let bound = existing
            .effects
            .iter()
            .any(|e| e.state == State::Committed && e.operation.handover_id == op.handover_id);
        let samples = checks::starting(self, op, &locked, bound)?;
        let registry = lock_registry_observational(self.context)?;
        let runtimes = sample(self, op, &locked, &registry, token, &samples)?;
        let lifecycle_enforced = crate::lifecycle::writer::policy::read(self.context)
            .map_err(|_| unavailable())?
            .is_some_and(|s| s.enabled);
        if lifecycle_enforced && runtimes.iter().any(|r| r.lifecycle_managed.is_none()) {
            return Err(unavailable());
        }
        let _store = coordination::lock_private_store(self.context, "handover.lock")?;
        let store = Store::read(&self.context.state_dir)?;
        store.lookup(op, &self.machine)?;
        store.check_pair(op, &self.machine)?;
        let mut endpoints = samples.iter();
        let mut history = |i: &Identity| -> Result<Option<Vec<Step>>, CliError> {
            if i.machine != self.machine {
                return Ok(None);
            }
            let current = endpoints.next().ok_or_else(unavailable)?;
            let base = store
                .effects
                .iter()
                .filter(|e| {
                    e.state == State::Committed && e.operation.handover_id == op.handover_id
                })
                .flat_map(|e| &e.runtimes)
                .find(|r| same_session(&r.identity, i));
            let Some(base) = base else {
                return Ok(Some(Vec::new()));
            };
            history::verified(
                self.context,
                &op.handover_id,
                &base.identity,
                base.runtime_generation,
                base.carry_sequence.ok_or_else(unavailable)?,
                current,
            )
            .map(Some)
            .ok_or_else(|| {
                CliError::data(
                    "session-incarnation-conflict",
                    "The endpoint history is incomplete",
                    None,
                )
            })
        };
        finish(
            Observation {
                lifecycle_enforced,
                predecessor_resumes: history(&op.source)?,
                successor_resumes: history(&op.destination)?,
                operation: op.clone(),
                runtimes,
            },
            store,
        )
    }

    pub(crate) fn inspect(&self, op: &Operation) -> Result<State, CliError> {
        let store = Store::read(&self.context.state_dir)?;
        Ok(store
            .lookup(op, &self.machine)?
            .map_or(State::Absent, |i| store.effects[i].state))
    }

    /// One atomic publication is both the decision and the change of
    /// fence lifetime. An absent prepare can race a relay abort.
    pub(crate) fn decide(&self, op: &Operation, decision: State) -> Result<State, CliError> {
        if !matches!(decision, State::Committed | State::Aborted) {
            return Err(conflict());
        }
        let _lock = coordination::lock_private_store(self.context, "handover.lock")?;
        let mut store = Store::read(&self.context.state_dir)?;
        let now = coordination::now_epoch();
        if let Some(i) = store.lookup(op, &self.machine)? {
            let effect = &mut store.effects[i];
            if effect.state == decision {
                Store::sync(&self.context.state_dir)?;
                return Ok(decision);
            }
            if effect.state != State::Prepared {
                return Err(conflict());
            }
            effect.state = decision;
            effect.decided_at = Some(now);
        } else if decision == State::Aborted {
            store.effects.push(Effect {
                operation: op.clone(),
                machine: self.machine.clone(),
                runtimes: vec![],
                lifecycle_enforced: None,
                state: decision,
                prepared_at: None,
                decided_at: Some(now),
            });
        } else {
            return Err(reconcile());
        }
        store.save(&self.context.state_dir)?;
        Ok(decision)
    }
}

impl Row {
    fn entry<'a>(
        &self,
        registry: &'a coordination::Registry,
    ) -> Option<&'a coordination::mailbox::StoredMessage> {
        registry
            .messages
            .iter()
            .find(|m| m.message_id == self.source_message_id)
    }

    fn matches(
        &self,
        registry: &coordination::Registry,
        source: &Identity,
        now: Option<i64>,
    ) -> bool {
        self.entry(registry).is_some_and(|m| {
            m.revision == self.source_revision
                && m.recipient_session_id == source.session_id
                && m.recipient_incarnation == source.session_incarnation
                && m.state == "unread"
                && now.is_none_or(|time| m.expires_at_epoch > time)
        })
    }
}

/// A short-lived view for maintenance. Prepare cannot acquire a new
/// reservation until the registry guard is released. A concurrent decision
/// can at most defer cleanup until the next lock acquisition.
#[derive(Clone, Debug, Default)]
pub(in crate::coordination) struct Retention {
    pub(in crate::coordination) rows: std::collections::BTreeSet<String>,
    pub(in crate::coordination) brokers: std::collections::BTreeSet<String>,
}

pub(in crate::coordination) fn retention(root: &Path) -> Result<Retention, CliError> {
    let mut keep = Retention::default();
    for e in Store::read(root)?.effects {
        if e.state == State::Aborted {
            continue;
        }
        for i in e
            .operation
            .endpoints()
            .into_iter()
            .filter(|i| i.machine == e.machine)
        {
            keep.brokers.insert(i.session_id.clone());
        }
        if e.state == State::Prepared
            && e.operation.source.machine == e.machine
            && let Some(row) = e.operation.row
        {
            keep.rows.insert(row.source_message_id);
        }
    }
    Ok(keep)
}

// A missing proof still refuses handover. Only allow an unrelated save
// when the locked, committed registry already had exactly that gap.
fn committed(path: &Path) -> Result<std::sync::Arc<coordination::Registry>, CliError> {
    coordination::registry_read::load(path)?.ok_or_else(reconcile)
}

fn same_entry<T: Serialize>(before: Option<&T>, after: Option<&T>) -> Result<bool, CliError> {
    Ok(serde_json::to_value(before).map_err(|_| reconcile())?
        == serde_json::to_value(after).map_err(|_| reconcile())?)
}

/// Every registry publisher holds the registry lock, including maintenance
/// and operator transfer. Do not drop an open pair's carry history to fit.
pub(in crate::coordination) fn registry_write(
    path: &Path,
    registry: &coordination::Registry,
) -> Result<(), CliError> {
    let Some(root) = path.parent().and_then(Path::parent) else {
        return Ok(());
    };
    for effect in Store::read(root)?.effects {
        if effect.state == State::Aborted {
            continue;
        }
        let op = &effect.operation;
        if effect.state == State::Prepared
            && op.source.machine == effect.machine
            && let Some(row) = &op.row
            && !row.matches(registry, &op.source, None)
        {
            let previous = committed(path)?;
            if !same_entry(row.entry(&previous), row.entry(registry))? {
                return Err(reconcile());
            }
        }
        for endpoint in op
            .endpoints()
            .iter()
            .filter(|i| i.machine == effect.machine)
        {
            let next = registry.brokers.get(&endpoint.session_id);
            let intact = next.is_some_and(|broker| {
                broker.resume_evidence.is_some()
                    && (effect.state != State::Prepared
                        || (broker.incarnation == endpoint.session_incarnation
                            && effect.runtimes.iter().any(|r| {
                                &r.identity == *endpoint
                                    && r.runtime_generation == broker.generation
                            })))
            });
            if !intact && !same_entry(committed(path)?.brokers.get(&endpoint.session_id), next)? {
                return Err(reconcile());
            }
        }
    }
    Ok(())
}
