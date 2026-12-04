//! Prove a complete wrapped paste before Enter, including hidden separators.
use super::{Admission, observation};
use crate::{run_status_with_timeout, send_submit};
use std::{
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
    pub(super) fn pasted_composer_input(
        &self,
        pane: &str,
        pasted: Option<&str>,
        stage: &str,
    ) -> Option<String> {
        if stage != "recovery"
            && self.record.agent == "claude"
            && self.args.require_empty_composer
            && let Some(text) = pasted
            && let Some(label) = send_submit::claude_paste_placeholder(pane)
        {
            return self.prove_placeholder(&label).then(|| text.to_owned());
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
        if !self.args.require_empty_composer {
            return None;
        }
        let text = pasted?;
        let agent = self.record.agent.as_str();
        let send_submit::WrappedLayout {
            input,
            end,
            checkpoints,
        } = send_submit::wrapped_layout(agent, pane, text, stage == "recovery")?;
        if !send_submit::composer_holds(agent, &input, text) {
            // The wrapped composer is readable, but does not contain only our
            // paste. Preserve the mismatch as an immediate refusal instead of
            // treating it as a transient observation and retrying into a later
            // composer state that may no longer show the owner draft.
            return Some(input);
        }
        let target = format!("{}:0.0", self.record.tmux_session);
        let steps = text.chars().count();
        let last_cells = text.chars().next_back()?.width()?;
        // A visual layout may omit or pad spaces. Check the logical length:
        // N-1 characters must stop one character before the known endpoint,
        // and one more must reach it. This rejects both extra and missing separators.
        // A matched final row contains a nonempty paste remainder, so its
        // endpoint is past column 2 and the preceding cell is defined.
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
                Some((end.0 - last_cells, end.1)),
            ),
            (&["Right"][..], 1, Some(end)),
            // Both renderers can hide an owner-appended blank. Right then
            // Left must return to N-1 only when N is the actual logical end.
            // The changed position also rejects a stale cursor observation.
            (&["Right", "Left"][..], 1, Some((end.0 - last_cells, end.1))),
            (&["Right"][..], 1, Some(end)),
        ]);
        for (keys, count, endpoint) in navigation {
            self.identity(stage).ok()?;
            let mut command = Command::new(self.tmux_bin);
            command.args(["send-keys", "-t", &target, "-N", &count.to_string()]);
            command.args(keys);
            run_status_with_timeout(command, "tmux send-keys", self.timeout(stage).ok()?).ok()?;
            let until = Instant::now() + crate::POST_PASTE_KEY_SETTLE_DELAY;
            loop {
                let (current, cursor) = observation::pane_and_cursor(
                    self.tmux_bin,
                    &target,
                    self.timeout(stage).ok()?,
                )?;
                match classify_wrapped_proof(
                    &input,
                    send_submit::wrapped_composer_layout(agent, &current, text)
                        .map(|(input, _)| input),
                ) {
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
        self.identity(stage).ok()?;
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
