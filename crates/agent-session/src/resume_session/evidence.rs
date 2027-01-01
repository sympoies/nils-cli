//! Durable native evidence for every resume launch.
//!
//! A resume saves the prior record R, the prior broker B and the new launch Y
//! in `resume-evidence.json` before anything can publish Y. The launch is
//! marked as not spawned until the single native spawn path consumes the
//! marker, and each attempt settles at most once from proof. Without proof it
//! stays pending. See `docs/specs/domain-handover-v1.md`.
//!
//! Every writer holds the session record lock. Nothing here takes another
//! lock except [`starting::check`], which takes the registry lock after it.
//! An ordinary resume can proceed unproved only when stale evidence cannot
//! later claim to cover the launch.
use super::*;
use crate::coordination::resume_link::{BrokerLink, Committed, CommittedBroker, Position};

mod boundary;
pub(crate) mod history;
mod settle;
mod spawn;
pub(crate) mod starting;
mod store;

pub(crate) use boundary::{Boundary, reached};
#[cfg(test)]
pub(super) use boundary::{crash_at, on_reaching};
pub(super) use settle::recover;
pub(crate) use spawn::launch;
#[cfg(test)]
pub(super) use store::fail_save_on_nth_call;

/// Earlier attempts can outlive later ones, so they are bounded separately.
const MAX_PENDING: usize = 16;

/// Native process evidence from a session record. It holds process and boot
/// identities only, never arguments, environment values or text.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
struct Native {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_identity: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prior_runtime_identities: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    termination_state: Option<Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    never_launched: bool,
}

