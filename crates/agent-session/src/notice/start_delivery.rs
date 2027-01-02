//! Record the exact staged input before the launch paste.
use crate::{CliContext, CliError, PromptDeliveryObservation, SessionRecord};
use std::path::Path;

pub(crate) fn paste_start(
    context: &CliContext,
    tmux: &Path,
    record: &SessionRecord,
    notice: &super::StartNoticeArgs,
) -> Result<PromptDeliveryObservation, CliError> {
    let path = record.prompt_file.as_deref().ok_or_else(|| {
        CliError::runtime(
            "missing-prompt-file",
            "session prompt file is missing",
            None,
        )
    })?;
    let text = std::fs::read_to_string(path)
        .map_err(|_| CliError::runtime("prompt-read-failed", "cannot read staged prompt", None))?;
    let kind = if notice.notice_kind.is_some() {
        crate::send::input_origin::Kind::Notice
    } else {
        crate::send::input_origin::Kind::Send
    };
    crate::send::input_origin::record(context, record, &text, kind)?;
    let observation = crate::paste_prompt(tmux, record)?;
    if super::initial_prompt::supported(record) {
        super::initial_prompt::submitted(context, record, &text, notice.notice_kind.is_some())?;
    }
    Ok(observation)
}
