//! Which guarded text can be verified after a paste.
use super::Admission;
use crate::CliError;

impl Admission<'_> {
    /// Preserve single-row behavior and admit multi-row Claude input only on
    /// the idle-boundary path, where the full composer and cursor are checked.
    pub(crate) fn observable_text<'t>(&self, text: &'t str) -> Result<&'t str, CliError> {
        // Every notice envelope is multiline. Claude can collapse the paste
        // into an opaque block whose exact bytes and ownership are unproved.
        if self.args.notice_envelope && self.record.agent == "claude" {
            return Err(crate::send::claude_notice::attach::refusal(
                self.context,
                self.record,
            ));
        }
        if !self.verify_composer {
            return Ok(text);
        }
        if self.args.notice_envelope {
            return Ok(text);
        }
        // A bare `\n`, `\r` or `\r\n` is a key press and never reaches this check.
        let trimmed = text.trim_end_matches(['\n', '\r']);
        if trimmed.is_empty()
            || (trimmed.contains(['\n', '\r'])
                && !(self.record.agent == "claude"
                    && (self.args.claude_structured_prompt
                        || self.args.expected_idle_ready_boundary.is_some())
                    && self.args.require_empty_composer
                    && !text.chars().any(|c| c.is_control() && c != '\n')))
        {
            return Err(self.refusal(
                "send-text-multiline",
                "multi-line text cannot be verified in the composer; send one line",
                "text",
                "admission",
            ));
        }
        Ok(if trimmed.contains('\n') {
            text
        } else {
            trimmed
        })
    }
}
