//! Fail-closed observations for guarded terminal sends. These are not a native CAS.
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use clap::Args;
use serde::Serialize;
use serde_json::json;

#[cfg(all(test, target_os = "linux"))]
use crate::restart::test_control::tmux_environment_value;
#[cfg(not(all(test, target_os = "linux")))]
use crate::tmux_environment_value;
use crate::{
    CliContext, CliError, PANE_OBSERVATION_COMMAND_TIMEOUT, PANE_OBSERVATION_MAX_OUTPUT_BYTES,
    SessionRecord, activity, load_session_record, run_output_with_timeout_and_strict_cap,
    send_submit,
};

const POST_PASTE_OBSERVATION_RETRY_WINDOW: Duration = Duration::from_millis(500);
const POST_PASTE_OBSERVATION_RETRY_INTERVAL: Duration = Duration::from_millis(50);

#[cfg(test)]
thread_local! {
    static TEST_RETRY_WINDOW: std::cell::Cell<Duration> = const { std::cell::Cell::new(POST_PASTE_OBSERVATION_RETRY_WINDOW) };
}

pub(crate) mod claude_mailbox;
mod clear;
mod codex_notice;
mod composer;
pub(crate) mod drafts;
pub(crate) mod response;
pub(crate) use composer::require_empty_composer;
#[cfg(test)]
pub(crate) use composer::require_empty_composer_within;
pub(crate) mod key;
mod multiline;
pub(crate) use multiline::{capture_joined, readable_conflict, verify_claude_before_enter};
mod observation;
use observation::IdentityRead;
mod ownership;
mod pasted;
pub(crate) mod placeholder;
mod proof_cost;
#[cfg(test)]
mod tests;
mod text;

#[derive(Clone, Debug, Default, Args)]
pub struct GuardArgs {
    /// An idle-only Codex terminal prompt must preserve any pre-existing draft.
    #[arg(skip)]
    pub(crate) codex_idle_prompt: bool,
    /// Allow the Codex cursor proof for a known paste after clear admission.
    #[arg(skip)]
    pub(crate) codex_clear_prompt: bool,
    /// Structured Claude prompt with an empty composer admitted before paste.
    #[arg(skip)]
    pub(crate) claude_structured_prompt: bool,
    /// A read of this structured send showed a composer conflict. No later
    /// Enter is sent, whatever later reads show.
    #[arg(skip)]
    pub(crate) composer_conflict: std::cell::Cell<bool>,
    /// Structured prompt claim whose dispatch evidence is captured before paste.
    #[arg(skip)]
    pub(crate) receipt_request_id: Option<String>,
    /// Internal admission for a replacement's one-line mailbox wake.
    #[arg(skip)]
    pub(crate) claude_mailbox_native_idle: bool,
    /// Internal marker enabling the notice-only multiline composer verifier.
    #[arg(skip)]
    pub notice_envelope: bool,
    /// Internal provider-visible id for one native Codex dispatch. It lets the
    /// accepted input be found again by id without the acknowledged turn id.
    #[arg(skip)]
    pub client_message_id: Option<String>,
    /// Internal token for one queued idle prompt.
    #[arg(skip)]
    pub expected_idle_ready_boundary: Option<String>,
    /// Require the active runtime launch id to match before delivery.
    #[arg(long, value_name = "INCARNATION")]
    pub expect_runtime: Option<String>,
    /// Require the persisted provider session id to match before delivery.
    #[arg(long, value_name = "SESSION")]
    pub expect_provider_session: Option<String>,
    /// Require provider-reported idle activity and no pending provider event.
    #[arg(long)]
    pub require_idle: bool,
    /// Refuse unless the provider composer is observably empty.
    #[arg(long)]
    pub require_empty_composer: bool,
    /// Persist an at-most-once delivery claim, retained on uncertain outcomes.
    #[arg(long, value_name = "KEY")]
    pub idempotency_key: Option<String>,
}

