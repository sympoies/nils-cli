//! Removal of text a guarded send pasted and then refused to submit.
use std::cell::Cell;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Admission, capture_styled};
use crate::{CliError, run_status_with_timeout, send_submit};

/// Time given to the observations and keys of one cleanup, independent of the
/// admission budget the refusal may already have spent.
const CLEAR_BUDGET: Duration = Duration::from_millis(2500);
/// Round trips budgeted for a wrapped Claude cleanup on top of
/// [`CLEAR_BUDGET`], which keeps covering settle sleeps. The longest path, the
/// terminal-wrap proof then deletion, takes 24 tmux calls: identity, capture
/// and sample, five proof steps of three calls, a final identity, identity and
/// the delete key with its watch, and two post-key reads. Twice that, because
/// one measured round trip is one sample of an unstable latency.
const WRAPPED_CLEANUP_ROUND_TRIPS: u32 = 48;
const CLEAR_POLL: Duration = Duration::from_millis(100);
const CLEAR_SETTLE: Duration = Duration::from_millis(300);

/// What the attempts of one cleanup did so far.
#[derive(Default)]
pub(super) struct Progress<'a> {
    pub(super) claude_row: std::cell::OnceCell<String>,
    pub(super) guard: Option<&'a dyn Fn() -> Result<(), CliError>>,
    pub(super) refusal: std::cell::RefCell<Option<super::live_draft::DraftRefusal>>,
    /// A tmux call of the current attempt used up its own timeout.
    pub(super) timed_out: Cell<bool>,
    /// An attempt may have moved the cursor away from the end of the paste.
    pub(super) moved: Cell<bool>,
    /// The delete key may have reached the pane.
    pub(super) deleting: Cell<bool>,
}

