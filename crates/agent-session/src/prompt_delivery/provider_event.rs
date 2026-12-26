//! A provider event writer holds the ingress lock while it waits for the session
//! record lock. A structured prompt that finds one pending before its paste
//! therefore waits without that lock and tries again.
use super::*;

/// Longest a structured prompt waits, from its first such refusal, for pending
/// provider events. The writer only needs the record lock the waiter released
/// and then makes a short local write, so this leaves many retries on a loaded
/// host. It also keeps a prompt that first waited out compaction inside the
/// client deadline that `serve-prompt-v1.md` names.
pub(crate) const QUEUE_WAIT: Duration = Duration::from_secs(5);

/// Only the admission ahead of the paste may be tried again: the `pasted:false`
/// mark proves that nothing of the prompt reached the pane.
pub(crate) fn is_pending_before_paste(error: &CliError) -> bool {
    error.code() == "send-provider-event-pending"
        && error
            .details()
            .is_some_and(|details| details["pasted"] == false)
}