impl GuardArgs {
    pub(crate) fn enabled(&self) -> bool {
        self.expect_runtime.is_some()
            || self.expect_provider_session.is_some()
            || self.require_idle
            || self.require_empty_composer
            || self.idempotency_key.is_some()
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct GuardReport {
    pub(crate) atomic: bool,
}

pub(crate) struct Admission<'a> {
    pub(crate) stopped_idle: &'a std::cell::RefCell<Option<activity::shadow::StoppedIdle>>,
    pub(crate) context: &'a CliContext,
    pub(crate) record: &'a SessionRecord,
    pub(crate) args: &'a GuardArgs,
    pub(crate) tmux_bin: &'a Path,
    pub(crate) verify_composer: bool,
    pub(crate) deadline: Instant,
}

/// Plain input skips the optional composer and idle guards, but a session
/// name alone cannot identify a runtime across tmux servers.
pub(crate) fn require_runtime_identity(
    context: &CliContext,
    record: &SessionRecord,
    tmux_bin: &Path,
) -> Result<(), CliError> {
    Admission {
        stopped_idle: &Default::default(),
        context,
        record,
        args: &GuardArgs::default(),
        tmux_bin,
        verify_composer: false,
        deadline: Instant::now() + PANE_OBSERVATION_COMMAND_TIMEOUT,
    }
    .identity("admission")
}

impl Admission<'_> {
    pub(crate) fn check_key(&self) -> Result<(), CliError> {
        key::check(
            self.context,
            self.record,
            self.args.idempotency_key.as_deref(),
        )
    }

    pub(crate) fn claim_key(&self) -> Result<key::Attempt, CliError> {
        self.check_conversation("admission")?;
        key::claim(
            self.context,
            self.record,
            self.args.idempotency_key.as_deref(),
        )
    }

    pub(crate) fn check(&self, pasted_text: Option<&str>, stage: &str) -> Result<(), CliError> {
        self.check_with_draft_repair(
            pasted_text,
            stage,
            self.args.expected_idle_ready_boundary.is_none(),
            false,
            false,
        )
    }

    pub(crate) fn check_first_submit(
        &self,
        text: &str,
        mailbox_wake: bool,
    ) -> Result<(), CliError> {
        self.check_with_draft_repair(Some(text), "submit", false, true, mailbox_wake)
    }

    /// Scheduler notices observe an empty composer without stashing or clearing a draft.
    pub(crate) fn check_preserving_draft(&self, stage: &str) -> Result<(), CliError> {
        self.check_with_draft_repair(None, stage, false, false, false)
    }

    pub(crate) fn check_conversation(&self, stage: &str) -> Result<(), CliError> {
        check_claude_conversation(self.context, self.record, stage)
    }

    fn check_fork(&self, pane: &str, stage: &str) -> Result<(), CliError> {
        check_fork(self.record, pane, stage)
    }