impl Native {
    fn of(record: &SessionRecord) -> Self {
        let value = |key: &str| record.extra.get(key).cloned();
        Self {
            runtime_identity: value(DELETE_TMUX_IDENTITY_KEY),
            prior_runtime_identities: value(DELETE_TMUX_PRIOR_IDENTITIES_KEY),
            termination_state: value(DELETE_TMUX_TERMINATION_STATE_KEY),
            never_launched: runtime_is_proven_never_launched(record),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct RecordProof {
    #[serde(flatten)]
    position: Position,
    #[serde(flatten)]
    native: Native,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct BrokerProof {
    #[serde(flatten)]
    position: Position,
    /// The broker launch's own process evidence, kept because the session
    /// record can name another launch by the time the broker is replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native: Option<Native>,
    /// Where this broker stands in the carry history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<BrokerLink>,
}

/// How far the launch got. Only `NotSpawned` can become `Consumed`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Launch {
    NotSpawned,
    /// tmux may have been invoked, and no identity was saved.
    Consumed,
    Launched,
    /// tmux definitively reported that it created nothing.
    NotCreated,
    Stopped,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum LaunchState {
    Stopped,
    NeverLaunched,
}

impl Launch {
    fn proof(self) -> Option<LaunchState> {
        match self {
            Self::NotSpawned | Self::NotCreated => Some(LaunchState::NeverLaunched),
            Self::Stopped => Some(LaunchState::Stopped),
            Self::Consumed | Self::Launched => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Outcome {
    NoStep,
    Resumed,
    FailedKept,
    FailedRestored,
    FailedRecordOnly,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Settlement {
    outcome: Outcome,
    /// Present for `failed-record-only`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launch_state: Option<LaunchState>,
    /// Present for `failed-restored`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored: Option<Position>,
    /// The committed broker move and its carries, when the broker moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    broker_move: Option<BrokerLink>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Attempt {
    /// Reserved for the handover that owns this attempt. An attempt that
    /// names one is never pruned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handover_id: Option<String>,
    from_record: RecordProof,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from_broker: Option<BrokerProof>,
    to: Position,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot_id: Option<String>,
    launch: Launch,
    /// Y's identity as the spawn returned it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_identity: Option<Value>,
    /// Y's identity as the native stop proof left it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped_identity: Option<Value>,
    /// Activation, release and any bridge confirmation all succeeded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    succeeded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settlement: Option<Settlement>,
}

impl Attempt {
    fn native(&self) -> Option<Native> {
        let identity = self
            .runtime_identity
            .as_ref()
            .or(self.stopped_identity.as_ref())?;
        Some(Native {
            runtime_identity: Some(identity.clone()),
            ..Native::default()
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Ledger {
    schema_version: String,
    session_id: String,
    session_created_at: String,
    machine: String,
    /// Some earlier launch is not covered. Only a completely recorded
    /// successful resume clears it.
    gap: bool,
    /// The first launch whose carry history is complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_from: Option<Position>,
    record: RecordProof,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    broker: Option<BrokerProof>,
    attempts: Vec<Attempt>,
}

impl Ledger {
    fn new(context: &CliContext, record: &SessionRecord, position: &Position) -> Self {
        Self {
            schema_version: store::SCHEMA.to_string(),
            session_id: record.id.clone(),
            session_created_at: record.created_at.clone(),
            machine: crate::board::machine_identity(None, context),
            gap: true,
            history_from: None,
            record: RecordProof {
                position: position.clone(),
                native: Native::of(record),
            },
            broker: None,
            attempts: Vec::new(),
        }
    }

    fn describes(&self, record: &SessionRecord) -> bool {
        self.session_id == record.id && self.session_created_at == record.created_at
    }

    fn pending(&self) -> usize {
        self.attempts
            .iter()
            .filter(|attempt| attempt.settlement.is_none())
            .count()
    }

    fn attempt_mut(&mut self, launch_id: &str) -> Option<&mut Attempt> {
        self.attempts
            .iter_mut()
            .rfind(|attempt| attempt.to.session_incarnation == launch_id)
    }

    /// Move both tips to what is committed now, keeping the broker's own
    /// process evidence when the record names another launch.
    fn observe(
        &mut self,
        record: &SessionRecord,
        position: &Position,
        broker: Option<&CommittedBroker>,
    ) {
        let native = Native::of(record);
        self.broker = broker.map(|broker| BrokerProof {
            position: broker.position.clone(),
            native: if broker.position == *position {
                Some(native.clone())
            } else {
                self.broker
                    .as_ref()
                    .filter(|known| known.position == broker.position)
                    .and_then(|known| known.native.clone())
                    .or_else(|| {
                        self.attempts
                            .iter()
                            .rfind(|attempt| attempt.to == broker.position)
                            .and_then(Attempt::native)
                    })
            },
            link: broker.link.clone(),
        });
        self.record = RecordProof {
            position: position.clone(),
            native,
        };
    }
}

/// A session this release creates has no earlier resume to account for.
pub(crate) fn created(context: &CliContext, record: &SessionRecord) {
    let Some(position) = Position::of(record) else {
        return;
    };
    if position.runtime_generation != 1 || !store::missing(&context.state_dir, &record.id) {
        return;
    }
    let Ok(committed) = Committed::read(context) else {
        return;
    };
    let Some(broker) = committed
        .broker(record)
        .filter(|broker| broker.position == position && broker.link.is_some())
    else {
        return;
    };
    let mut ledger = Ledger::new(context, record, &position);
    ledger.gap = false;
    ledger.history_from = Some(position.clone());
    ledger.observe(record, &position, Some(&broker));
    let _ = store::save(&context.state_dir, &mut ledger);
}

/// Records one resume. Dropping it settles whatever the exit proved.
pub(super) struct Recorder<'a> {
    context: &'a CliContext,
    session_id: String,
    ledger: Option<Ledger>,
    launch: Option<String>,
}

impl<'a> Recorder<'a> {
    /// Call once the native checks proved `previous` stopped.
    pub(super) fn open(context: &'a CliContext, previous: &SessionRecord, tmux_bin: &Path) -> Self {
        Self {
            context,
            session_id: previous.id.clone(),
            ledger: settle::reconcile_stopped(context, previous, tmux_bin),
            launch: None,
        }
    }

    /// The record that can prove the prior broker stopped. macOS needs the
    /// broker launch's own identity, which a failed resume can leave only
    /// here. Linux proves it from the registry and keeps `previous`.
    pub(super) fn broker_record<'r>(
        &self,
        previous: &'r SessionRecord,
    ) -> std::borrow::Cow<'r, SessionRecord> {
        #[cfg(target_os = "macos")]
        if let Some(record) = self.retained_broker_record(previous) {
            return std::borrow::Cow::Owned(record);
        }
        std::borrow::Cow::Borrowed(previous)
    }

    /// `previous` as the prior broker's launch left it, when that is another
    /// launch and every step since is settled.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn retained_broker_record(&self, previous: &SessionRecord) -> Option<SessionRecord> {
        let ledger = self
            .ledger
            .as_ref()
            .filter(|ledger| ledger.pending() == 0)?;
        let broker = ledger.broker.as_ref()?;
        if broker.position == ledger.record.position {
            return None;
        }
        let native = broker.native.as_ref()?;
        let mut record = previous.clone();
        let runtime = record.runtime.as_mut()?;
        runtime.launch_id = broker.position.session_incarnation.clone();
        runtime.generation = broker.position.runtime_generation;
        for (key, value) in [
            (DELETE_TMUX_IDENTITY_KEY, &native.runtime_identity),
            (
                DELETE_TMUX_PRIOR_IDENTITIES_KEY,
                &native.prior_runtime_identities,
            ),
        ] {
            match value {
                Some(value) => record.extra.insert(key.to_string(), value.clone()),
                None => record.extra.remove(key),
            };
        }
        record.extra.remove(TMUX_RUNTIME_NEVER_LAUNCHED_KEY);
        Some(record)
    }

    /// Save the attempt. Call before any writer can publish `record`.
    pub(super) fn begin(&mut self, record: &SessionRecord) -> Result<(), CliError> {
        let handover_id = crate::coordination::handover::participant::binding(
            &self.context.state_dir,
            &self.session_id,
        )?;
        if handover_id.is_some()
            && (self.ledger.as_ref().is_none_or(|ledger| {
                ledger.gap || ledger.pending() != 0 || ledger.broker.is_none()
            }) || Position::of(record).is_none())
        {
            return Err(unavailable(&self.session_id));
        }
        let (Some(mut ledger), Some(to)) = (self.ledger.take(), Position::of(record)) else {
            return self.leave_unrecorded();
        };
        if ledger.pending() >= MAX_PENDING {
            // Keep every known pending attempt and admit that this one is not.
            ledger.gap = true;
            return match store::save(&self.context.state_dir, &mut ledger) {
                Ok(()) => Ok(()),
                Err(_) => self.leave_unrecorded(),
            };
        }
        let launch = to.session_incarnation.clone();
        ledger.attempts.push(Attempt {
            handover_id,
            from_record: ledger.record.clone(),
            from_broker: ledger.broker.clone(),
            to,
            boot_id: runtime_environment::boot_recovery::current_boot_id(),
            launch: Launch::NotSpawned,
            runtime_identity: None,
            stopped_identity: None,
            succeeded: false,
            settlement: None,
        });
        if store::save(&self.context.state_dir, &mut ledger).is_err() {
            if ledger
                .attempts
                .last()
                .is_some_and(|a| a.handover_id.is_some())
            {
                return Err(unavailable(&self.session_id));
            }
            return self.leave_unrecorded();
        }
        self.launch = Some(launch);
        Ok(())
    }

    /// Nothing may read the saved evidence as covering this attempt. Saved
    /// evidence that already has a gap cannot.
    fn leave_unrecorded(&self) -> Result<(), CliError> {
        let state_dir = &self.context.state_dir;
        if let Ok(saved) = store::load(state_dir, &self.session_id)
            && saved.is_none_or(|ledger| ledger.gap)
        {
            return Ok(());
        }
        store::invalidate(state_dir, &self.session_id)
    }

    /// Native cleanup proved Y and its processes stopped. Call before any
    /// restoration can overwrite the record that holds the proof.
    pub(super) fn stopped(&self, record: &SessionRecord) {
        self.update(|attempt| {
            attempt.launch = Launch::Stopped;
            attempt.stopped_identity = record.extra.get(DELETE_TMUX_IDENTITY_KEY).cloned();
        });
        reached(Boundary::StopSaved);
    }

    /// Broker activation, runtime release and any bridge wait succeeded.
    pub(super) fn resumed(&mut self) {
        self.update(|attempt| attempt.succeeded = true);
        self.settle();
    }

    fn update(&self, change: impl FnOnce(&mut Attempt)) {
        let Some(launch) = self.launch.as_deref() else {
            return;
        };
        let state_dir = &self.context.state_dir;
        if let Ok(Some(mut ledger)) = store::load(state_dir, &self.session_id)
            && let Some(attempt) = ledger.attempt_mut(launch)
        {
            change(attempt);
            // A lost proof leaves the attempt pending.
            let _ = store::save(state_dir, &mut ledger);
        }
    }

    /// Settle from the committed record and registry, once.
    pub(super) fn settle(&mut self) {
        if let Some(launch) = self.launch.take() {
            settle::settle_current(self.context, &self.session_id, &launch);
            reached(Boundary::Settled);
        }
    }
}

impl Drop for Recorder<'_> {
    fn drop(&mut self) {
        // An unwinding resume is an interrupted one. The next resume settles
        // it from what was saved.
        if !std::thread::panicking() {
            self.settle();
        }
    }
}

fn unavailable(session_id: &str) -> CliError {
    CliError::runtime(
        "resume-evidence-unavailable",
        "stale launch evidence could not be replaced or removed",
        Some(json!({ "id": session_id })),
    )
}
