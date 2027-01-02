//! Correlation of one agy ACP prompt turn: work, permission denials and the
//! terminal response, plus the typed interrupt outcomes.
//!
//! The ACP adapter classifies frames for the shared tracker. It keeps no
//! prompt, response or tool content, only counts and opaque tool-call keys.
//! Anything it cannot attribute closes admission for the rest of the bridge:
//! a response is never proof of idle by itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::AsyncWrite;
use tokio::sync::{mpsc, oneshot};

use crate::activity::TurnEventKind;
use crate::activity::agy_turn::{
    AgyTurn, ContinuationRefusal, FailureCause, MAX_DENIALS, Observation,
};
use crate::{CliContext, CliError};

use super::clear::Conversation;
pub(super) use super::control::Command;
use super::protocol;
#[cfg(test)]
use super::send::Confirmation;
use super::send::SendRefusal;

mod command_exits;
mod quota;
use command_exits::CommandExits;

/// Prompt request ids start above the handshake ids.
pub(super) const FIRST_PROMPT_REQUEST: u64 = 100;
/// Denials and attention changes bypass this progress interval.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(2);
/// Updates that carry no work. Everything else counts as provider work.
const METADATA_UPDATES: [&str; 5] = [
    "usage_update",
    "session_info_update",
    "available_commands_update",
    "current_mode_update",
    "config_option_update",
];

use crate::structured_runtime::delivery::Delivery;
use crate::structured_runtime::turn::{self, Event};
pub(crate) use crate::structured_runtime::turn::{
    OPEN_TOOL_LIMIT, Outcome, Refusal, Reply, SendReply, SharedView, View,
};

struct Prompt {
    continuation: bool,
    failure: Option<FailureCause>,
    denials: u32,
    /// Named question calls still open. A pending one holds its attention
    /// sequence.
    questions: BTreeMap<String, Option<u64>>,
    last_progress: Instant,
}

impl Prompt {
    fn new(continuation: bool) -> Self {
        Self {
            continuation,
            failure: None,
            denials: 0,
            questions: BTreeMap::new(),
            last_progress: Instant::now(),
        }
    }

    /// agy 1.6.4 identifies the tool on the first frame. Later updates can
    /// carry only the call ID and status. Never classify the question text.
    fn question_update(
        &mut self,
        id: &str,
        update: &Value,
        sequence: u64,
    ) -> Option<(TurnEventKind, u64)> {
        let status = text(update, "status");
        if matches!(status, Some("completed" | "failed")) {
            return self
                .questions
                .remove(id)?
                .map(|key| (TurnEventKind::AttentionCleared, key));
        }
        if update["sessionUpdate"] == "tool_call"
            && update["kind"] == "other"
            && update["name"] == "ask_question"
        {
            self.questions.entry(id.to_owned()).or_default();
        }
        let pending = self.questions.get_mut(id)?;
        match status {
            Some("pending") if pending.is_none() => {
                *pending = Some(sequence);
                Some((TurnEventKind::AttentionRequested, sequence))
            }
            Some("in_progress") => pending
                .take()
                .map(|key| (TurnEventKind::AttentionCleared, key)),
            _ => None,
        }
    }
}

pub(super) struct Tracker {
    /// The conversation the bridge serves now; a clear replaces it in place.
    conversation: Conversation,
    turn: turn::Tracker,
    sequence: u64,
    prompt: Prompt,
    command_exits: CommandExits,
    recovering: bool,
    needs_worker: bool,
    /// The last turn on this worker ended with a matched login expiry.
    login_expired: bool,
    /// Tool calls that a failed worker left open or reported late. Their
    /// updates say nothing about the worker that replaced it.
    old_tools: BTreeSet<String>,
    /// The request of the last turn that ended.
    ended_request: u64,
}