    fn check_with_draft_repair(
        &self,
        pasted_text: Option<&str>,
        stage: &str,
        repair_draft: bool,
        settle_paste: bool,
        mailbox_wake: bool,
    ) -> Result<(), CliError> {
        self.timeout(stage)?;
        self.identity(stage)?;
        let runtime = crate::structured_runtime::for_record(self.record);
        if runtime.is_some() {
            // The bridge owns the only writer and has no composer to observe.
            self.check_idle(stage, jiff::Timestamp::now(), runtime)?;
            return self.timeout(stage).map(|_| ());
        }
        if (self.args.require_idle
            || self.args.require_empty_composer
            || self.verify_composer
            || pasted_text.is_some())
            && (!matches!(self.record.agent.as_str(), "claude" | "codex")
                || self.record.runtime.as_ref().is_none_or(|runtime| {
                    runtime.kind != "tmux"
                        && !crate::codex_app_server::runtime_is_supported(self.record)
                }))
        {
            return Err(self.refusal(
                "send-guard-unsupported",
                "provider does not support the requested terminal observation",
                "provider",
                stage,
            ));
        }
        self.check_idle(stage, jiff::Timestamp::now(), runtime)?;
        let observe =
            self.args.require_empty_composer || self.verify_composer || pasted_text.is_some();
        if !observe && self.record.agent == "claude" {
            check_claude_focus(
                self.context,
                self.record,
                self.tmux_bin,
                stage,
                self.timeout(stage)?,
            )?;
        }
        if observe {
            let target = format!("{}:0.0", self.record.tmux_session);
            let observed = match self.observe_composer(
                &target,
                pasted_text,
                stage,
                settle_paste,
                mailbox_wake,
            ) {
                Ok(observed) => observed,
                Err(error) => {
                    if repair_draft
                        && self.args.require_empty_composer
                        && pasted_text.is_none()
                        && stage == "admission"
                        && error
                            .details()
                            .and_then(|details| details["observation"].as_str())
                            .is_some_and(|reason| {
                                self.record.agent != "claude" || reason != "paste-placeholder"
                            })
                    {
                        drafts::observe(self.context, self.record, None)?;
                    }
                    return Err(error);
                }
            };
            let input = observed;
            let cleared = if repair_draft
                && self.args.require_empty_composer
                && pasted_text.is_none()
                && stage == "admission"
            {
                let draft = composer::draft_text(
                    &self.record.agent,
                    &input,
                    self.tmux_bin,
                    &target,
                    self.timeout(stage)?,
                );
                if drafts::observe(self.context, self.record, draft)?
                    && let Some(text) = draft
                {
                    drafts::clear(self, text)?
                } else {
                    false
                }
            } else {
                false
            };
            if let Some(expected) = pasted_text {
                if !send_submit::composer_holds(&self.record.agent, &input, expected) {
                    return Err(self.refusal(
                        "send-composer-mismatch",
                        "composer no longer contains exactly the submitted text",
                        "composer",
                        stage,
                    ));
                }
            } else if (self.args.require_empty_composer || self.args.codex_idle_prompt)
                && !input.is_empty()
                && !cleared
            {
                return Err(self.refusal(
                    "send-composer-not-empty",
                    "composer contains a draft",
                    "empty_composer",
                    stage,
                ));
            }
        }
        // Hooks can publish a switch during the pane read under the record lock.
        self.check_conversation(stage)?;
        // An ingest can queue during the pane read; probe again after it.
        self.check_idle(stage, jiff::Timestamp::now(), runtime)?;
        self.timeout(stage)?;
        Ok(())
    }

