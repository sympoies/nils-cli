//! Managed Claude stream-json transport. Public create admission stays closed.
mod environment;
mod launch;
mod protocol;
mod runtime;
mod turns;

use crate::structured_runtime::{Runtime, control};
use crate::{CliError, SessionRecord};
pub(crate) use launch::{check_admission, run_bridge};

const CAPTURE: &str = "claude-stream-json";

pub(crate) fn is_ours(record: &SessionRecord) -> bool {
    record.agent == "claude"
        && (record
            .extra
            .get("session_mode")
            .is_some_and(|v| v == "structured")
            || record
                .provider_resume
                .as_ref()
                .is_some_and(|r| r.capture_method == CAPTURE))
}

pub(crate) fn for_record(record: &SessionRecord) -> Option<Runtime> {
    is_ours(record).then_some(&runtime::Claude)
}

pub(crate) fn refuse(record: &SessionRecord) -> Result<(), CliError> {
    if is_ours(record) {
        Err(Error::Unsupported.cli())
    } else {
        Ok(())
    }
}

pub(crate) fn read_only() -> CliError {
    CliError::data(
        "session-terminal-input-read-only",
        "Structured sessions have no terminal input",
        None,
    )
}

static BRIDGE: control::Spec = control::Spec {
    prefix: "cs",
    process_key: "claude_stream_processes",
    socket: launch::socket,
    valid_conversation: |id| {
        uuid::Uuid::parse_str(id).is_ok_and(|v| !v.is_nil() && v.to_string() == id)
    },
    extensions: &[],
    unavailable: "claude-structured-bridge-unavailable",
    no_work: "claude-structured-no-provider-work",
};

// The private startup receipt contains this closed set of codes only.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Error {
    Billing,
    Version,
    Binding,
    Unavailable,
    Protocol,
    Timeout,
    UnsupportedControl,
    Changed,
    Writer,
    Unsupported,
    Teardown,
}

impl Error {
    fn cli(self) -> CliError {
        let (code, message) = match self {
            Self::Billing => (
                "claude-structured-billing-unverified",
                "Claude subscription billing could not be verified",
            ),
            Self::Version => (
                "provider-cli-unsupported-version",
                "Claude Code 2.1.354 or later is required",
            ),
            Self::Binding => (
                "claude-structured-binding-invalid",
                "The bridge does not match the managed runtime",
            ),
            Self::Unavailable => (BRIDGE.unavailable, "Claude bridge is unavailable"),
            Self::Protocol => (
                "claude-structured-protocol-invalid",
                "Claude did not confirm the expected stream operation",
            ),
            Self::Timeout => (
                "claude-structured-control-timeout",
                "Claude did not answer a control request in time",
            ),
            Self::UnsupportedControl => (
                "claude-structured-control-unsupported",
                "Claude control request is unsupported",
            ),
            Self::Changed => (
                "claude-structured-session-changed",
                "Claude changed the conversation and input is closed",
            ),
            Self::Writer => (
                "session-writer-conflict",
                "Another managed writer holds the conversation",
            ),
            Self::Unsupported => (
                "claude-structured-unsupported",
                "This operation is unavailable for structured Claude",
            ),
            Self::Teardown => (
                "claude-structured-teardown-unproved",
                "Both the bridge and provider must be verified stopped",
            ),
        };
        CliError::runtime(code, message, None)
    }
}
