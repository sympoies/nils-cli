//! The recipient's own mailbox read, the first permission the restricted
//! profile grants.
//!
//! The read is allowed once, and only when the request is an `execute` for
//! exactly the trusted helper's recipient-scoped inbox command. The scoped
//! delivery commands are decided in `approval`; everything else is rejected.

use serde_json::Value;

/// The option to select when `message` is the recipient's exact inbox read.
/// `command` is that exact command line, if a trusted helper exists.
pub(super) fn inbox_read_option<'a>(
    message: &'a Value,
    conversation: &str,
    command: Option<&str>,
) -> Option<&'a str> {
    let command = command?;
    let params = &message["params"];
    let call = &params["toolCall"];
    if message["method"] != "session/request_permission"
        || params["sessionId"].as_str() != Some(conversation)
        || call["kind"] != "execute"
        || call["rawInput"]["CommandLine"].as_str() != Some(command)
    {
        return None;
    }
    let options = params["options"].as_array()?;
    let mut allow = options
        .iter()
        .filter(|option| option["kind"] == "allow_once");
    let id = allow.next()?.get("optionId")?.as_str()?;
    if id.is_empty()
        || allow.next().is_some()
        || options
            .iter()
            .filter(|option| option["optionId"].as_str() == Some(id))
            .count()
            != 1
    {
        return None;
    }
    Some(id)
}