    /// A provider redraw can briefly make a post-paste pane capture unusable.
    /// Retry an unusable capture briefly. An empty or visibly incomplete paste
    /// can still be arriving after empty admission, so let it settle within the
    /// send deadline. A readable conflicting draft still refuses immediately.
    fn observe_composer(
        &self,
        target: &str,
        pasted_text: Option<&str>,
        stage: &str,
        settle_paste: bool,
        mailbox_wake: bool,
    ) -> Result<String, CliError> {
        #[cfg(test)]
        let retry_window = TEST_RETRY_WINDOW.get();
        #[cfg(not(test))]
        let retry_window = POST_PASTE_OBSERVATION_RETRY_WINDOW;
        let retryable = stage == "submit" && pasted_text.is_some();
        let mut retry_until = None;
        // A final short-budget capture can time out after an earlier captured
        // pane named the failed parser step. Retain that diagnostic evidence.
        let mut reason = send_submit::Unobserved::CaptureFailed;
        loop {
            let observation = Admission {
                stopped_idle: self.stopped_idle,
                context: self.context,
                record: self.record,
                args: self.args,
                tmux_bin: self.tmux_bin,
                verify_composer: self.verify_composer,
                deadline: retry_until.unwrap_or(self.deadline),
            };
            if retry_until.is_some() {
                observation.identity(stage)?;
            }
            let timeout = observation.timeout(stage)?;
            let join_wrapped = pasted_text.is_some()
                && (self.args.notice_envelope
                    || (self.record.agent == "claude"
                        && self.args.expected_idle_ready_boundary.is_some()
                        && pasted_text.is_some_and(|text| text.contains('\n'))));
            let mut paste_landing = false;
            let input = if join_wrapped && !self.args.notice_envelope {
                multiline::capture(self.tmux_bin, target, timeout).and_then(
                    |(logical, physical, cursor)| {
                        reason = send_submit::Unobserved::PasteNotVerified;
                        let expected = pasted_text?;
                        if [&logical, &physical]
                            .into_iter()
                            .any(|pane| observation.note_read(pane, expected))
                        {
                            return None;
                        }
                        let logical_input =
                            observation.pasted_composer_input(&logical, Some(expected), stage)?;
                        let physical_input =
                            observation.pasted_composer_input(&physical, Some(expected), stage)?;
                        if !send_submit::composer_holds("claude", &logical_input, expected)
                            || !send_submit::composer_holds("claude", &physical_input, expected)
                            || !send_submit::known_multiline_cursor_holds(
                                "claude", &physical, cursor, expected,
                            )
                        {
                            return None;
                        }
                        observation.identity(stage).ok()?;
                        Some(logical_input)
                    },
                )
            } else if join_wrapped {
                capture_notice_pane(self.tmux_bin, target, timeout, true).and_then(
                    |(pane, cursor)| {
                        reason = send_submit::exact_composer_observation(&self.record.agent, &pane)
                            .err()
                            .unwrap_or(send_submit::Unobserved::PasteNotVerified);
                        let input = observation.pasted_composer_input(&pane, pasted_text, stage)?;
                        if self.record.agent == "claude"
                            && pasted_text.is_some_and(|expected| {
                                send_submit::composer_holds("claude", &input, expected)
                            })
                        {
                            reason = send_submit::Unobserved::CaptureFailed;
                            let normal = capture_styled(self.tmux_bin, target, timeout)?;
                            observation.check_fork(&normal, stage).ok()?;
                            reason = send_submit::Unobserved::PasteNotVerified;
                            if !send_submit::known_multiline_cursor_holds(
                                "claude",
                                &normal,
                                cursor,
                                pasted_text?,
                            ) {
                                return None;
                            }
                            observation.identity(stage).ok()?;
                        }
                        Some(input)
                    },
                )
            } else {
                let pane = capture_styled(self.tmux_bin, target, timeout);
                if let Some(pane) = &pane {
                    self.check_fork(pane, stage)?;
                    if stage == "readiness"
                        && self.record.agent == "codex"
                        && !crate::restart::codex_prompt_ready(pane)
                    {
                        return Err(self.refusal(
                            "send-session-not-idle",
                            "Codex has not finished drawing the resumed prompt",
                            "idle",
                            stage,
                        ));
                    }
                    if self.record.agent == "codex" && pasted_text.is_none() {
                        crate::send::codex_switch::admit(pane, stage)?;
                    }
                    reason = send_submit::exact_composer_observation(&self.record.agent, pane)
                        .err()
                        .unwrap_or(send_submit::Unobserved::PasteNotVerified);
                    if pasted_text.is_none()
                        && self.record.agent == "claude"
                        && matches!(
                            reason,
                            send_submit::Unobserved::PastePlaceholder
                                | send_submit::Unobserved::RegionNotSingleRow
                        )
                    {
                        return Err(self.unobserved_composer(reason, stage));
                    }
                }
                pane.and_then(|pane| {
                    if pasted_text.is_some_and(|text| self.note_read(&pane, text)) {
                        return None;
                    }
                    // The short retry bounds getting a fresh pane, not the
                    // cursor proof after a complete wrapped layout appears.
                    let input = self.pasted_composer_input(&pane, pasted_text, stage);
                    if settle_paste
                        && self.args.require_empty_composer
                        && let Some(text) = pasted_text
                    {
                        paste_landing = match input.as_deref() {
                            Some(prefix) => {
                                prefix.len() < text.len()
                                    && text.starts_with(prefix)
                                    && !send_submit::composer_holds(
                                        &self.record.agent,
                                        prefix,
                                        text,
                                    )
                            }
                            None => send_submit::wrapped_paste_is_prefix(
                                &self.record.agent,
                                &pane,
                                text,
                            ),
                        };
                    }
                    input
                })
            };
            // A readable conflict is terminal; only unreadable panes are retried.
            self.refuse_seen_conflict(stage)?;
            if paste_landing {
                retry_until = Some(self.deadline);
                self.idle(stage)?;
            } else if let Some(input) = input {
                return Ok(input);
            }
            if !retryable {
                return Err(self.unobserved_composer(reason, stage));
            }
            let retry_until = *retry_until.get_or_insert_with(|| {
                if mailbox_wake {
                    self.deadline
                } else {
                    (Instant::now() + retry_window).min(self.deadline)
                }
            });
            if Instant::now() >= retry_until {
                return Err(self.unobserved_composer(reason, stage));
            }
            thread::sleep(
                POST_PASTE_OBSERVATION_RETRY_INTERVAL
                    .min(retry_until.saturating_duration_since(Instant::now())),
            );
            if Instant::now() >= retry_until {
                self.timeout(stage)?;
                return Err(self.unobserved_composer(reason, stage));
            }
        }
    }