/// Epoch seconds as the RFC 3339 text of the views and receipts.
pub(crate) fn epoch_text(epoch: i64) -> Option<String> {
    jiff::Timestamp::from_second(epoch)
        .ok()
        .map(|at| at.to_string())
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

impl Tracker {
    pub(super) fn new(conversation: Conversation, view: SharedView) -> Self {
        let tracker = Self {
            conversation,
            turn: turn::Tracker::new(
                view,
                FIRST_PROMPT_REQUEST,
                super::runtime::TURN_CAPABILITIES,
            ),
            sequence: 0,
            prompt: Prompt::new(false),
            command_exits: CommandExits::default(),
            recovering: false,
            needs_worker: false,
            login_expired: false,
            old_tools: BTreeSet::new(),
            ended_request: 0,
        };
        tracker.publish();
        tracker
    }

    fn publish(&self) {
        let view = if self.turn.closed {
            View::Closed
        } else if self.turn.active.is_some() || self.recovering {
            View::Active
        } else if self.needs_worker {
            View::NeedsWorker
        } else {
            View::Idle
        };
        self.turn.publish(view);
    }

    pub(super) fn close(&mut self) {
        self.recovering = false;
        self.turn.observe(Event::Fatal);
    }

    /// The worker that failed on its login still had work. It can be replaced,
    /// but neither idle nor a recovery is proved.
    fn late_tools(&mut self, ids: impl IntoIterator<Item = String>) {
        self.recovering = false;
        self.needs_worker = true;
        self.old_tools.extend(ids);
        if self.old_tools.len() > OPEN_TOOL_LIMIT {
            self.close();
        }
        self.publish();
    }

    fn worker_reloaded(&mut self) {
        self.command_exits = CommandExits::default();
        self.login_expired = false;
        // An idle reload can race a shell reservation, so it leaves the view.
        if std::mem::take(&mut self.needs_worker) {
            self.publish();
        }
    }

    fn observation(&mut self, kind: TurnEventKind, turn: AgyTurn) -> Observation {
        self.sequence += 1;
        Observation {
            request: self.turn.active.as_ref().map_or(0, |active| active.request),
            sequence: self.sequence,
            question: None,
            kind,
            turn,
            failure: None,
        }
    }

    /// Open the turn for a prompt about to be written. The returned request id
    /// is the correlation key of its terminal response.
    pub(super) fn begin(&mut self) -> Option<(u64, Observation)> {
        self.begin_prompt(false)
    }

    fn begin_prompt(&mut self, continuation: bool) -> Option<(u64, Observation)> {
        if self.recovering != continuation {
            return None;
        }
        let request = self.turn.begin(continuation)?;
        self.recovering = false;
        self.prompt = Prompt::new(continuation);
        let observation = self.observation(
            TurnEventKind::TurnStarted,
            AgyTurn {
                restricted_denial_count: 0,
                stop_reason: None,
                continuation_refused: None,
                usage_resets_at: None,
            },
        );
        Some((request, observation))
    }

    /// Keep durable proof for the prompt that `begin` opened. Without it the
    /// prompt must not be written, and the turn is released.
    fn bind(&mut self, delivery: Option<Delivery>) -> Result<(), SendRefusal> {
        let Some(delivery) = delivery else {
            return Ok(());
        };
        match delivery.bind(&self.conversation.get()) {
            Ok(writer) => {
                self.turn.track(writer);
                Ok(())
            }
            Err(refusal) => {
                self.turn.abandon();
                Err(refusal)
            }
        }
    }

    /// The prompt could not be written. The provider state is unknown.
    pub(super) fn begin_failed(&mut self) {
        self.close();
    }

    pub(super) fn arm_interrupt(&mut self, reply: Reply) -> Option<u64> {
        self.turn.arm_interrupt(reply)
    }
    pub(super) fn arm_send(&mut self, reply: SendReply) {
        self.turn.arm_send(reply)
    }
    /// A permission the bridge grants is provider work, not a denial.
    pub(super) fn permitted(&mut self, message: &Value) {
        if !self.turn.admit_work() {
            return;
        }
        let call = &message["params"]["toolCall"];
        if call["kind"] == "execute" {
            self.command_exits.track(text(call, "toolCallId"));
        }
        self.prompt.last_progress = Instant::now();
        self.turn.observe(Event::Permission);
    }

    pub(super) fn denied(&mut self) -> Option<Observation> {
        if !self.turn.admit_work() {
            return None;
        }
        self.prompt.denials = (self.prompt.denials + 1).min(MAX_DENIALS);
        self.prompt.last_progress = Instant::now();
        let turn = AgyTurn {
            restricted_denial_count: self.prompt.denials,
            stop_reason: None,
            continuation_refused: None,
            usage_resets_at: None,
        };
        self.turn.observe(Event::Permission);
        Some(self.observation(TurnEventKind::Progress, turn))
    }

    /// Decode one provider notification or response. Permission requests are
    /// answered by the caller and reported through [`Self::denied`].
    /// `received` is the request that was active when the frame's first byte
    /// arrived. ACP updates name no prompt, so a frame that the provider
    /// started before the active prompt says nothing about it.
    pub(super) fn observe_received(
        &mut self,
        message: &Value,
        received: Option<u64>,
    ) -> Option<Observation> {
        if self.turn.closed {
            return None;
        }
        let attributable = received == self.turn.active.as_ref().map(|active| active.request);
        if message.get("method").is_none() {
            if !attributable {
                self.close();
                return None;
            }
            return self.response(message);
        }
        if message["method"] != "session/update" {
            return None;
        }
        let params = &message["params"];
        // A clear replaces the served conversation; every frame is correlated
        // with the live value, never a snapshot from an earlier generation.
        let current = self.conversation.get();
        if text(params, "sessionId") != Some(current.as_str()) {
            self.close();
            return None;
        }
        let update = &params["update"];
        let kind = text(update, "sessionUpdate")?;
        if METADATA_UPDATES.contains(&kind) {
            if kind == "usage_update" {
                self.turn.observe(Event::Usage);
            }
            return None;
        }
        let tool = matches!(kind, "tool_call" | "tool_call_update");
        let id = text(update, "toolCallId").filter(|_| tool);
        if tool && id.is_none() {
            // Without an ID the work belongs to no known worker or turn.
            self.close();
            return None;
        }
        if let Some(id) = id {
            if self.turn.active.is_none() && self.login_expired {
                self.late_tools([id.to_string()]);
                return None;
            }
            if kind == "tool_call" {
                // The new worker starts its own call under this ID.
                self.old_tools.remove(id);
            } else if self.old_tools.contains(id) {
                return None;
            }
        }
        if self.needs_worker || self.recovering {
            // Other late output of the failed worker. Admission is shut.
            return None;
        }
        if !attributable {
            self.close();
            return None;
        }
        if !self.turn.admit_work() {
            return None;
        }
        if let Some(id) = id {
            let execute = update["kind"] == "execute"
                || self.turn.active.as_ref()?.open_tools.get(id) == Some(&true);
            let terminal = matches!(text(update, "status"), Some("completed" | "failed"));
            self.command_exits.update(id, update, execute, terminal);
            self.turn.observe(if terminal {
                Event::ToolClosed(id)
            } else {
                Event::ToolOpened { id, execute }
            });
            if self.turn.closed {
                return None;
            }
        }
        // agy 1.6.2 emits an executor failure as ordinary assistant text,
        // followed by end_turn. Never retain the error (it can include URLs).
        if kind == "agent_message_chunk"
            && text(&update["content"], "text").is_some_and(|s| {
                let message = s.trim();
                message
                    .strip_prefix("⚠ ")
                    .unwrap_or(message)
                    .starts_with("agent executor error: generating and executing: request failed:")
                    && message.ends_with("oauth2: token expired and refresh token is not set")
            })
        {
            self.prompt.failure = Some(FailureCause::LoginExpired);
            return None;
        }
        if kind == "agent_message_chunk" {
            // The quota error is the last text of its turn. Later text shows
            // that an ordinary answer continued.
            if matches!(
                self.prompt.failure,
                Some(FailureCause::QuotaExhausted { .. })
            ) {
                self.prompt.failure = None;
            }
            if let Some(resets_at) = text(&update["content"], "text")
                .and_then(|text| quota::exhausted(text, jiff::Timestamp::now()))
            {
                self.prompt.failure = Some(FailureCause::QuotaExhausted { resets_at });
                return None;
            }
        }
        // A provider can echo the user's prompt and immediately end the turn.
        // Neither the echo nor an empty text chunk demonstrates agent work.
        let work = match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let content = &update["content"];
                match text(content, "type") {
                    Some("text") => text(content, "text").is_some_and(|s| !s.trim().is_empty()),
                    Some("image" | "audio" | "resource" | "resource_link") => true,
                    _ => false,
                }
            }
            "tool_call" | "tool_call_update" | "plan" => true,
            _ => false,
        };
        if work && !tool {
            self.turn.observe(Event::Work);
        }
        let attention =
            id.and_then(|id| self.prompt.question_update(id, update, self.sequence + 1));
        if attention.is_none() && self.prompt.last_progress.elapsed() < PROGRESS_INTERVAL {
            return None;
        }
        self.prompt.last_progress = Instant::now();
        let turn = AgyTurn {
            restricted_denial_count: self.prompt.denials,
            stop_reason: None,
            continuation_refused: None,
            usage_resets_at: None,
        };
        let Some((kind, question)) = attention else {
            return Some(self.observation(TurnEventKind::Progress, turn));
        };
        let mut observation = self.observation(kind, turn);
        observation.question = Some(question);
        Some(observation)
    }

    /// Observe a frame that arrived whole during the current turn.
    #[cfg(test)]
    pub(super) fn observe(&mut self, message: &Value) -> Option<Observation> {
        let received = self.turn.active.as_ref().map(|active| active.request);
        self.observe_received(message, received)
    }

    fn response(&mut self, message: &Value) -> Option<Observation> {
        let id = message.get("id").and_then(Value::as_u64);
        if id.is_none() || id != self.turn.active.as_ref().map(|active| active.request) {
            self.close();
            return None;
        }
        let active = self.turn.active.as_ref()?;
        let request = active.request;
        let open_ids: BTreeSet<_> = active.open_tools.keys().cloned().collect();
        let open_tools = !open_ids.is_empty();
        let stop = message["result"]["stopReason"].as_str();
        let (kind, reason, outcome) = match (stop, message.get("error")) {
            (Some("end_turn"), None) if self.prompt.failure.is_some() => {
                (TurnEventKind::TurnFailed, "end_turn", Outcome::Failed)
            }
            (Some("end_turn"), None) => {
                (TurnEventKind::TurnCompleted, "end_turn", Outcome::Completed)
            }
            (Some("cancelled"), None) => (
                TurnEventKind::TurnCompleted,
                "cancelled",
                Outcome::Interrupted,
            ),
            (Some(reason @ ("refusal" | "max_tokens" | "max_turn_requests")), None) => {
                (TurnEventKind::TurnFailed, reason, Outcome::Failed)
            }
            // A JSON-RPC error or an unknown stop reason is not attributable.
            _ => {
                self.close();
                return None;
            }
        };
        let denials = self.prompt.denials;
        let failure = self.prompt.failure.filter(|_| reason == "end_turn");
        let expired = matches!(failure, Some(FailureCause::LoginExpired));
        let quota = match failure {
            Some(FailureCause::QuotaExhausted { resets_at }) => Some(resets_at),
            _ => None,
        };
        if open_tools && !expired && quota.is_none() {
            // The response arrived while provider work has no terminal status.
            self.close();
            return None;
        }
        self.login_expired = expired;
        if expired {
            self.old_tools = open_ids;
        }
        // Reserve admission before projecting the failed turn. The recovery
        // path either opens the one continuation or releases this state.
        let eligible =
            expired && !open_tools && !self.prompt.continuation && !active.interrupt_pending();
        // An eligible expiry with an unconfirmed command records why it does
        // not continue: waiting cannot make the exit evidence appear.
        let refusal = match (eligible, self.command_exits.confirmed()) {
            (true, false) => Some(ContinuationRefusal::UnconfirmedCommand),
            _ => None,
        };
        self.recovering = eligible && self.command_exits.confirmed();
        let mut observation = self.observation(
            kind,
            AgyTurn {
                restricted_denial_count: denials,
                stop_reason: Some(reason.to_string()),
                continuation_refused: refusal,
                usage_resets_at: quota.flatten().and_then(epoch_text),
            },
        );
        observation.failure = failure;
        if open_tools && quota.is_some() {
            // The quota error ends the turn, but the open command does not
            // prove idle. agy reports its end outside any turn.
            self.close();
            return Some(observation);
        }
        if open_tools {
            // The matched expiry identifies the failure without proving idle
            // or settling an interrupt while the tool remains open. A newer
            // login can still replace the worker before the next prompt.
            self.needs_worker = true;
            self.turn.end_unproved();
            self.publish();
            return Some(observation);
        }
        self.ended_request = request;
        self.turn.observe(Event::Terminal {
            request,
            outcome,
            without_work: match quota {
                Some(resets_at) => SendRefusal::QuotaExhausted { resets_at },
                None => SendRefusal::NoProviderWork,
            },
            next: if self.recovering {
                View::Active
            } else {
                View::Idle
            },
        });
        Some(observation)
    }
}

