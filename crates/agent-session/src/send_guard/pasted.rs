//! Prove a complete wrapped paste before Enter, including hidden separators.
use super::{
    Admission, multiline,
    observation::{self, IdentityRead},
};
use crate::{run_status_with_timeout, send_submit};
use std::{
    cell::Cell,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, PartialEq, Eq)]
enum WrappedProofObservation {
    Exact(String),
    Mismatch(String),
    Unobservable,
}

fn classify_wrapped_proof(expected: &str, observed: Option<String>) -> WrappedProofObservation {
    match observed {
        Some(input) if input == expected => WrappedProofObservation::Exact(input),
        Some(input) => WrappedProofObservation::Mismatch(input),
        _ => WrappedProofObservation::Unobservable,
    }
}

impl Admission<'_> {
    pub(crate) fn check_clear_submit(
        &self,
        text: &str,
        placeholder: &mut Option<String>,
    ) -> Result<(), crate::CliError> {
        if self.record.agent != "claude" {
            return self.check_first_submit(text, false);
        }
        let target = format!("{}:0.0", self.record.tmux_session);
        let physical = super::capture_styled(self.tmux_bin, &target, self.timeout("submit")?);
        // Clear has no later provider acknowledgement to resolve an unverified Enter.
        if !self.verify_claude_submit(text, physical.as_deref(), true, placeholder)? {
            return Err(
                self.unobserved_composer(send_submit::Unobserved::PasteNotVerified, "submit")
            );
        }
        self.refuse_seen_conflict("submit")?;
        self.check_conversation("submit")
    }

    pub(super) fn pasted_composer_input(
        &self,
        pane: &str,
        pasted: Option<&str>,
        stage: &str,
    ) -> Option<String> {
        self.check_fork(pane, stage).ok()?;
        if stage != "recovery"
            && self.record.agent == "claude"
            && self.args.require_empty_composer
            && let Some(text) = pasted
            && let Some(label) = send_submit::claude_paste_placeholder(pane)
        {
            return self
                .prove_placeholder(&label, text)
                .then(|| text.to_owned());
        }
        if self.args.notice_envelope
            && self.record.agent == "codex"
            && let Some(text) = pasted
            && send_submit::codex_notice_cursor_path(pane, text).is_some()
        {
            return self.codex_notice_input(text, stage);
        }
        if (self.args.notice_envelope
            || (self.record.agent == "claude"
                && self.args.expected_idle_ready_boundary.is_some()
                && pasted.is_some_and(|text| text.contains('\n'))))
            && let Some(input) = pasted.and_then(|text| {
                if self.args.notice_envelope {
                    send_submit::known_multiline_input(&self.record.agent, pane, text)
                } else {
                    send_submit::known_multiline_prompt_input(&self.record.agent, pane, text)
                }
            })
        {
            if self.record.agent == "codex"
                && pasted.is_some_and(|text| send_submit::composer_holds("codex", &input, text))
            {
                return self.codex_notice_input(pasted?, stage);
            }
            return Some(input);
        }
        if let Some(input) = send_submit::exact_composer_input(&self.record.agent, pane) {
            return Some(input);
        }
        // Only a send admitted against an empty composer owns the known paste.
        // Cleanup's general joined-row fallback is not submit evidence.
        if !self.args.require_empty_composer && !self.args.codex_idle_prompt {
            return None;
        }
        let text = pasted?;
        let agent = self.record.agent.as_str();
        if self.args.codex_clear_prompt
            && send_submit::codex_paste_cursor_path(pane, text).is_some()
        {
            return self.codex_paste_input(pane, text, stage);
        }
        if let Some(layout) = self.paste_layout(pane, text, stage) {
            return self.prove_layout(text, stage, layout, false, &Cell::default());
        }
        if agent != "claude" || self.args.notice_envelope {
            return None;
        }
        self.prove_terminal_wrap(pane, text, stage, &Cell::default())
    }

    fn paste_layout(
        &self,
        pane: &str,
        text: &str,
        stage: &str,
    ) -> Option<send_submit::WrappedLayout> {
        send_submit::wrapped_layout(&self.record.agent, pane, text, stage == "recovery")
            .filter(|layout| !self.args.codex_idle_prompt || layout.ruled)
    }

    /// `timed_out` reports a tmux call that used up its own timeout.
    pub(super) fn prove_terminal_wrap(
        &self,
        pane: &str,
        text: &str,
        stage: &str,
        timed_out: &Cell<bool>,
    ) -> Option<String> {
        let layout = send_submit::terminal_layout(pane, text)?;
        let (input, _, _) = self.terminal_sample(text, stage, layout.end, timed_out)?;
        if input != text {
            return Some(input);
        }
        self.prove_layout(
            text,
            stage,
            send_submit::WrappedLayout {
                input,
                end: layout.end,
                ruled: false,
                checkpoints: Vec::new(),
            },
            true,
            timed_out,
        )
    }

    pub(crate) fn terminal_sample(
        &self,
        text: &str,
        stage: &str,
        end: (usize, usize),
        timed_out: &Cell<bool>,
    ) -> Option<(String, String, (usize, usize))> {
        let target = format!("{}:0.0", self.record.tmux_session);
        let (logical, physical, cursor) = self.bounded_call(stage, timed_out, |timeout| {
            multiline::capture(self.tmux_bin, &target, timeout)
        })?;
        self.check_fork(&logical, stage).ok()?;
        self.check_fork(&physical, stage).ok()?;
        self.note_read(&logical, text);
        let input = send_submit::claude_joined_input(&logical)?;
        // A readable change is a veto, even if its geometry is no longer usable.
        if input != text {
            return Some((input, physical, cursor));
        }
        let layout = send_submit::terminal_layout(&physical, text)?;
        if send_submit::exact_composer_input("claude", &logical)? != text || layout.end != end {
            return None;
        }
        Some((input, physical, layout.normalize_cursor(cursor)))
    }

    fn prove_layout(
        &self,
        text: &str,
        stage: &str,
        layout: send_submit::WrappedLayout,
        terminal: bool,
        timed_out: &Cell<bool>,
    ) -> Option<String> {
        let agent = self.record.agent.as_str();
        let send_submit::WrappedLayout {
            input,
            end,
            checkpoints,
            ..
        } = layout;
        if !send_submit::composer_holds(agent, &input, text) {
            // The wrapped composer is readable, but does not contain only our
            // paste. Preserve the mismatch as an immediate refusal instead of
            // treating it as a transient observation and retrying into a later
            // composer state that may no longer show the owner draft.
            return Some(input);
        }
        let target = format!("{}:0.0", self.record.tmux_session);
        let identity = || {
            self.bounded_call(stage, timed_out, |_| {
                self.identity_with(stage, IdentityRead::Batch).ok()
            })
        };
        let steps = text.chars().count();
        let last_cells = text.chars().next_back()?.width()?;
        // A visual layout may omit or pad spaces. Check the logical length:
        // N-1 characters must stop one character before the known endpoint,
        // and one more must reach it. This rejects both extra and missing separators.
        // A terminal continuation starts at column zero.
        let before = (end.0.checked_sub(last_cells)?, end.1);
        let mut navigation = vec![(&["C-a"][..], 1, None)];
        let mut bytes = 0;
        let mut advanced = 0;
        for (offset, endpoint) in checkpoints {
            let advance = text.get(bytes..offset)?.chars().count();
            if advanced + advance >= steps.checked_sub(1)? {
                // The final two positions are already proved below.
                break;
            }
            navigation.push((&["Right"][..], advance, Some(endpoint)));
            bytes = offset;
            advanced += advance;
        }
        navigation.extend([
            (
                &["Right"][..],
                steps.checked_sub(advanced + 1)?,
                Some(before),
            ),
            (&["Right"][..], 1, Some(end)),
            // Both renderers can hide an owner-appended blank. Right then
            // Left must return to N-1 only when N is the actual logical end.
            // The changed position also rejects a stale cursor observation.
            (&["Right", "Left"][..], 1, Some(before)),
            (&["Right"][..], 1, Some(end)),
        ]);
        for (keys, count, endpoint) in navigation {
            identity()?;
            let mut command = Command::new(self.tmux_bin);
            command.args(["send-keys", "-t", &target, "-N", &count.to_string()]);
            command.args(keys);
            self.bounded_call(stage, timed_out, |timeout| {
                run_status_with_timeout(command, "tmux send-keys", timeout).ok()
            })?;
            let until = Instant::now() + crate::POST_PASTE_KEY_SETTLE_DELAY;
            loop {
                let (observed, current, cursor) = if terminal {
                    let (value, pane, cursor) =
                        self.terminal_sample(text, stage, end, timed_out)?;
                    (Some(value), pane, cursor)
                } else {
                    let (pane, cursor) = self.bounded_call(stage, timed_out, |timeout| {
                        observation::pane_and_cursor(self.tmux_bin, &target, timeout)
                    })?;
                    self.check_fork(&pane, stage).ok()?;
                    if self.note_read(&pane, text) {
                        return None;
                    }
                    let value = self
                        .paste_layout(&pane, text, stage)
                        .map(|layout| layout.input);
                    (value, pane, cursor)
                };
                match classify_wrapped_proof(&input, observed) {
                    WrappedProofObservation::Exact(_) => {}
                    WrappedProofObservation::Mismatch(input) => return Some(input),
                    WrappedProofObservation::Unobservable => return None,
                }
                let reached = endpoint.map_or_else(
                    || send_submit::cleanup_cursor_at_start(agent, &current, cursor.0, cursor.1),
                    |expected| cursor == expected,
                );
                if reached {
                    break;
                }
                if Instant::now() >= until {
                    return None;
                }
                thread::sleep(Duration::from_millis(50).min(self.timeout(stage).ok()?));
            }
        }
        identity()?;
        Some(input)
    }
}

#[cfg(test)]
mod tests {
    use super::{WrappedProofObservation, classify_wrapped_proof};

    #[test]
    fn readable_wrapped_mismatch_is_not_an_unobservable_retry() {
        assert_eq!(
            classify_wrapped_proof("owned paste", Some("owned paste user draft".to_string())),
            WrappedProofObservation::Mismatch("owned paste user draft".to_string())
        );
    }
}