    pub(crate) fn identity(&self, stage: &str) -> Result<(), CliError> {
        let read = if stage == "cleanup" {
            IdentityRead::Batch
        } else {
            IdentityRead::OrderedBatch
        };
        self.identity_with(stage, read)
    }

    /// Guarded sends and session lists repeat this check, and each extra
    /// process is a round trip that a loaded host pays for.
    fn identity_with(&self, stage: &str, read: IdentityRead) -> Result<(), CliError> {
        let current = load_session_record(self.context, &self.record.id)?;
        if crate::ensure_same_session_identity(self.record, &current).is_err()
            || current
                .provider_resume
                .as_ref()
                .map(|resume| (&resume.provider, &resume.session_id))
                != self
                    .record
                    .provider_resume
                    .as_ref()
                    .map(|resume| (&resume.provider, &resume.session_id))
        {
            return Err(self.refusal(
                "send-identity-mismatch",
                "session identity changed",
                "identity",
                stage,
            ));
        }
        let runtime = current
            .runtime
            .as_ref()
            .filter(|runtime| !runtime.launch_id.is_empty())
            .ok_or_else(|| {
                self.refusal(
                    "send-identity-unobservable",
                    "runtime identity is unavailable",
                    "identity",
                    stage,
                )
            })?;
        if self
            .args
            .expect_runtime
            .as_deref()
            .is_some_and(|expected| expected != runtime.launch_id)
            || self
                .args
                .expect_provider_session
                .as_deref()
                .is_some_and(|expected| {
                    current.provider_resume.as_ref().is_none_or(|resume| {
                        resume.provider != current.agent || resume.session_id != expected
                    })
                })
        {
            return Err(self.refusal(
                "send-identity-mismatch",
                "expected runtime or provider session identity does not match",
                "identity",
                stage,
            ));
        }
        let expected_state = crate::display_path(&self.context.state_dir);
        let unobservable = || {
            // A failed subprocess may have consumed the remaining observation
            // budget. Keep that refusal distinct from unavailable identity.
            self.timeout(stage).err().unwrap_or_else(|| {
                self.refusal(
                    "send-identity-unobservable",
                    "pane runtime identity cannot be observed",
                    "identity",
                    stage,
                )
            })
        };
        let session = &current.tmux_session;
        let values = match read {
            IdentityRead::Single => None,
            IdentityRead::Batch => Some(Vec::from(
                observation::environment(self.tmux_bin, session, self.timeout(stage)?)
                    .ok_or_else(unobservable)?,
            )),
            IdentityRead::OrderedBatch => Some(
                observation::leading_identity_values(self.tmux_bin, session, self.timeout(stage)?)
                    .map_err(|_| unobservable())?,
            ),
        };
        for (index, (name, expected)) in [
            ("AGENT_SESSION_ID", current.id.as_str()),
            ("AGENT_SESSION_STATE_DIR", expected_state.as_str()),
            ("AGENT_SESSION_RUNTIME_ID", runtime.launch_id.as_str()),
        ]
        .into_iter()
        .enumerate()
        {
            let actual = if let Some(values) = &values {
                values.get(index).cloned().ok_or_else(unobservable)?
            } else {
                tmux_environment_value(self.tmux_bin, session, name, self.timeout(stage)?)
                    .map_err(|_| unobservable())?
            };
            if actual != expected {
                return Err(self.refusal(
                    "send-identity-mismatch",
                    "pane runtime identity does not match the session",
                    "identity",
                    stage,
                ));
            }
        }
        // Cleanup and retained-input settlement can have no CLI guard flags.
        if self.args.enabled() || matches!(stage, "cleanup" | "settle") {
            self.check_conversation(stage)?;
        }
        Ok(())
    }

