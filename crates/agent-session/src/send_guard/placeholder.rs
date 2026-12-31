//! Ownership is local to one paste after an observed empty admission.
use super::{Admission, GuardArgs, capture_styled, observation};
use crate::{CliContext, CliError, SessionRecord, send_submit};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

/// tmux calls of a placeholder cleanup: the label capture, Home with its
/// identity read, four cursor proofs of up to three identity-fenced reads,
/// three navigation keys, the delete key with its watch, and the final read,
/// about 32. Twice that, because one measured round trip is one sample.
const PLACEHOLDER_CLEANUP_ROUND_TRIPS: u32 = 64;

impl Admission<'_> {
    pub(crate) fn owned_placeholder(&self) -> Option<String> {
        if self.record.agent != "claude" || !self.args.require_empty_composer {
            return None;
        }
        let target = format!("{}:0.0", self.record.tmux_session);
        let pane = capture_styled(self.tmux_bin, &target, self.timeout("submit").ok()?)?;
        self.check_fork(&pane, "submit").ok()?;
        send_submit::claude_paste_placeholder(&pane)
    }

    pub(super) fn prove_placeholder(&self, label: &str, pasted: &str) -> bool {
        Navigation {
            context: self.context,
            record: self.record,
            tmux: self.tmux_bin,
            deadline: self.deadline,
            note: &|pane| {
                self.note_read(pane, pasted);
            },
        }
        .prove(label)
    }

    pub(crate) fn bind_placeholder(&self, known: &mut Option<String>) -> Result<(), CliError> {
        if let Some(label) = self.owned_placeholder() {
            if known.as_ref().is_some_and(|before| before != &label) {
                return Err(self.refusal(
                    "send-composer-mismatch",
                    "paste placeholder changed",
                    "composer",
                    "submit",
                ));
            }
            *known = Some(label);
        }
        Ok(())
    }

    pub(crate) fn report_owned_input(
        &self,
        error: CliError,
        text: &str,
        observed: bool,
        label: Option<&str>,
    ) -> CliError {
        // Once the target changes, a matching line on the new screen cannot
        // prove ownership. Do not start cleanup, even if focus changes back.
        if self.record.agent == "claude"
            && matches!(
                error.code(),
                "send-identity-mismatch"
                    | "send-identity-unobservable"
                    | "conversation-switch-unfollowed"
            )
        {
            let mut error = self.report_cleared_input(error, text, observed, (None, false));
            if let Some(details) = error.details_mut() {
                details["paste_removed"] = json!(false);
            }
            return error;
        }
        let mut removed = false;
        let mut result = self.clear_pasted(text, observed, &mut removed);
        if self.record.agent == "claude"
            && self.args.require_empty_composer
            && (label.is_some()
                || result
                    .0
                    .as_deref()
                    .is_none_or(|input| input.starts_with("[Pasted text #")))
        {
            // A complete atomic-token proof needs four pairs of stable cursor
            // observations, each with an identity read, plus guarded navigation.
            // Use the terminal budget even when the submit budget has expired,
            // and more when tmux is slow now.
            let measured = self.cleanup_round_trip().map_or(Duration::ZERO, |trip| {
                trip * PLACEHOLDER_CLEANUP_ROUND_TRIPS
            });
            let deadline =
                Instant::now() + crate::send::guarded_hold_budget(self.record, false).max(measured);
            let label = label
                .map(str::to_owned)
                .or_else(|| observe(self.record, self.tmux_bin, deadline));
            if let Some(label) = label {
                let navigation = Navigation {
                    context: self.context,
                    record: self.record,
                    tmux: self.tmux_bin,
                    deadline,
                    note: &|_| {},
                };
                if navigation.clear(&label) {
                    result = (Some(String::new()), true);
                    removed = true;
                }
            }
        }
        let mut error = self.report_cleared_input(error, text, observed, result);
        if let Some(details) = error.details_mut() {
            details["paste_removed"] = json!(removed);
        }
        error
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubmitKind {
    Direct,
    StructuredText,
    Image,
}

/// Observe throughout one empty-admitted send; normal Console delivery still
/// receives its authoritative provider acknowledgement after the lock releases.
pub(crate) fn submit_after_empty(
    context: &CliContext,
    record: &SessionRecord,
    text: &str,
    tmux: &Path,
    deadline: Instant,
    kind: SubmitKind,
    mut enter: impl FnMut() -> Result<(), CliError>,
) -> Result<send_submit::SubmitReport, CliError> {
    let structured_text = kind == SubmitKind::StructuredText;
    let navigation = Navigation {
        context,
        record,
        tmux,
        deadline,
        note: &|_| {},
    };
    let target = format!("{}:0.0", record.tmux_session);
    // Whitespace has no text probe. Only an actual opaque marker can establish
    // pending input; ordinary whitespace keeps its single-Enter receipt.
    let probe_text = if text.chars().all(char::is_whitespace) {
        "[Pasted text #1]"
    } else {
        text
    };
    let probe = send_submit::probe(probe_text).expect("nonempty text or paste marker probe");
    let known = RefCell::new(None::<String>);
    let physical = RefCell::new(None);
    let mut attempted = false;
    let unobserved_enter = Cell::new(false);
    let changed = Cell::new(false);
    let conflict_seen = Cell::new(false);
    let result = send_submit::submit_and_confirm(
        "claude",
        &probe,
        deadline,
        |timeout| {
            let pane = crate::capture_visible_pane_with_timeout(tmux, &target, timeout);
            if let Some(current) = pane
                .as_deref()
                .and_then(send_submit::claude_paste_placeholder)
            {
                if known
                    .borrow()
                    .as_ref()
                    .is_some_and(|label| label != &current)
                {
                    changed.set(true);
                } else {
                    *known.borrow_mut() = Some(current);
                }
            }
            if structured_text {
                if pane
                    .as_deref()
                    .is_some_and(|pane| super::readable_conflict(pane, text))
                {
                    conflict_seen.set(true);
                }
                *physical.borrow_mut() = pane.clone();
            }
            pane
        },
        |timeout| crate::send::recorded_tmux_runtime_stopped(tmux, record, timeout),
        || {
            !changed.get()
                && !unobserved_enter.get()
                && crate::activity::controller_state_for_record(context, record)
                    .is_none_or(|turn| turn.phase != crate::activity::TurnPhase::NeedsInput)
        },
        || {
            if structured_text {
                // Also refuses a retry after any poll showed other input.
                if conflict_seen.get() {
                    return Err(CliError::runtime(
                        "send-composer-mismatch",
                        "Claude composer does not match the pasted prompt",
                        None,
                    ));
                }
                let first_enter = !attempted;
                let mut physical = physical.borrow().clone();
                let mut check = |reread| {
                    if reread {
                        physical = crate::capture_visible_pane_with_timeout(
                            tmux,
                            &target,
                            navigation.remaining(),
                        );
                    }
                    let joined = super::capture_joined(tmux, &target, navigation.remaining());
                    let verified = super::verify_claude_before_enter(
                        joined.as_deref(),
                        physical.as_deref(),
                        text,
                        first_enter,
                        &mut known.borrow_mut(),
                        |label| !changed.get() && navigation.prove(label),
                    )?;
                    // The runtime may have changed while the pane was unreadable.
                    if reread && !navigation.identity() {
                        return Err(CliError::runtime(
                            "send-identity-mismatch",
                            "paste runtime identity changed",
                            None,
                        ));
                    }
                    Ok(verified)
                };
                let verified = if first_enter {
                    super::multiline::check_until_pane_visible(deadline, check)?
                } else {
                    check(false)?
                };
                unobserved_enter.set(!verified);
                attempted = true;
                return enter().map(|()| verified);
            }
            let pane = capture_styled(tmux, &target, navigation.remaining()).ok_or_else(|| {
                CliError::runtime(
                    "send-composer-unobservable",
                    "paste composer is unobservable",
                    None,
                )
            })?;
            super::check_fork(record, &pane, "submit")?;
            if let Some(current) = send_submit::claude_paste_placeholder(&pane) {
                if !navigation.identity() {
                    return Err(CliError::runtime(
                        "send-identity-mismatch",
                        "paste runtime identity changed",
                        None,
                    ));
                }
                if changed.get()
                    || known
                        .borrow()
                        .as_ref()
                        .is_some_and(|label| label != &current)
                {
                    return Err(CliError::runtime(
                        "send-composer-mismatch",
                        "paste placeholder changed",
                        None,
                    ));
                }
                *known.borrow_mut() = Some(current.clone());
                if !navigation.prove(&current) {
                    return Err(CliError::runtime(
                        "send-composer-mismatch",
                        "paste placeholder is not the complete logical input",
                        None,
                    ));
                }
            } else if known.borrow().is_none()
                && crate::prompt_delivery::image_composer::is_images_then_placeholder(text)
                && send_submit::claude_marked_composer(&pane).as_deref() == Some(text)
            {
                // Delivery already tied these labels and this one placeholder
                // to the prompt it pasted; Enter needs the composer unchanged.
            } else if known.borrow().is_some() || send_submit::has_claude_paste_placeholder(&pane) {
                return Err(CliError::runtime(
                    "send-composer-mismatch",
                    "paste placeholder changed or has adjacent input",
                    None,
                ));
            } else if match send_submit::direct_composer_observation("claude", &pane) {
                Ok(input) => {
                    !input.is_empty() && !send_submit::composer_holds("claude", &input, text)
                }
                Err(send_submit::Unobserved::RegionNotSingleRow) if kind == SubmitKind::Direct => {
                    // A visible edit vetoes Enter. Only tmux can distinguish a
                    // soft wrap from an extra newline at the same position.
                    if super::readable_conflict(&pane, text) {
                        true
                    } else {
                        let joined = super::capture_joined(tmux, &target, navigation.remaining());
                        if let Some(pane) = &joined {
                            super::check_fork(record, pane, "submit")?;
                        }
                        joined
                            .as_deref()
                            .and_then(send_submit::claude_rendered_input)
                            .is_none_or(|(input, _)| {
                                !send_submit::composer_holds("claude", &input, text)
                            })
                    }
                }
                Err(_) => false,
            } {
                return Err(CliError::runtime(
                    "send-composer-mismatch",
                    "composer contains different input",
                    None,
                ));
            }
            attempted = true;
            enter().map(|()| false)
        },
    );
    if unobserved_enter.get()
        && let Ok(report) = result
    {
        return Ok(send_submit::SubmitReport {
            outcome: send_submit::SubmitOutcome::Unverified,
            enter_presses: report.enter_presses,
            open_dialog: None,
        });
    }
    let mut known = known.into_inner();
    let failure = match result {
        Ok(report)
            if !changed.get()
                && matches!(
                    report.outcome,
                    send_submit::SubmitOutcome::Submitted | send_submit::SubmitOutcome::Queued
                ) =>
        {
            return Ok(report);
        }
        Ok(report) => {
            // Nonopaque sends retain their receipt contract. The HTTP owner
            // separately requires provider acknowledgement after lock release.
            if known.is_none() {
                known = observe(
                    record,
                    tmux,
                    Instant::now() + crate::PANE_OBSERVATION_COMMAND_TIMEOUT,
                );
                if known.is_none() {
                    return Ok(report);
                }
            }
            CliError::runtime(
                "send-submit-unconfirmed",
                "prompt submission was not confirmed",
                Some(
                    json!({"id":record.id,"outcome":report.outcome,"enter_presses":report.enter_presses,"atomic":false}),
                ),
            )
        }
        Err(error) => error,
    };
    let known =
        known.or_else(|| observe(record, tmux, Instant::now() + Duration::from_millis(2500)));
    // Plain text was admitted against an empty composer too. Once Enter
    // was attempted, a matching line could be a new draft.
    if known.is_some() || (kind == SubmitKind::Direct && !attempted) {
        let mut error = report_failure(context, record, tmux, text, failure, known.as_deref());
        if kind != SubmitKind::Image && !attempted {
            mark_cleared_before_enter(&mut error);
        }
        return Err(error);
    }
    let mut error = failure;
    let details = error.0.details.get_or_insert_with(|| json!({}));
    details["pasted"] = json!(true);
    details["cleared"] = json!(false);
    details["remaining_input"] = if structured_text {
        json!(crate::prompt_delivery::post_paste::remaining_input(
            tmux, &target, text
        ))
    } else {
        json!("unobservable")
    };
    Err(error)
}

/// Return whether the cleanup proves that the prompt was never submitted.
pub(crate) fn mark_cleared_before_enter(error: &mut CliError) -> bool {
    if let Some(details) = error.details_mut()
        && details["paste_removed"] == true
        && details["cleared"] == true
        && details["remaining_input"] == "empty"
    {
        details["enter_presses"] = json!(0);
        details["not_sent"] = json!(true);
        return true;
    }
    false
}

/// Return whether the cleanup had no paste to remove.
pub(crate) fn paste_was_gone(error: &CliError) -> bool {
    error
        .details()
        .is_some_and(|details| details["cleared"] == true && details["paste_removed"] == false)
}

struct Navigation<'a> {
    context: &'a CliContext,
    record: &'a SessionRecord,
    tmux: &'a Path,
    deadline: Instant,
    /// Sees each pane read by a proof. A failed proof discards the read.
    note: &'a dyn Fn(&str),
}
impl Navigation<'_> {
    fn remaining(&self) -> Duration {
        self.deadline
            .saturating_duration_since(Instant::now())
            .min(crate::PANE_OBSERVATION_COMMAND_TIMEOUT)
    }
    fn identity(&self) -> bool {
        if self.remaining().is_zero() {
            return false;
        }
        let args = GuardArgs::default();
        Admission {
            stopped_idle: &Default::default(),
            context: self.context,
            record: self.record,
            args: &args,
            tmux_bin: self.tmux,
            verify_composer: false,
            deadline: self.deadline,
        }
        .identity("cleanup")
        .is_ok()
    }
    fn key(&self, keys: &[&str], clear: bool) -> bool {
        if !self.identity() {
            return false;
        }
        let target = format!("{}:0.0", self.record.tmux_session);
        let mut cmd = Command::new(self.tmux);
        cmd.args(["send-keys", "-t", &target, "-N", "1"]).args(keys);
        let sent = || {
            super::check_claude_conversation(self.context, self.record, "cleanup")?;
            crate::run_status_with_timeout(cmd, "tmux send-keys", self.remaining())
        };
        if clear {
            return super::response::watch(
                self.context,
                self.record,
                self.tmux,
                super::response::Operation::Clear,
                sent,
            )
            .is_ok();
        }
        sent().is_ok()
    }
    fn cursor(&self, label: &str, expected: Option<(usize, usize)>) -> Option<(usize, usize)> {
        let target = format!("{}:0.0", self.record.tmux_session);
        // Allow a stale first read and two complete, identity-fenced cursor
        // observations. The window bounds renderer settling; a slow tmux still
        // gets those three reads, bounded by the deadline.
        let until = (Instant::now() + Duration::from_secs(2)).min(self.deadline);
        let mut stable = 0;
        let mut reads = 0;
        loop {
            if !self.identity() {
                return None;
            }
            let (pane, cursor) =
                observation::pane_and_cursor(self.tmux, &target, self.remaining())?;
            reads += 1;
            (self.note)(&pane);
            if crate::conversation::unfollowed::fork_composer(&pane)
                || send_submit::claude_paste_placeholder(&pane).as_deref() != Some(label)
            {
                return None;
            }
            if expected.map_or_else(
                || send_submit::cleanup_cursor_at_start("claude", &pane, cursor.0, cursor.1),
                |wanted| wanted == cursor,
            ) {
                stable += 1;
                if stable == 2 {
                    return Some(cursor);
                }
            } else {
                stable = 0;
            }
            if Instant::now() >= until && reads >= 3 {
                return None;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    fn prove(&self, label: &str) -> bool {
        let target = format!("{}:0.0", self.record.tmux_session);
        if capture_styled(self.tmux, &target, self.remaining())
            .and_then(|pane| {
                (self.note)(&pane);
                if crate::conversation::unfollowed::fork_composer(&pane) {
                    return None;
                }
                send_submit::claude_paste_placeholder(&pane)
            })
            .as_deref()
            != Some(label)
        {
            return false;
        }
        if !self.key(&["C-a"], false) {
            return false;
        }
        let Some(start) = self.cursor(label, None) else {
            return false;
        };
        let end = (start.0 + label.len(), start.1);
        // Observe one atomic paste block and prove the logical end. A hidden
        // owner suffix makes Right/Left return to end, rather than start.
        for (keys, position) in [
            (&["Right"][..], end),
            (&["Right", "Left"][..], start),
            (&["Right"][..], end),
        ] {
            if !self.key(keys, false) || self.cursor(label, Some(position)).is_none() {
                return false;
            }
        }
        true
    }
    fn clear(&self, label: &str) -> bool {
        if !self.prove(label) {
            return false;
        }
        if !self.key(&["BSpace"], true) {
            return false;
        }
        let target = format!("{}:0.0", self.record.tmux_session);
        while !self.remaining().is_zero() {
            if !self.identity() {
                return false;
            }
            if let Some(pane) = capture_styled(self.tmux, &target, self.remaining()) {
                if send_submit::exact_composer_input("claude", &pane).as_deref() == Some("") {
                    return true;
                }
                if send_submit::claude_paste_placeholder(&pane).as_deref() != Some(label) {
                    return false;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

pub(crate) fn observe(record: &SessionRecord, tmux: &Path, deadline: Instant) -> Option<String> {
    if record.agent != "claude" {
        return None;
    }
    let target = format!("{}:0.0", record.tmux_session);
    capture_styled(
        tmux,
        &target,
        deadline
            .saturating_duration_since(Instant::now())
            .min(crate::PANE_OBSERVATION_COMMAND_TIMEOUT),
    )
    .and_then(|pane| send_submit::claude_paste_placeholder(&pane))
}

/// Plain and partial-guard submissions must establish the same empty boundary.
/// This observation never retires or clears an existing owner draft.
pub(crate) fn admit(record: &SessionRecord, tmux: &Path) -> Result<(), CliError> {
    let target = format!("{}:0.0", record.tmux_session);
    let input = capture_styled(tmux, &target, crate::PANE_OBSERVATION_COMMAND_TIMEOUT)
        .ok_or(send_submit::Unobserved::CaptureFailed)
        .and_then(|pane| send_submit::direct_composer_observation("claude", &pane));
    if input.as_deref() == Ok("") {
        return Ok(());
    }
    let (code, message) = if input.is_ok() {
        (
            "send-composer-not-empty",
            "composer contains an owner draft",
        )
    } else {
        (
            "send-composer-unobservable",
            "composer content cannot be observed exactly",
        )
    };
    let mut details = json!({"id":record.id,"stage":"admission","pasted":false,"submitted":false,"atomic":false,"guard":"empty_composer"});
    if let Err(reason) = input {
        details["observation"] = json!(reason.as_str());
    }
    Err(CliError::runtime(code, message, Some(details)))
}

pub(crate) fn report_failure(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
    text: &str,
    error: CliError,
    label: Option<&str>,
) -> CliError {
    let args = GuardArgs {
        require_empty_composer: true,
        ..Default::default()
    };
    let admission = Admission {
        stopped_idle: &Default::default(),
        context,
        record,
        args: &args,
        tmux_bin: tmux,
        verify_composer: true,
        deadline: Instant::now() + Duration::from_millis(2500),
    };
    // Without an observed marker we have no earlier ownership proof.
    // A matching prefix alone must never authorize deletion of mixed input.
    admission.report_owned_input(error, text, label.is_some(), label)
}
