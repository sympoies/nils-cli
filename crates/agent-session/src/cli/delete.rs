use std::path::PathBuf;

use super::OutputFormat;
use clap::{Args, ValueHint};
use serde::Deserialize;

#[derive(Debug, Default, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteRequest {
    /// Caller operation key (1-128 ASCII letters, digits, dots, underscores, colons or hyphens).
    #[arg(long, value_name = "KEY")]
    #[serde(default, deserialize_with = "supplied_key")]
    request_id: Option<String>,
}

fn supplied_key<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

impl DeleteRequest {
    // An empty DELETE has no options. Require an object for a supplied body:
    // serde also accepts a positional array for structs.
    pub(crate) fn from_body(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() {
            return Some(Default::default());
        }
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return None;
        }
        serde_json::from_slice(bytes).ok()
    }

    pub(crate) fn key(&self) -> Result<Option<&str>, crate::CliError> {
        if self
            .request_id
            .as_deref()
            .is_some_and(|key| !crate::lifecycle::identifier(key))
        {
            return Err(crate::CliError::usage(
                "invalid-request-id",
                "invalid delete request key",
                None,
            ));
        }
        Ok(self.request_id.as_deref())
    }
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    #[command(flatten)]
    pub(crate) request: DeleteRequest,

    /// Delete only a positively verified stopped session; refuses running, working, or
    /// unknown state and never stops the runtime. Requires --expected-incarnation.
    #[arg(
        long,
        group = "delete_condition",
        requires = "expected_incarnation",
        conflicts_with_all = ["if_idle", "leave_processes", "recover_split_cgroup"]
    )]
    pub if_stopped: bool,

    /// Retire a running managed Claude, Codex or agy session only when provider idleness and,
    /// except for agy, an empty composer are verified. Claude retirement is best effort: it refuses while a tmux
    /// client is attached, but a client that attaches and types between the final check and
    /// teardown can still lose input. Requires --expected-incarnation.
    #[arg(
        long,
        group = "delete_condition",
        requires = "expected_incarnation",
        conflicts_with_all = ["if_stopped", "leave_processes", "recover_split_cgroup"]
    )]
    pub if_idle: bool,

    /// Refuse deletion if the session runtime incarnation has changed.
    #[arg(long, requires = "delete_condition")]
    pub expected_incarnation: Option<String>,

    /// Also require zero unread messages, checked atomically with deletion.
    /// Refuses unread or unknown mailbox state. Requires --if-stopped or --if-idle.
    #[arg(long, requires = "delete_condition")]
    pub if_unread_empty: bool,

    /// Stop only the verified tmux target and delete state, leaving processes running.
    #[arg(long, conflicts_with_all = ["if_stopped", "if_idle", "recover_split_cgroup"])]
    pub leave_processes: bool,

    /// Explicitly recover a split Linux process-session/cgroup boundary using
    /// captured PID/start-time identities and per-process identity checks.
    #[arg(long, conflicts_with_all = ["if_stopped", "if_idle", "leave_processes"])]
    pub recover_split_cgroup: bool,

    /// Session id.
    #[arg(value_name = "ID")]
    pub id: String,

    /// Delete even though sessions on this machine still name this one as
    /// their parent; they are left as orphans.
    #[arg(long)]
    pub orphan_children: bool,

    /// tmux binary override.
    #[arg(long = "tmux-bin", value_name = "PATH", value_hint = ValueHint::FilePath)]
    pub tmux_bin: Option<PathBuf>,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}