    fn idle(&self, stage: &str) -> Result<(), CliError> {
        self.idle_at(stage, jiff::Timestamp::now())
    }

    pub(crate) fn idle_at(&self, stage: &str, at: jiff::Timestamp) -> Result<(), CliError> {
        self.check_idle(
            stage,
            at,
            crate::structured_runtime::for_record(self.record),
        )
    }
    fn check_idle(
        &self,
        stage: &str,
        at: jiff::Timestamp,
        runtime: Option<crate::structured_runtime::Runtime>,
    ) -> Result<(), CliError> {
        if !self.args.require_idle {
            return Ok(());
        }
        if activity::pending::event_pending(self.context, &self.record.id).map_err(|_| {
            self.refusal(
                "send-idle-unobservable",
                "provider ingress state cannot be observed",
                "idle",
                stage,
            )
        })? {
            return Err(self.refusal(
                "send-provider-event-pending",
                "provider event ingestion is pending",
                "idle",
                stage,
            ));
        }
        if let Some(runtime) = runtime {
            return match runtime.readiness(self.context, self.record) {
                crate::structured_runtime::Readiness::Idle => Ok(()),
                // The send replaces the worker between admission and its claim.
                crate::structured_runtime::Readiness::NeedsWorker if stage == "admission" => Ok(()),
                crate::structured_runtime::Readiness::Busy
                | crate::structured_runtime::Readiness::NeedsWorker => {
                    Err(self.refusal("send-session-not-idle", "session is working", "idle", stage))
                }
                crate::structured_runtime::Readiness::Unobservable => Err(self.refusal(
                    "send-idle-unobservable",
                    "bridge idle state cannot be observed",
                    "idle",
                    stage,
                )),
            };
        }
        if self.args.claude_mailbox_native_idle {
            return self.check_claude_mailbox_idle(stage);
        }
        if crate::codex_app_server::runtime_is_supported(self.record) {
            // Native idle may replace stale hook progress, never outstanding
            // attention. --allow-blocked cannot override the requested guard.
            if activity::state_for_view(self.context, self.record).is_some_and(|state| {
                state.phase == activity::TurnPhase::NeedsInput
                    || state
                        .current_turn
                        .as_ref()
                        .is_some_and(|turn| turn.attention.is_some())
            }) {
                return Err(self.refusal(
                    "send-session-not-idle",
                    "session has pending attention",
                    "idle",
                    stage,
                ));
            }
            return crate::codex_app_server::guarded::idle(self.record, self.deadline).map_err(
                |error| {
                    error.annotate(self.refusal(
                        error.code(),
                        "native thread idle or identity could not be verified",
                        "idle",
                        stage,
                    ))
                },
            );
        }
        let admitted = self.stopped_idle.borrow();
        let was_bound = stage != "admission" && admitted.is_some();
        let proof = if stage == "admission" || admitted.is_some() {
            activity::shadow::stopped_claude_idle(
                self.context,
                self.record,
                if stage == "admission" {
                    None
                } else {
                    admitted.as_ref()
                },
                at,
            )
        } else {
            None
        };
        drop(admitted);
        if let Some(proof) = proof {
            *self.stopped_idle.borrow_mut() = Some(proof);
            return Ok(());
        }
        // A failed observation never preserves an earlier authorization.
        self.stopped_idle.borrow_mut().take();
        if was_bound {
            return Err(self.refusal(
                "send-idle-unobservable",
                "the admitted stopped-turn idle evidence changed or became unavailable",
                "idle",
                stage,
            ));
        }
        let state = activity::state_for_view(self.context, self.record);
        // A resumed tmux Codex emits no idle hook before its first turn.
        // Only restart observes the empty composer without sending input.
        // Check startup on both sides of the pane read, without recording idle.
        if stage == "readiness"
            && self.args.require_empty_composer
            && self.record.agent == "codex"
            && state.as_ref().is_some_and(|state| {
                state.phase == activity::TurnPhase::Starting && state.current_turn.is_none()
            })
        {
            return Ok(());
        }
        if state.as_ref().is_some_and(|state| {
            state.phase == activity::TurnPhase::Unknown
                && activity::state_view::completion_uncertainty::claude_stalled(
                    self.context,
                    self.record,
                    at,
                )
        }) {
            let mut error = self.refusal(
                "send-completion-evidence-missing",
                "provider completion evidence is missing and the Stop is stalled. Inspect activity status for runtime-bound provider idle evidence",
                "idle",
                stage,
            );
            if let Some(details) = error.details_mut() {
                details["reason"] = json!(COMPLETION_EVIDENCE_STALLED);
            }
            return Err(error);
        }
        if state.as_ref().is_some_and(|state| {
            state.phase == activity::TurnPhase::Unknown
                && state.diagnostic.as_ref().is_some_and(|diagnostic| {
                    diagnostic.reason == "completion_evidence_missing"
                        || (diagnostic.reason == "claude_turn_outcome_unknown"
                            && activity::controller_state_for_record(self.context, self.record)
                                .and_then(|state| state.diagnostic)
                                .is_some_and(|diagnostic| {
                                    diagnostic.reason == "completion_evidence_pending"
                                }))
                })
        }) {
            return Err(self.refusal(
                "send-completion-evidence-missing",
                "provider completion evidence is missing; inspect activity status and retry after fresh runtime-bound provider idle evidence",
                "idle",
                stage,
            ));
        }
        let state = state
            .filter(|state| {
                state.phase != activity::TurnPhase::Unknown
                    && state.source.kind == activity::SourceKind::ProviderHook
                    && matches!(
                        state.source.confidence,
                        activity::Confidence::Authoritative | activity::Confidence::Observed
                    )
            })
            .ok_or_else(|| {
                self.refusal(
                    "send-idle-unobservable",
                    "provider-reported idle activity is unavailable",
                    "idle",
                    stage,
                )
            })?;
        if state.phase != activity::TurnPhase::Waiting || state.current_turn.is_some() {
            return Err(self.refusal(
                "send-session-not-idle",
                "session is not idle",
                "idle",
                stage,
            ));
        }
        Ok(())
    }

