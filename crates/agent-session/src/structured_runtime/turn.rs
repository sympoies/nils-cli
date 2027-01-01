//! One writer owns admission and completion. Provider adapters supply only
//! normalized evidence, never protocol frames or prompt contents.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

use super::delivery::{Proof, Writer};

pub(crate) const OPEN_TOOL_LIMIT: usize = 64;
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Confirmation {
    ProviderWork,
}

impl Confirmation {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ProviderWork => "provider_work",
        }
    }
}

/// Nothing reached the provider for `Busy`, `LoginExpired`,
/// `WorkerUnsettled`, `Unavailable` and `TargetChanged`.
/// NoProviderWork received a terminal response without work, QuotaExhausted
/// one that followed only a quota error. Unconfirmed may have written the
/// prompt. None of these permits replay.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SendRefusal {
    Busy,
    LoginExpired,
    WorkerUnsettled,
    TargetChanged,
    Unavailable,
    NoProviderWork,
    QuotaExhausted {
        /// Epoch seconds, when agy names a reset.
        resets_at: Option<i64>,
    },
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    Idle,
    Busy,
    /// Not idle. A send replaces the worker first, or is refused.
    NeedsWorker,
    Unobservable,
}

/// What control sees without waiting on the bridge loop.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum View {
    Idle,
    Active,
    Reserved,
    /// A worker failed on its login while it still had tool work. Only a
    /// replaced worker can take the next prompt. Idle is not proved.
    NeedsWorker,
    /// Evidence was missing or unattributable. No turn is admitted.
    Closed,
}

pub(crate) type SharedView = Arc<Mutex<View>>;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    NoActiveTurn,
    Interrupted,
    Completed,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refusal {
    Busy,
    TargetChanged,
    Unsupported,
    Unavailable,
    OutcomeUnknown,
}

pub(crate) type Reply = oneshot::Sender<Result<Outcome, Refusal>>;
pub(crate) type SendReply = oneshot::Sender<Result<Confirmation, SendRefusal>>;

pub(crate) enum Event<'a> {
    Work,
    ToolOpened {
        id: &'a str,
        execute: bool,
    },
    ToolClosed(&'a str),
    Permission,
    Usage,
    Terminal {
        request: u64,
        outcome: Outcome,
        without_work: SendRefusal,
        next: View,
    },
    Fatal,
}

pub(crate) struct Active {
    pub(crate) request: u64,
    pub(crate) open_tools: BTreeMap<String, bool>,
    interrupt: Option<Reply>,
    send: Option<SendReply>,
    /// Outlives the sender's wait. Dropping it unsealed proves nothing.
    delivery: Option<Writer>,
}