impl Admission<'_> {
    pub(super) fn report_cleared_input(
        &self,
        mut error: CliError,
        text: &str,
        observed_paste: bool,
        (remaining, cleared): (Option<String>, bool),
    ) -> CliError {
        let remaining_input = match remaining.as_deref() {
            Some("") => "empty",
            Some(input) if send_submit::composer_holds(&self.record.agent, input, text) => {
                "pasted_text"
            }
            Some(_) => "different_text",
            None => "unobservable",
        };
        let details = error.0.details.get_or_insert_with(|| json!({}));
        if !details.is_object() {
            *details = json!({});
        }
        details["pasted"] = Value::Bool(true);
        details["cleared"] = Value::Bool(cleared);
        details["paste_observed_before_conflict"] = Value::Bool(observed_paste);
        details["remaining_input"] = json!(remaining_input);
        if let Some(input) = remaining {
            details["remaining_characters"] = json!(input.chars().count());
            details["pasted_text_present"] = json!(!input.is_empty() && input.contains(text));
        }
        error.0.message = format!(
            "{}; {}",
            error.0.message,
            match remaining_input {
                "empty" => "the session input no longer holds the pasted text",
                _ if cleared =>
                    "the observed paste prefix was removed; remaining input matches the observed suffix",
                "pasted_text" => "the session input still holds the pasted text",
                "different_text" if !observed_paste =>
                    "composer text was left unchanged; paste ownership was not verified",
                "different_text" =>
                    "different composer text was preserved; removal of the pasted prefix was not verified",
                _ =>
                    "the composer is unobservable; the pasted text may remain in the session input",
            }
        );
        error
    }

    /// `removed` becomes true only when this cleanup deleted text that it had
    /// read. An input that was already empty can mean that somebody submitted it.
    pub(super) fn clear_pasted(
        &self,
        text: &str,
        observed_paste: bool,
        removed: &mut bool,
    ) -> (Option<String>, bool) {
        let budget = if self.record.agent == "codex" && self.args.notice_envelope {
            // The wrapped notice proof needs multiple cursor observations.
            crate::send::guarded_hold_budget(self.record, true)
        } else if self.owns_claude_paste() {
            self.wrapped_cleanup_budget()
        } else {
            CLEAR_BUDGET
        };
        self.clear_pasted_until(text, observed_paste, Instant::now() + budget, removed)
    }

    /// Only a send admitted against an empty Claude composer owns its paste.
    fn owns_claude_paste(&self) -> bool {
        self.record.agent == "claude"
            && self.args.require_empty_composer
            && !self.args.notice_envelope
    }

    /// A wrapped Claude paste is deleted only after the exact-text proof that
    /// also guards Enter, up to 24 tmux round trips. The proof before Enter
    /// may already have spent the whole send budget because tmux slowed down
    /// after admission. Size the cleanup from one round trip measured now, so
    /// that slowdown cannot leave the paste in the composer.
    fn wrapped_cleanup_budget(&self) -> Duration {
        CLEAR_BUDGET
            + self
                .cleanup_round_trip()
                .map_or(Duration::ZERO, |trip| trip * WRAPPED_CLEANUP_ROUND_TRIPS)
    }

    /// One tmux round trip measured now, independent of the send budget the
    /// refusal may already have spent; `None` when the pane cannot answer. One
    /// call that timed out says nothing about the next, so it is read twice.
    pub(super) fn cleanup_round_trip(&self) -> Option<Duration> {
        let probe = Admission {
            stopped_idle: &Default::default(),
            deadline: Instant::now() + CLEAR_BUDGET,
            context: self.context,
            record: self.record,
            args: self.args,
            tmux_bin: self.tmux_bin,
            verify_composer: self.verify_composer,
        };
        (0..2).find_map(|_| {
            let started = Instant::now();
            // The cleanup identity check reads its three values in one tmux call.
            probe.identity("cleanup").ok()?;
            Some(started.elapsed())
        })
    }

    /// Run one cleanup against an explicit hold deadline, so tests can pin the
    /// budget-expiry receipt with an already-expired deadline instead of racing
    /// a wall-clock floor. [`Self::clear_pasted`] forwards here with the
    /// shipped budget selection.
    pub(super) fn clear_pasted_until(
        &self,
        text: &str,
        observed_paste: bool,
        deadline: Instant,
        removed: &mut bool,
    ) -> (Option<String>, bool) {
        let cleanup = Admission {
            stopped_idle: &Default::default(),
            deadline,
            context: self.context,
            record: self.record,
            args: self.args,
            tmux_bin: self.tmux_bin,
            verify_composer: self.verify_composer,
        };
        let progress = Progress::default();
        loop {
            progress.timed_out.set(false);
            if let Some((input, restored)) =
                cleanup.clear(text, observed_paste, false, removed, &progress)
            {
                return (Some(input), restored);
            }
            // One slow tmux call can outlast its own timeout while the budget
            // is almost untouched. Until the delete key is sent, an attempt
            // only reads and moves the cursor, and the next one proves the
            // text again from the start. A sent delete key is never repeated.
            // A pane that was read in time but cannot be handled is final.
            if !progress.timed_out.get()
                || progress.deleting.get()
                || !self.owns_claude_paste()
                || deadline.saturating_duration_since(Instant::now()) <= CLEAR_POLL
            {
                return (None, false);
            }
            thread::sleep(CLEAR_POLL);
        }
    }

    /// Preserve the shared cleanup keys but never remove a prefix or accept
    /// whitespace-normalized ownership for a saved owner draft.
    pub(super) fn clear_saved_draft(&self, text: &str) -> bool {
        self.clear_live_draft(text, None)
            .is_ok_and(|edit| edit.cleared && edit.composer_empty == Some(true))
    }

    /// Run one tmux call within the remaining budget and note when it used up
    /// its own timeout, as opposed to an answer that is not usable.
    pub(super) fn bounded_call<T>(
        &self,
        stage: &str,
        timed_out: &Cell<bool>,
        call: impl FnOnce(Duration) -> Option<T>,
    ) -> Option<T> {
        let timeout = self.timeout(stage).ok()?;
        let started = Instant::now();
        let answer = call(timeout);
        if answer.is_none() && started.elapsed() >= timeout {
            timed_out.set(true);
        }
        answer
    }

    pub(super) fn clear(
        &self,
        text: &str,
        observed_paste: bool,
        exact_draft: bool,
        removed: &mut bool,
        progress: &Progress<'_>,
    ) -> Option<(String, bool)> {
        let target = format!("{}:0.0", self.record.tmux_session);
        let timed_out = &progress.timed_out;
        let identity =
            || self.bounded_call("cleanup", timed_out, |_| self.identity("cleanup").ok());
        let capture = |stage: &str| {
            self.bounded_call(stage, timed_out, |timeout| {
                capture_styled(self.tmux_bin, &target, timeout)
            })
        };
        let observe = |stage: &str, navigate: bool| {
            if !exact_draft && self.record.agent == "codex" && self.args.notice_envelope {
                return Some((self.codex_notice_input(text, stage)?, false));
            }
            let pane = capture(stage)?;
            self.check_fork(&pane, stage).ok()?;
            if progress.guard.is_some() {
                if self.record.agent == "claude" && !progress.moved.get() {
                    let row = send_submit::claude_edit_row(&pane)?;
                    if progress.claude_row.get_or_init(|| row.clone()) != &row {
                        return None;
                    }
                }
                return Some((
                    send_submit::exact_composer_input(&self.record.agent, &pane)?,
                    false,
                ));
            }
            if self.args.codex_idle_prompt {
                // Joining unproven rows must not authorize Backspace.
                return Some((send_submit::exact_composer_input("codex", &pane)?, false));
            }
            if let Some(input) =
                send_submit::cleanup_composer_input(&self.record.agent, &pane, Some(text))
            {
                return Some((input, false));
            }
            if exact_draft
                || self.record.agent != "claude"
                || !self.args.require_empty_composer
                || self.args.notice_envelope
            {
                return None;
            }
            if navigate {
                send_submit::terminal_layout(&pane, text)?;
                progress.moved.set(true);
                let input = self.prove_terminal_wrap(&pane, text, stage, timed_out)?;
                (input == text).then_some((input, true))
            } else {
                let layout = send_submit::terminal_layout(&pane, text)?;
                let sample = self.terminal_sample(text, stage, layout.end, timed_out)?;
                Some((sample.0, false))
            }
        };
        identity()?;
        let (mut input, mut terminal_proven) = observe("cleanup", true)?;
        if input.is_empty() {
            // A paste can still be rendering: only a second empty read proves it gone.
            self.timeout("cleanup").ok()?;
            thread::sleep(CLEAR_SETTLE);
            (input, terminal_proven) = observe("cleanup", true)?;
            if input.is_empty() {
                return Some((input, true));
            }
        }
        let exact = if exact_draft {
            // Keep the complete rendered row for every comparison after Home.
            // Only the persisted logical text determines the navigation count.
            super::composer::draft_text(
                &self.record.agent,
                &input,
                self.tmux_bin,
                &target,
                self.timeout("cleanup").ok()?,
            )? == text
        } else {
            send_submit::composer_holds(&self.record.agent, &input, text)
        };
        let suffix = input.strip_prefix(text);
        let prefix = !exact_draft
            && observed_paste
            && self.record.agent == "claude"
            && self.args.require_empty_composer
            && suffix.is_some_and(|suffix| !suffix.is_empty())
            && send_submit::cleanup_cursor_cells(&input).is_some();
        if !exact && !prefix {
            return Some((input, false));
        }
        let expected = if prefix {
            suffix?.to_string()
        } else {
            String::new()
        };
        // Claude cursor-counted cleanup removes a prefix from the logical line start,
        // including pasted-only input. Verify both the start and the endpoint
        // reached by walking exactly the known prefix length before deleting.
        // This also verifies spaces omitted by the word-wrapped rendering.
        // The text alone does not tell where an earlier attempt left the cursor.
        let moved = progress.moved.get();
        let recheck = if terminal_proven || moved {
            None
        } else {
            match capture("cleanup") {
                Some(pane) => {
                    self.check_fork(&pane, "cleanup").ok()?;
                    send_submit::exact_composer_input(&self.record.agent, &pane)
                }
                None => None,
            }
        };
        let ready_to_delete = terminal_proven
            || recheck.as_ref().is_some_and(|current| {
                if exact_draft {
                    *current == input
                } else {
                    send_submit::composer_holds(&self.record.agent, current, text)
                }
            });
        // Recheck the rendered row before moving the caret. Count the
        // saved characters even when the rendered row has extra cells.
        if exact_draft && (!ready_to_delete || send_submit::cleanup_cursor_cells(text).is_none()) {
            if progress.guard.is_some() {
                // A failed recheck invalidates the earlier observation.
                return recheck.map(|current| (current, false));
            }
            return Some((input, false));
        }
        let forward = exact_draft
            || !ready_to_delete
                && self.record.agent == "claude"
                && send_submit::cleanup_cursor_cells(&input).is_some();
        // An unchanged cursor does not prove the paste survived the recheck.
        if !ready_to_delete && !forward && (moved || self.record.agent == "claude") {
            return Some((recheck.unwrap_or(input), false));
        }
        let mut proven_end = None;
        if forward {
            // A missing exact recheck requires a cursor proof. Establish
            // focus independently before its first navigation key.
            if self.record.agent == "claude" && recheck.is_none() {
                self.bounded_call("cleanup", timed_out, |timeout| {
                    super::check_claude_focus(
                        self.context,
                        self.record,
                        self.tmux_bin,
                        "cleanup",
                        timeout,
                    )
                    .ok()
                })?;
            }
            self.check_conversation("cleanup").ok()?;
            let mut home = std::process::Command::new(self.tmux_bin);
            home.args(["send-keys", "-t", &target, "C-a"]);
            self.before_edit_key(progress, text, None).ok()?;
            progress.moved.set(true);
            self.bounded_call("cleanup", timed_out, |timeout| {
                run_status_with_timeout(home, "tmux send-keys", timeout).ok()
            })?;
            let mut endpoint: Option<(usize, usize)> = None;
            loop {
                let (pane, coordinates) = self.bounded_call("cleanup", timed_out, |timeout| {
                    super::observation::pane_and_cursor(self.tmux_bin, &target, timeout)
                })?;
                self.check_fork(&pane, "cleanup").ok()?;
                let Some(current) =
                    send_submit::cleanup_composer_input(&self.record.agent, &pane, Some(text))
                else {
                    if self.deadline.saturating_duration_since(Instant::now()) <= CLEAR_POLL {
                        return None;
                    }
                    thread::sleep(CLEAR_POLL);
                    continue;
                };
                if current != input {
                    return Some((current, false));
                }
                let at_target = match endpoint {
                    None => send_submit::cleanup_cursor_at_start(
                        &self.record.agent,
                        &pane,
                        coordinates.0,
                        coordinates.1,
                    ),
                    Some(end) => end == (coordinates.0, coordinates.1),
                };
                if at_target {
                    if let Some(end) = endpoint {
                        if exact_draft {
                            // Prove the logical end with a visible cursor change.
                            // An owner suffix hidden by padding must not be erased.
                            let last = text.chars().next_back()?.to_string();
                            let before = (
                                end.0
                                    .checked_sub(send_submit::cleanup_cursor_cells(&last)?)?,
                                end.1,
                            );
                            // A second Right cannot move at a real end. If a
                            // suffix appeared after Left, it overshoots instead.
                            let restore = if progress.guard.is_some() {
                                &["Right", "Right"][..]
                            } else {
                                &["Right"][..]
                            };
                            for (keys, expected_cursor) in
                                [(&["Right", "Left"][..], before), (restore, end)]
                            {
                                self.identity("cleanup").ok()?;
                                self.before_edit_key(progress, text, None).ok()?;
                                let mut navigate = std::process::Command::new(self.tmux_bin);
                                navigate
                                    .args(["send-keys", "-t", &target, "-N", "1"])
                                    .args(keys);
                                run_status_with_timeout(
                                    navigate,
                                    "tmux send-keys",
                                    self.timeout("cleanup").ok()?,
                                )
                                .ok()?;
                                loop {
                                    let (pane, cursor) = super::observation::pane_and_cursor(
                                        self.tmux_bin,
                                        &target,
                                        self.timeout("cleanup").ok()?,
                                    )?;
                                    self.check_fork(&pane, "cleanup").ok()?;
                                    let current = send_submit::exact_composer_input(
                                        &self.record.agent,
                                        &pane,
                                    )?;
                                    if current != input {
                                        return Some((current, false));
                                    }
                                    if cursor == expected_cursor {
                                        break;
                                    }
                                    if self.deadline.saturating_duration_since(Instant::now())
                                        <= CLEAR_POLL
                                    {
                                        return Some((current, false));
                                    }
                                    thread::sleep(CLEAR_POLL);
                                }
                            }
                        }
                        proven_end = Some(end);
                        break;
                    }
                    endpoint = Some(if exact_draft {
                        (
                            coordinates.0 + send_submit::cleanup_cursor_cells(text)?,
                            coordinates.1,
                        )
                    } else {
                        send_submit::cleanup_prefix_end(&pane, text)?
                    });
                    self.check_conversation("cleanup").ok()?;
                    self.before_edit_key(progress, text, None).ok()?;
                    let mut right = std::process::Command::new(self.tmux_bin);
                    right.args([
                        "send-keys",
                        "-t",
                        &target,
                        "-N",
                        &text.chars().count().to_string(),
                        "Right",
                    ]);
                    self.bounded_call("cleanup", timed_out, |timeout| {
                        run_status_with_timeout(right, "tmux send-keys", timeout).ok()
                    })?;
                    continue;
                }
                if self.deadline.saturating_duration_since(Instant::now()) <= CLEAR_POLL {
                    return None;
                }
                thread::sleep(CLEAR_POLL);
            }
        }
        identity()?;
        // One repeated-key command keeps long pastes inside the cleanup budget.
        let characters =
            if !exact_draft && self.record.agent == "codex" && self.args.notice_envelope {
                let pane = capture_styled(self.tmux_bin, &target, self.timeout("cleanup").ok()?)?;
                // A collapsed Codex paste is one atomic editing unit, regardless
                // of its expanded size. Reobserve before selecting deletion keys.
                send_submit::codex_notice_cursor_path(&pane, text)?.characters
            } else {
                text.chars().count()
            };
        let mut command = std::process::Command::new(self.tmux_bin);
        command.args([
            "send-keys",
            "-t",
            &target,
            "-N",
            &characters.to_string(),
            "BSpace",
        ]);
        let timeout = self.timeout("cleanup").ok()?;
        if progress.guard.is_none() {
            progress.deleting.set(true);
        }
        let sent = super::response::watch(
            self.context,
            self.record,
            self.tmux_bin,
            super::response::Operation::Clear,
            || {
                self.check_conversation("cleanup")?;
                self.before_edit_key(progress, text, proven_end)?;
                progress.deleting.set(true);
                run_status_with_timeout(command, "tmux send-keys", timeout)
            },
        )
        .is_ok();
        if !progress.deleting.get() {
            return None;
        }
        // Rendering can be transiently unobservable while repeated keys are
        // processed. Poll without issuing more keys; only a post-key read can
        // establish restoration, including when tmux timed out.
        let mut last_observed = None;
        loop {
            if self.timeout("cleanup").is_err() {
                return last_observed.map(|input| (input, false));
            }
            let remaining = observe("cleanup", false).map(|(input, _)| input);
            // A timeout cannot invalidate an earlier post-key observation:
            // no further keys were issued. Other unreadable captures do.
            if remaining.is_none() && self.timeout("cleanup").is_err() {
                return last_observed.map(|input| (input, false));
            }
            if remaining.as_deref() == Some(expected.as_str()) {
                *removed = sent;
                return Some((remaining?, true));
            }
            if !sent || self.deadline.saturating_duration_since(Instant::now()) <= CLEAR_POLL {
                return remaining.map(|input| (input, false));
            }
            last_observed = remaining;
            thread::sleep(CLEAR_POLL);
        }
    }
}