    fn timeout(&self, stage: &str) -> Result<Duration, CliError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        #[cfg(all(test, target_os = "linux"))]
        let remaining = crate::restart::test_control::remaining(self.deadline).unwrap_or(remaining);
        if remaining.is_zero() {
            return Err(self.refusal(
                "send-guard-observation-timeout",
                "guard observation budget expired",
                "observation",
                stage,
            ));
        }
        let timeout = remaining.min(PANE_OBSERVATION_COMMAND_TIMEOUT);
        #[cfg(test)]
        let timeout = crate::send::test_budget::current().unwrap_or(timeout);
        Ok(timeout)
    }

    fn refusal(&self, code: &str, message: &str, guard: &str, stage: &str) -> CliError {
        refusal(
            self.record,
            code,
            message,
            guard,
            stage,
            stage == "submit" && self.verify_composer,
        )
    }
}

fn refusal(
    record: &SessionRecord,
    code: &str,
    message: &str,
    guard: &str,
    stage: &str,
    pasted: bool,
) -> CliError {
    CliError::runtime(
        code,
        message,
        Some(json!({"id": record.id,
            "guard": guard, "stage": stage, "atomic": false, "pasted": pasted, "submitted": false,
            "safe_to_retry": stage == "admission"})),
    )
}

/// Key-only input, native notices and the last check before a direct paste
/// have no composer proof of their own.
pub(crate) fn check_claude_focus(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    stage: &str,
    timeout: Duration,
) -> Result<(), CliError> {
    let target = crate::managed_tmux_pane_target(&record.tmux_session);
    match crate::capture_visible_pane_with_timeout(tmux, &target, timeout) {
        Some(pane) => check_fork(record, &pane, stage),
        None => {
            // For a pending approval, the missing screen is the permission
            // dialog. Preserve that refusal without authorizing any key.
            if let Some(_ingress) = activity::pending::probe_lock(context, &record.id)?
                && activity::claude_attention::has_permission(context, record)?
            {
                return Err(crate::cli::permission::unobservable_dialog());
            }
            Err(observation::unobserved_composer(
                record,
                send_submit::Unobserved::CaptureFailed,
                stage,
                false,
            ))
        }
    }
}

