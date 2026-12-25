//! Observe the paste before a later edit can be mistaken for its suffix.
use super::{Admission, capture_styled, readable_conflict};
use crate::{CliError, POST_PASTE_KEY_SETTLE_DELAY, send_submit};
use std::{
    thread,
    time::{Duration, Instant},
};

impl Admission<'_> {
    /// Wait out the paste, and report whether it was read back exactly. A
    /// structured prompt is refused when a read shows a composer conflict.
    pub(crate) fn settle_paste(
        &self,
        text: &str,
        placeholder: &mut Option<String>,
    ) -> Result<bool, CliError> {
        if self.args.notice_envelope {
            thread::sleep(POST_PASTE_KEY_SETTLE_DELAY);
            return Ok(false);
        }
        let until = Instant::now() + POST_PASTE_KEY_SETTLE_DELAY;
        if self.record.agent != "claude" || !self.args.require_empty_composer {
            thread::sleep(POST_PASTE_KEY_SETTLE_DELAY);
            return Ok(false);
        }
        let target = format!("{}:0.0", self.record.tmux_session);
        let mut seen = false;
        while Instant::now() < until {
            let Some(timeout) = self.timeout("submit").ok() else {
                break;
            };
            let mut conflict = false;
            let input = capture_styled(
                self.tmux_bin,
                &target,
                timeout.min(until.saturating_duration_since(Instant::now())),
            )
            .and_then(|pane| {
                conflict = self.args.claude_structured_prompt && readable_conflict(&pane, text);
                *placeholder = send_submit::claude_paste_placeholder(&pane);
                send_submit::cleanup_composer_input(&self.record.agent, &pane, Some(text))
            });
            if conflict {
                return Err(self.composer_conflict("submit"));
            }
            if placeholder.is_some() {
                break;
            }
            if let Some(input) = input {
                if send_submit::composer_holds(&self.record.agent, &input, text) {
                    seen = true;
                    break;
                }
                if !input.is_empty() && !text.starts_with(&input) {
                    // A mixed/changed input is not evidence of paste ownership.
                    break;
                }
            }
            thread::sleep(
                Duration::from_millis(50).min(until.saturating_duration_since(Instant::now())),
            );
        }
        thread::sleep(until.saturating_duration_since(Instant::now()));
        Ok(seen)
    }
}