impl Active {
    pub(crate) fn interrupt_pending(&self) -> bool {
        self.interrupt.is_some()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TurnCapabilities {
    pub(crate) provider_started_turns: bool,
}

pub(crate) struct Tracker {
    next_request: u64,
    pub(crate) active: Option<Active>,
    pub(crate) view: SharedView,
    pub(crate) closed: bool,
    capabilities: TurnCapabilities,
}

impl Tracker {
    pub(crate) fn new(
        view: SharedView,
        first_request: u64,
        capabilities: TurnCapabilities,
    ) -> Self {
        Self {
            next_request: first_request,
            active: None,
            view,
            closed: false,
            capabilities,
        }
    }
    pub(crate) fn take_request_id(&mut self) -> u64 {
        let request = self.next_request;
        self.next_request += 1;
        request
    }

    pub(crate) fn publish(&self, view: View) {
        if let Ok(mut shared) = self.view.lock()
            && *shared != View::Closed
        {
            *shared = view;
        }
    }

    /// Claim idle under the reservation mutex. A continuation already owns
    /// the active reservation from the previous turn.
    pub(crate) fn begin(&mut self, continuation: bool) -> Option<u64> {
        if self.closed || self.active.is_some() {
            return None;
        }
        {
            let mut view = self.view.lock().ok()?;
            let expected = if continuation {
                View::Active
            } else {
                View::Idle
            };
            if *view != expected {
                return None;
            }
            *view = View::Active;
        }
        let request = self.take_request_id();
        self.active = Some(Active {
            request,
            open_tools: BTreeMap::new(),
            interrupt: None,
            send: None,
            delivery: None,
        });
        Some(request)
    }

    /// Attribute work to the current turn, or claim idle when the provider
    /// may initiate a turn. Unattributable work permanently closes admission.
    pub(crate) fn admit_work(&mut self) -> bool {
        if self.active.is_some() {
            return true;
        }
        if self.capabilities.provider_started_turns && self.begin(false).is_some() {
            return true;
        }
        self.close();
        false
    }

    pub(crate) fn observe(&mut self, event: Event<'_>) {
        if self.closed {
            return;
        }
        match event {
            Event::Usage => return,
            Event::Fatal => {
                self.close();
                return;
            }
            Event::Terminal {
                request,
                outcome,
                without_work,
                next,
            } => {
                if !self
                    .active
                    .as_ref()
                    .is_some_and(|t| t.request == request && t.open_tools.is_empty())
                {
                    self.close();
                    return;
                }
                let active = self.active.take().expect("matched active turn");
                if let Some((delivery, proof)) =
                    active.delivery.zip(Proof::without_work(without_work))
                {
                    delivery.seal(proof);
                }
                if let Some(reply) = active.send {
                    let _ = reply.send(Err(without_work));
                }
                if let Some(reply) = active.interrupt {
                    let _ = reply.send(Ok(outcome));
                }
                self.publish(next);
                return;
            }
            _ => {}
        }
        if !self.admit_work() {
            return;
        }
        let active = self.active.as_mut().expect("work has an admitted turn");
        match event {
            Event::ToolOpened { id, execute } => {
                if active.open_tools.len() >= OPEN_TOOL_LIMIT {
                    self.close();
                    return;
                }
                active.open_tools.insert(id.to_owned(), execute);
            }
            Event::ToolClosed(id) => {
                active.open_tools.remove(id);
            }
            _ => {}
        }
        self.confirm_send();
    }

    fn close(&mut self) {
        self.closed = true;
        self.end_unproved();
        self.publish(View::Closed);
    }
    /// End the active turn for waiters whose outcome cannot be proved.
    pub(crate) fn end_unproved(&mut self) {
        if let Some(active) = self.active.take() {
            if let Some(reply) = active.interrupt {
                let _ = reply.send(Err(Refusal::OutcomeUnknown));
            }
            if let Some(reply) = active.send {
                let _ = reply.send(Err(SendRefusal::Unconfirmed));
            }
        }
    }

    /// Register the single interrupt waiter for the active turn.
    pub(crate) fn arm_interrupt(&mut self, reply: Reply) -> Option<u64> {
        let Some(active) = self.active.as_mut() else {
            let _ = reply.send(Ok(Outcome::NoActiveTurn));
            return None;
        };
        if active.interrupt.is_some() {
            let _ = reply.send(Err(Refusal::Busy));
            return None;
        }
        active.interrupt = Some(reply);
        Some(active.request)
    }

    /// Wait for the first provider work of the turn that `begin` opened.
    pub(crate) fn arm_send(&mut self, reply: SendReply) {
        match self.active.as_mut() {
            Some(active) => active.send = Some(reply),
            None => {
                let _ = reply.send(Err(SendRefusal::Unconfirmed));
            }
        }
    }

    /// Keep the proof of the prompt that `begin` opened, until the turn ends.
    pub(crate) fn track(&mut self, delivery: Writer) {
        if let Some(active) = self.active.as_mut() {
            active.delivery = Some(delivery);
        }
    }

    /// Release the turn that `begin` opened for a prompt that was not written.
    pub(crate) fn abandon(&mut self) {
        self.active = None;
        self.publish(View::Idle);
    }

    /// The prompt is attributable once the provider does work for its turn.
    /// The proof is durable before the sender hears of it.
    fn confirm_send(&mut self) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if let Some(delivery) = active.delivery.take() {
            delivery.seal(Proof::ProviderWork);
        }
        if let Some(reply) = active.send.take() {
            let _ = reply.send(Ok(Confirmation::ProviderWork));
        }
    }

    /// Why no turn could be opened.
    pub(crate) fn refusal(&self) -> SendRefusal {
        if self.closed {
            SendRefusal::Unavailable
        } else {
            SendRefusal::Busy
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn unsolicited_work_requires_the_provider_started_turns_capability() {
        for enabled in [false, true] {
            let view = Arc::new(Mutex::new(View::Idle));
            let mut tracker = Tracker::new(
                view.clone(),
                1,
                TurnCapabilities {
                    provider_started_turns: enabled,
                },
            );
            tracker.observe(Event::Usage);
            assert_eq!(*view.lock().unwrap(), View::Idle);
            tracker.observe(Event::Work);
            assert_eq!(
                *view.lock().unwrap(),
                if enabled { View::Active } else { View::Closed }
            );
            assert_eq!(tracker.begin(false), None);
            tracker.observe(Event::Terminal {
                request: 1,
                outcome: Outcome::Completed,
                without_work: SendRefusal::NoProviderWork,
                next: View::Idle,
            });
            assert_eq!(tracker.begin(false), enabled.then_some(2));
        }
    }
}