fn check_fork(record: &SessionRecord, pane: &str, stage: &str) -> Result<(), CliError> {
    if record.agent == "claude" && crate::conversation::unfollowed::fork_composer(pane) {
        return Err(refusal(
            record,
            "conversation-switch-unfollowed",
            "Return to the main Claude conversation before sending",
            "conversation",
            stage,
            false,
        ));
    }
    Ok(())
}

pub(crate) fn check_claude_conversation(
    context: &CliContext,
    record: &SessionRecord,
    stage: &str,
) -> Result<(), CliError> {
    if record.agent != "claude" || crate::structured_runtime::for_record(record).is_some() {
        return Ok(());
    }
    let (code, message) = match crate::conversation::observed_binding_matches(context, record) {
        Ok(true) => return Ok(()),
        Ok(false) => ("send-identity-mismatch", "Claude conversation changed"),
        Err(_) => (
            "send-identity-unobservable",
            "Claude conversation cannot be observed",
        ),
    };
    Err(refusal(record, code, message, "identity", stage, false))
}

pub(crate) const COMPLETION_EVIDENCE_STALLED: &str = "completion-evidence-stalled";

pub(crate) fn completion_evidence_stalled(error: &CliError) -> bool {
    error.code() == "send-completion-evidence-missing"
        && error
            .details()
            .and_then(|details| details["reason"].as_str())
            == Some(COMPLETION_EVIDENCE_STALLED)
}

pub(crate) fn capture_styled(tmux_bin: &Path, target: &str, timeout: Duration) -> Option<String> {
    #[cfg(all(test, target_os = "linux"))]
    if let Some(pane) = crate::restart::test_control::capture(tmux_bin) {
        return pane;
    }
    #[cfg(test)]
    let timeout = crate::send::test_budget::current().unwrap_or(timeout);
    let mut command = std::process::Command::new(tmux_bin);
    // Preserve occupied trailing spaces without padding the row to pane width.
    command.args(["capture-pane", "-p", "-e", "-N", "-T", "-t", target]);
    let output =
        run_output_with_timeout_and_strict_cap(command, timeout, PANE_OBSERVATION_MAX_OUTPUT_BYTES)
            .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn capture_notice_pane(
    tmux_bin: &Path,
    target: &str,
    timeout: Duration,
    join_wrapped: bool,
) -> Option<(String, (usize, usize))> {
    let mut command = std::process::Command::new(tmux_bin);
    command.args(["capture-pane", "-p", "-e", "-N", "-T"]);
    if join_wrapped {
        command.arg("-J");
    }
    command.args([
        "-t",
        target,
        ";",
        "display-message",
        "-p",
        "-t",
        target,
        "#{cursor_x} #{cursor_y}",
    ]);
    let output =
        run_output_with_timeout_and_strict_cap(command, timeout, PANE_OBSERVATION_MAX_OUTPUT_BYTES)
            .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim_end_matches('\n');
    let (pane, cursor) = text.rsplit_once('\n')?;
    let mut coordinates = cursor.split_whitespace();
    let x = coordinates.next()?.parse().ok()?;
    let y = coordinates.next()?.parse().ok()?;
    if coordinates.next().is_some() {
        return None;
    }
    Some((pane.to_owned(), (x, y)))
}