/// What the bridge loop reports to activity.
pub(super) enum Report {
    Turn(Observation),
    /// The recorded failed turn of this request was not continued.
    Refused(u64, ContinuationRefusal),
}

pub(super) type Sink<'a> = Box<dyn FnMut(Report) -> bool + 'a>;

/// Observations waiting for activity. A full queue means projection is stuck.
const PROJECTION_QUEUE: usize = 256;
/// Activity is locked by the starting session right after readiness, so a
/// projection retries until this deadline before giving up.
const PROJECTION_DEADLINE: Duration = Duration::from_secs(30);
/// The longest the bridge waits for queued observations to be projected
/// after its loop ends. The limit bounds the total wait for the whole
/// queue: each report retries for its own [`PROJECTION_DEADLINE`] budget,
/// so waiting this long does not give every queued record its full retry
/// budget — later records can still be unwritten when the limit elapses.
const PROJECTION_DRAIN_LIMIT: Duration = PROJECTION_DEADLINE;
const PROJECTION_RETRY: Duration = Duration::from_millis(100);

/// The drain limit the bridge uses after its loop ends. Tests inject a
/// short limit so a held activity lock reaches the drain deadline quickly
/// instead of waiting the production budget.
pub(super) fn projection_drain_limit() -> Duration {
    std::env::var("NILS_AGENT_SESSION_TEST_AGY_PROJECTION_DRAIN_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(PROJECTION_DRAIN_LIMIT)
}

/// The retry deadline the projector applies to each report. Tests inject
/// a short deadline so a projection that cannot land exhausts its retries
/// quickly instead of waiting the production budget.
pub(super) fn projection_deadline() -> Duration {
    std::env::var("NILS_AGENT_SESSION_TEST_AGY_PROJECTION_DEADLINE_MS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(PROJECTION_DEADLINE)
}

/// The projector thread's queue end, kept so the bridge can wait for the
/// queue to drain when its loop ends. Closing the queue ends the thread
/// once every queued report has been projected.
pub(super) struct ProjectionDrain {
    shared: Arc<Mutex<Option<std::sync::mpsc::SyncSender<Report>>>>,
    handle: Option<std::thread::JoinHandle<bool>>,
}

impl ProjectionDrain {
    /// Close the queue and wait up to `limit` for the projector thread to
    /// project every queued report. Returns false when the limit is
    /// reached with the thread still running — some records may be
    /// unwritten, and the thread is left to finish on its own retry
    /// deadline — and also when the thread finished by exhausting a
    /// report's retry deadline: finishing is not success, and the
    /// remaining queue was dropped unprojected.
    pub(super) fn drain(mut self, limit: Duration) -> bool {
        if let Ok(mut shared) = self.shared.lock() {
            shared.take();
        }
        let deadline = Instant::now() + limit;
        loop {
            if self
                .handle
                .as_ref()
                .is_some_and(|handle| handle.is_finished())
            {
                return self
                    .handle
                    .take()
                    .is_some_and(|handle| handle.join().unwrap_or(false));
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Project observations to activity in order on a worker thread, so the bridge
/// loop never waits on a session lock. A projection that cannot complete
/// closes admission: idle can no longer be proved. The returned drain
/// closes the queue and waits for the thread, so a bridge whose loop ends
/// can let queued records land before the process exits.
pub(super) fn projector(
    context: CliContext,
    id: String,
    runtime_id: String,
    conversation: Conversation,
    view: SharedView,
) -> (Sink<'static>, ProjectionDrain) {
    let (send, receive) = std::sync::mpsc::sync_channel::<Report>(PROJECTION_QUEUE);
    let shared = Arc::new(Mutex::new(Some(send)));
    let handle = std::thread::spawn(move || {
        for report in receive {
            let observation = match report {
                Report::Turn(observation) => observation,
                Report::Refused(request, refusal) => {
                    // The failed turn is already recorded. A missing reason
                    // must not hold back later turns or close admission.
                    let _ = crate::activity::agy_turn::note_refusal(
                        &context,
                        &id,
                        &runtime_id,
                        request,
                        refusal,
                    );
                    continue;
                }
            };
            let deadline = Instant::now() + projection_deadline();
            loop {
                // The live conversation: a clear before an observation lands
                // projects it against the conversation the bridge now serves.
                let reported = crate::activity::agy_turn::ingest(
                    &context,
                    &id,
                    &runtime_id,
                    &conversation.get(),
                    observation.clone(),
                );
                if reported.is_ok() {
                    break;
                }
                if Instant::now() >= deadline {
                    if let Ok(mut shared) = view.lock() {
                        *shared = View::Closed;
                    }
                    // The remaining queue is dropped unprojected: report
                    // the failure so the drain does not call it success.
                    return false;
                }
                std::thread::sleep(PROJECTION_RETRY);
            }
        }
        true
    });
    let sink_shared = shared.clone();
    let sink: Sink<'static> = Box::new(move |report| match sink_shared.lock() {
        Ok(shared) => shared
            .as_ref()
            .is_some_and(|send| send.try_send(report).is_ok()),
        Err(_) => false,
    });
    (
        sink,
        ProjectionDrain {
            shared,
            handle: Some(handle),
        },
    )
}

/// The tracker plus what the bridge loop needs to drive it.
pub(super) struct Turns<'a> {
    tracker: Tracker,
    commands: mpsc::Receiver<Command>,
    sink: Sink<'a>,
    /// Provider home whose settings are re-admitted before every prompt.
    settings: Option<PathBuf>,
}

impl<'a> Turns<'a> {
    pub(super) fn new(tracker: Tracker, commands: mpsc::Receiver<Command>, sink: Sink<'a>) -> Self {
        Self {
            tracker,
            commands,
            sink,
            settings: None,
        }
    }

    pub(super) fn guard_settings(mut self, home: PathBuf) -> Self {
        self.settings = Some(home);
        self
    }

    fn settings_admitted(&self) -> Result<(), CliError> {
        match &self.settings {
            Some(home) => super::config::reverify_settings(home),
            None => Ok(()),
        }
    }

    /// A post-clear close can outlive any number of prompts. Allocate it
    /// from the same monotonically increasing sequence to avoid reuse.
    pub(super) fn close_request_id(&mut self) -> u64 {
        self.tracker.turn.take_request_id()
    }

    pub(super) fn active_request(&self) -> Option<u64> {
        self.tracker.turn.active.as_ref().map(|turn| turn.request)
    }

    pub(super) async fn next_command(&mut self) -> Option<Command> {
        self.commands.recv().await
    }

    fn report(&mut self, observation: Option<Observation>) {
        // Activity that cannot record the turn leaves no way to prove idle.
        if observation.is_some_and(|observation| !(self.sink)(Report::Turn(observation))) {
            self.tracker.close();
        }
    }

    pub(super) fn observe_received(&mut self, message: &Value, received: Option<u64>) {
        let observation = self.tracker.observe_received(message, received);
        self.report(observation);
    }

    #[cfg(test)]
    pub(super) fn observe(&mut self, message: &Value) {
        self.observe_received(message, self.active_request());
    }

    pub(super) fn login_expired(&self) -> bool {
        self.tracker.login_expired
    }

    pub(super) fn recovering(&self) -> bool {
        self.tracker.recovering
            && self
                .tracker
                .turn
                .view
                .lock()
                .is_ok_and(|view| *view == View::Active)
    }

    /// Add to the recorded failed turn why nothing continued. Input opens
    /// even if the reason cannot be written.
    pub(super) fn note_refusal(&mut self, refusal: ContinuationRefusal) {
        let _ = (self.sink)(Report::Refused(self.tracker.ended_request, refusal));
    }

    pub(super) fn finish_recovery(&mut self) {
        self.tracker.recovering = false;
        self.tracker.publish();
    }

    pub(super) fn take_queued_command(&mut self) -> Option<Command> {
        self.commands.try_recv().ok()
    }

    /// A new worker is loaded. `late` tool calls of the old one shut admission
    /// until that worker is proved to have ended.
    pub(super) fn worker_reloaded(&mut self, late: BTreeSet<String>) {
        if late.is_empty() {
            self.tracker.worker_reloaded();
        } else if self.tracker.login_expired {
            self.tracker.late_tools(late);
        } else {
            // Late work after any other outcome is not attributable.
            self.tracker.close();
        }
    }

    pub(super) fn needs_worker(&self) -> bool {
        self.tracker
            .turn
            .view
            .lock()
            .is_ok_and(|view| *view == View::NeedsWorker)
    }

    pub(super) fn closed(&self) -> bool {
        self.tracker
            .turn
            .view
            .lock()
            .map_or(true, |view| *view == View::Closed)
    }

    pub(super) fn approval_turn(&self) -> Option<u64> {
        let turn = self.tracker.turn.active.as_ref()?;
        (!turn.interrupt_pending()
            && self
                .tracker
                .turn
                .view
                .lock()
                .is_ok_and(|view| *view == View::Active))
        .then_some(turn.request)
    }

    pub(super) fn idle(&self) -> bool {
        self.tracker.turn.active.is_none()
            && self
                .tracker
                .turn
                .view
                .lock()
                .is_ok_and(|view| *view == View::Idle)
    }

    pub(super) fn close(&mut self) {
        self.tracker.close();
    }

    pub(super) fn permitted(&mut self, message: &Value) {
        self.tracker.permitted(message);
    }

    pub(super) fn denied(&mut self) {
        let observation = self.tracker.denied();
        self.report(observation);
    }

    /// Dispatch the bridge-owned initial prompt or continuation.
    pub(super) async fn prompt(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        conversation: &str,
        text: &str,
    ) -> Result<(), CliError> {
        self.settings_admitted()?;
        let continuation = self.tracker.recovering;
        let Some((request, observation)) = self.tracker.begin_prompt(continuation) else {
            return Err(protocol::provider_unavailable());
        };
        self.report(Some(observation));
        if continuation && self.approval_turn() != Some(request) {
            return Err(protocol::provider_unavailable());
        }
        let written = protocol::write_prompt(input, request, conversation, text).await;
        if written.is_err() {
            self.tracker.begin_failed();
        }
        written
    }

    /// Dispatch one standalone prompt. The tracker opens the turn only while
    /// the bridge is idle, so this loop is the single writer of the session.
    pub(super) async fn send(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        conversation: &str,
        text: &str,
        reply: SendReply,
        finished: oneshot::Receiver<()>,
        delivery: Option<Delivery>,
    ) -> Result<(), CliError> {
        if let Err(error) = self.settings_admitted() {
            // Nothing was written. The bridge ends, so no later prompt can
            // reach agy while its settings are unverified.
            self.tracker.close();
            let _ = reply.send(Err(SendRefusal::Unavailable));
            // Returning ends the listener as well as the provider. Give
            // control its bounded write interval to deliver this refusal.
            let _ = tokio::time::timeout(super::CONTROL_TIMEOUT, finished).await;
            return Err(error);
        }
        let Some((request, observation)) = self.tracker.begin() else {
            let _ = reply.send(Err(self.tracker.turn.refusal()));
            return Ok(());
        };
        if let Err(refusal) = self.tracker.bind(delivery) {
            let _ = reply.send(Err(refusal));
            return Ok(());
        }
        self.report(Some(observation));
        match protocol::write_prompt(input, request, conversation, text).await {
            Ok(()) => {
                self.tracker.arm_send(reply);
                Ok(())
            }
            Err(error) => {
                // Part of the frame may have reached the provider.
                let _ = reply.send(Err(SendRefusal::Unconfirmed));
                self.tracker.begin_failed();
                Err(error)
            }
        }
    }

    pub(super) async fn interrupt(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        conversation: &str,
        reply: Reply,
    ) -> Result<(), CliError> {
        if self.tracker.arm_interrupt(reply).is_none() {
            return Ok(());
        }
        let written = protocol::write_cancel(input, conversation).await;
        if written.is_err() {
            self.tracker.close();
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    const SESSION: &str = "fixture-session";
    const NEXT: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";

    fn fixture() -> (Tracker, SharedView) {
        let view = Arc::new(Mutex::new(View::Idle));
        (Tracker::new(Conversation::new(SESSION), view.clone()), view)
    }

    fn update_for(session: &str, kind: &str, extra: Value) -> Value {
        let mut update = json!({"sessionUpdate": kind});
        update
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":update}})
    }

    fn update(kind: &str, extra: Value) -> Value {
        update_for(SESSION, kind, extra)
    }

    fn response(id: u64, stop: &str) -> Value {
        json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":stop}})
    }

    #[test]
    fn an_answer_explaining_an_expired_login_is_still_work() {
        let (mut tracker, _) = fixture();
        let (id, _) = tracker.begin().unwrap();
        let (reply, mut result) = oneshot::channel();
        tracker.arm_send(reply);
        tracker.observe(&update("agent_message_chunk", json!({"content":{
            "type":"text", "text":"The logged failure was ⚠ agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"
        }})));
        assert_eq!(result.try_recv().unwrap(), Ok(Confirmation::ProviderWork));
        assert_eq!(
            tracker.observe(&response(id, "end_turn")).unwrap().kind,
            TurnEventKind::TurnCompleted
        );
    }

    #[test]
    fn an_answer_that_continues_after_a_quoted_quota_error_is_still_work() {
        let (mut tracker, _) = fixture();
        let (id, _) = tracker.begin().unwrap();
        let (reply, mut result) = oneshot::channel();
        tracker.arm_send(reply);
        for text in [
            "\n⚠ RESOURCE_EXHAUSTED (code 429): Synthetic. Resets in 3h.\n",
            "This line in the log means that the quota was used up.",
        ] {
            tracker.observe(&update(
                "agent_message_chunk",
                json!({"content":{"type":"text","text":text}}),
            ));
        }
        assert_eq!(result.try_recv().unwrap(), Ok(Confirmation::ProviderWork));
        assert_eq!(
            tracker.observe(&response(id, "end_turn")).unwrap().kind,
            TurnEventKind::TurnCompleted
        );
    }

    #[test]
    fn terminal_response_is_correlated_by_request_and_keeps_the_count() {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        assert_eq!(*view.lock().unwrap(), View::Active);
        for expected in 1..=2 {
            let seen = tracker.denied().unwrap();
            assert_eq!(seen.turn.restricted_denial_count, expected);
        }
        let done = tracker.observe(&response(request, "end_turn")).unwrap();
        assert_eq!(done.kind, TurnEventKind::TurnCompleted);
        assert_eq!(done.turn.restricted_denial_count, 2);
        assert_eq!(*view.lock().unwrap(), View::Idle);
    }

    #[test]
    fn stop_reasons_are_distinguished_and_unknown_ones_close() {
        for (stop, kind) in [
            ("cancelled", TurnEventKind::TurnCompleted),
            ("refusal", TurnEventKind::TurnFailed),
            ("max_tokens", TurnEventKind::TurnFailed),
        ] {
            let (mut tracker, _) = fixture();
            let (request, _) = tracker.begin().unwrap();
            let done = tracker.observe(&response(request, stop)).unwrap();
            assert_eq!(done.kind, kind, "{stop}");
            assert_eq!(done.turn.stop_reason.as_deref(), Some(stop));
        }
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        assert!(tracker.observe(&response(request, "novel")).is_none());
        assert_eq!(*view.lock().unwrap(), View::Closed);
    }

    #[test]
    fn missing_or_foreign_evidence_closes_admission() {
        // A response for another request, an update for another session and a
        // permission request with no turn are each unattributable.
        let cases: [fn(&mut Tracker, u64); 3] = [
            |tracker, request| {
                tracker.observe(&response(request + 1, "end_turn"));
            },
            |tracker, _| {
                tracker.observe(&json!({"jsonrpc":"2.0","method":"session/update",
                    "params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk"}}}));
            },
            |tracker, request| {
                tracker.observe(&response(request, "end_turn"));
                tracker.denied();
            },
        ];
        for case in cases {
            let (mut tracker, view) = fixture();
            let (request, _) = tracker.begin().unwrap();
            case(&mut tracker, request);
            assert_eq!(*view.lock().unwrap(), View::Closed);
            assert!(tracker.begin().is_none());
        }
    }

    #[test]
    fn open_tool_work_or_late_work_keeps_admission_closed() {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update(
            "tool_call",
            json!({"toolCallId":"t1","status":"in_progress"}),
        ));
        assert!(tracker.observe(&response(request, "end_turn")).is_none());
        assert_eq!(*view.lock().unwrap(), View::Closed);

        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update(
            "tool_call",
            json!({"toolCallId":"t1","status":"in_progress"}),
        ));
        tracker.observe(&update(
            "tool_call_update",
            json!({"toolCallId":"t1","status":"completed"}),
        ));
        assert!(tracker.observe(&response(request, "end_turn")).is_some());
        assert_eq!(*view.lock().unwrap(), View::Idle);
        // Metadata after the response is not work; a tool call is.
        tracker.observe(&update("usage_update", json!({})));
        assert_eq!(*view.lock().unwrap(), View::Idle);
        tracker.observe(&update(
            "tool_call",
            json!({"toolCallId":"t2","status":"in_progress"}),
        ));
        assert_eq!(*view.lock().unwrap(), View::Closed);
    }

    #[test]
    fn a_switched_conversation_correlates_its_frames_and_closes_on_the_old() {
        // A clear replaces the served conversation mid-bridge: the new
        // conversation's frames correlate, a late frame for the old one is
        // unattributable and closes admission (#4934).
        let (mut tracker, view) = fixture();
        let conversation = tracker.conversation.clone();
        let (request, _) = tracker.begin().unwrap();
        conversation.set(NEXT);
        tracker.observe(&update_for(
            NEXT,
            "agent_message_chunk",
            json!({"content":{"type":"text","text":"synthetic work"}}),
        ));
        assert_eq!(*view.lock().unwrap(), View::Active);
        let done = tracker.observe(&response(request, "end_turn")).unwrap();
        assert_eq!(done.kind, TurnEventKind::TurnCompleted);
        assert_eq!(*view.lock().unwrap(), View::Idle);
        tracker.observe(&update_for(
            SESSION,
            "agent_message_chunk",
            json!({"content":{"type":"text","text":"late"}}),
        ));
        assert_eq!(*view.lock().unwrap(), View::Closed);
    }

    #[test]
    fn late_tool_work_after_an_expiry_ends_the_recovery_without_closing() {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update("agent_message_chunk", json!({"content":{
            "type":"text", "text":"agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"
        }})));
        tracker.observe(&response(request, "end_turn")).unwrap();
        assert!(tracker.recovering);
        tracker.observe(&update(
            "tool_call_update",
            json!({"toolCallId":"t1","kind":"execute","status":"in_progress"}),
        ));
        // Something still ran, so nothing may continue automatically.
        assert!(!tracker.recovering);
        assert!(tracker.begin().is_none());
        assert_eq!(*view.lock().unwrap(), View::NeedsWorker);
    }

    /// A turn that ended with an expired login while call `t1` was open.
    fn expired_with_open_tool() -> (Tracker, SharedView) {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update(
            "tool_call",
            json!({"toolCallId":"t1","kind":"execute","status":"in_progress"}),
        ));
        tracker.observe(&update("agent_message_chunk", json!({"content":{
            "type":"text", "text":"agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"
        }})));
        let failed = tracker.observe(&response(request, "end_turn")).unwrap();
        assert_eq!(failed.kind, TurnEventKind::TurnFailed);
        assert_eq!(*view.lock().unwrap(), View::NeedsWorker);
        assert!(tracker.begin().is_none());
        (tracker, view)
    }

    #[test]
    fn late_updates_of_a_replaced_worker_are_not_work_of_the_new_one() {
        let (mut tracker, view) = expired_with_open_tool();
        let late = |id: &str, status: &str| {
            update(
                "tool_call_update",
                json!({"toolCallId":id,"kind":"execute","status":status}),
            )
        };
        // Neither the end of the open call nor a new one proves idle.
        tracker.observe(&late("t1", "completed"));
        tracker.observe(&late("t2", "in_progress"));
        assert_eq!(*view.lock().unwrap(), View::NeedsWorker);

        tracker.worker_reloaded();
        assert_eq!(*view.lock().unwrap(), View::Idle);
        tracker.observe(&late("t1", "completed"));
        assert_eq!(*view.lock().unwrap(), View::Idle);

        let (request, _) = tracker.begin().unwrap();
        let (reply, mut result) = oneshot::channel();
        tracker.arm_send(reply);
        tracker.observe(&late("t1", "in_progress"));
        tracker.observe(&late("t2", "in_progress"));
        tracker.observe(&response(request, "end_turn"));
        assert_eq!(result.try_recv().unwrap(), Err(SendRefusal::NoProviderWork));
        assert_eq!(*view.lock().unwrap(), View::Idle);

        // A call that the new worker starts under an old ID is its own work.
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update(
            "tool_call",
            json!({"toolCallId":"t1","status":"in_progress"}),
        ));
        tracker.observe(&response(request, "end_turn"));
        assert_eq!(*view.lock().unwrap(), View::Closed);
    }

    #[test]
    fn late_work_after_another_outcome_still_closes() {
        // The same worker finished a later turn, so the expiry is settled.
        let (mut tracker, view) = fixture();
        for expired in [true, false] {
            let (request, _) = tracker.begin().unwrap();
            if expired {
                tracker.observe(&update("agent_message_chunk", json!({"content":{
                    "type":"text", "text":"agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"
                }})));
            }
            tracker.observe(&response(request, "end_turn")).unwrap();
            tracker.recovering = false;
            tracker.publish();
        }
        tracker.observe(&update(
            "tool_call_update",
            json!({"toolCallId":"t1","status":"completed"}),
        ));
        assert_eq!(*view.lock().unwrap(), View::Closed);
    }

    #[test]
    fn late_text_during_a_recovery_neither_closes_nor_ends_it() {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update("agent_message_chunk", json!({"content":{
            "type":"text", "text":"agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"
        }})));
        tracker.observe(&response(request, "end_turn"));
        tracker.observe(&update(
            "agent_message_chunk",
            json!({"content":{"type":"text","text":"late text"}}),
        ));
        assert!(tracker.recovering);
        assert_eq!(*view.lock().unwrap(), View::Active);
    }

    #[test]
    fn a_late_tool_update_without_an_id_closes_a_failed_worker() {
        for open_tool in [false, true] {
            let (mut tracker, view) = fixture();
            let (request, _) = tracker.begin().unwrap();
            if open_tool {
                tracker.observe(&update("tool_call", json!({"toolCallId":"t1"})));
            }
            tracker.observe(&update("agent_message_chunk", json!({"content":{
                "type":"text", "text":"agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"
            }})));
            tracker.observe(&response(request, "end_turn")).unwrap();
            assert_eq!(tracker.recovering, !open_tool);
            tracker.observe(&update("tool_call", json!({"status":"in_progress"})));
            assert_eq!(*view.lock().unwrap(), View::Closed, "open: {open_tool}");
        }
    }

    #[test]
    fn a_reason_that_cannot_be_reported_still_opens_input() {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update("agent_message_chunk", json!({"content":{
            "type":"text", "text":"agent executor error: generating and executing: request failed: synthetic: oauth2: token expired and refresh token is not set"
        }})));
        tracker.observe(&response(request, "end_turn")).unwrap();
        let (_commands, receive) = mpsc::channel(1);
        let mut turns = Turns::new(tracker, receive, Box::new(|_| false));
        turns.note_refusal(ContinuationRefusal::NoNewerLogin);
        turns.finish_recovery();
        assert_eq!(*view.lock().unwrap(), View::Idle);
    }

    #[test]
    fn late_work_during_a_reload_after_another_outcome_closes() {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&response(request, "end_turn")).unwrap();
        let (_commands, receive) = mpsc::channel(1);
        let mut turns = Turns::new(tracker, receive, Box::new(|_| true));
        turns.worker_reloaded(BTreeSet::from(["t1".to_string()]));
        assert_eq!(*view.lock().unwrap(), View::Closed);
    }

    #[test]
    fn unattributable_evidence_still_closes_a_bridge_that_needs_a_worker() {
        let cases: [fn(&mut Tracker); 3] = [
            |tracker| {
                tracker.observe(&response(FIRST_PROMPT_REQUEST, "end_turn"));
            },
            |tracker| {
                tracker.observe(&json!({"jsonrpc":"2.0","method":"session/update",
                    "params":{"sessionId":"other","update":{"sessionUpdate":"tool_call_update"}}}));
            },
            |tracker| {
                tracker.denied();
            },
        ];
        for case in cases {
            let (mut tracker, view) = expired_with_open_tool();
            case(&mut tracker);
            assert_eq!(*view.lock().unwrap(), View::Closed);
            tracker.worker_reloaded();
            assert_eq!(*view.lock().unwrap(), View::Closed);
        }
    }

    #[test]
    fn interrupt_waiter_reports_the_actual_outcome_once() {
        let (mut tracker, _) = fixture();
        let (reply, _) = oneshot::channel();
        assert!(tracker.arm_interrupt(reply).is_none());
        let (request, _) = tracker.begin().unwrap();
        let (first, mut first_rx) = oneshot::channel();
        let (second, mut second_rx) = oneshot::channel();
        assert_eq!(tracker.arm_interrupt(first), Some(request));
        assert!(tracker.arm_interrupt(second).is_none());
        assert_eq!(second_rx.try_recv().unwrap(), Err(Refusal::Busy));
        // The turn completes first: report that, not an interruption.
        tracker.observe(&response(request, "end_turn"));
        assert_eq!(first_rx.try_recv().unwrap(), Ok(Outcome::Completed));
    }

    #[test]
    fn a_cancelled_turn_with_an_open_tool_leaves_the_interrupt_unproved() {
        let (mut tracker, view) = fixture();
        let (request, _) = tracker.begin().unwrap();
        tracker.observe(&update(
            "tool_call",
            json!({"toolCallId":"t1","kind":"execute","status":"in_progress"}),
        ));
        let (reply, mut result) = oneshot::channel();
        assert_eq!(tracker.arm_interrupt(reply), Some(request));
        assert!(tracker.observe(&response(request, "cancelled")).is_none());
        assert_eq!(result.try_recv().unwrap(), Err(Refusal::OutcomeUnknown));
        assert_eq!(*view.lock().unwrap(), View::Closed);
    }

    fn projector_fixture() -> (Sink<'static>, ProjectionDrain) {
        projector(
            CliContext {
                state_dir: PathBuf::from("/nonexistent-agy-test-state"),
                host: None,
            },
            SESSION.into(),
            "runtime-1".into(),
            Conversation::new(SESSION),
            Arc::new(Mutex::new(View::Idle)),
        )
    }

    #[test]
    fn drain_returns_promptly_on_an_empty_queue_and_closes_it() {
        let (mut sink, drain) = projector_fixture();
        let started = Instant::now();
        assert!(drain.drain(Duration::from_secs(10)));
        assert!(started.elapsed() < Duration::from_secs(5));
        // A drained queue accepts no more reports.
        assert!(!sink(Report::Refused(
            FIRST_PROMPT_REQUEST,
            ContinuationRefusal::NoNewerLogin,
        )));
    }

    #[test]
    fn drain_times_out_while_a_projection_cannot_land() {
        let (mut sink, drain) = projector_fixture();
        let observation = Observation {
            request: FIRST_PROMPT_REQUEST,
            sequence: 1,
            question: None,
            kind: TurnEventKind::TurnStarted,
            turn: AgyTurn {
                restricted_denial_count: 0,
                stop_reason: None,
                continuation_refused: None,
                usage_resets_at: None,
            },
            failure: None,
        };
        assert!((sink)(Report::Turn(observation)));
        // No session record exists, so every ingest fails and the projector
        // retries for its own deadline. The drain must give up at its own
        // limit instead of waiting for the projector.
        let started = Instant::now();
        assert!(!drain.drain(Duration::from_millis(200)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn drain_reports_failure_when_the_worker_exhausts_its_retry_deadline() {
        let lock = GlobalStateLock::new();
        // Shorten the per-report retry deadline so the worker gives up
        // quickly instead of waiting the production budget.
        let _deadline = EnvGuard::set(
            &lock,
            "NILS_AGENT_SESSION_TEST_AGY_PROJECTION_DEADLINE_MS",
            "200",
        );
        let (mut sink, drain) = projector_fixture();
        let observation = Observation {
            request: FIRST_PROMPT_REQUEST,
            sequence: 1,
            question: None,
            kind: TurnEventKind::TurnStarted,
            turn: AgyTurn {
                restricted_denial_count: 0,
                stop_reason: None,
                continuation_refused: None,
                usage_resets_at: None,
            },
            failure: None,
        };
        assert!((sink)(Report::Turn(observation)));
        // No session record exists, so every ingest fails. The worker
        // exhausts its retry deadline and drops the rest of the queue;
        // the drain must propagate that failure instead of reporting
        // success once the worker finishes.
        let started = Instant::now();
        assert!(!drain.drain(Duration::from_secs(10)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
