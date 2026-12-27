//! Hold the bridge's idle state while a conditional deletion ends the runtime.
//!
//! The hold is the shell reservation without its workspace check: a cleanup
//! may have removed the workspace first, and a deletion runs nothing in it.

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;

use super::control::{self, Request};
use super::turn::View;
use super::{CliContext, CliError, SessionRecord, shell};
use crate::TmuxProcessIdentity;

/// Published by a launch whose bridge can hold its idle state for a deletion.
pub(super) const CAPABILITY: &str = "agy_retire_v1";

pub(crate) fn supported(record: &SessionRecord) -> bool {
    shell::advertised(record, CAPABILITY)
}

/// The bridge admits no prompt, wake or clear while this lives. Dropping it
/// gives the idle state back.
pub(crate) struct Reservation(UnixStream);

/// `None` means that a turn or another reservation holds the bridge.
pub(crate) fn reserve(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<Option<Reservation>, CliError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| control::unavailable())?;
    runtime.block_on(async {
        shell::request(context, record, |binding, conversation_id| {
            Request::ReserveRetirement {
                binding,
                conversation_id,
            }
        })
        .await?
        // It stays nonblocking, which `held` relies on.
        .map(|stream| stream.into_std().map(Reservation))
        .transpose()
        .map_err(|_| control::unavailable())
    })
}

impl Reservation {
    /// Late provider work closes a reserved bridge without disconnecting this
    /// client, so an open connection alone does not prove the hold.
    pub(crate) fn held(&self, context: &CliContext, record: &SessionRecord) -> bool {
        let connected = matches!(
            (&self.0).read(&mut [0]),
            Err(error) if error.kind() == ErrorKind::WouldBlock
        );
        connected && super::send::view(context, record) == Some(View::Reserved)
    }
}

/// Everything below the agy front process now, such as its workers.
pub(crate) fn workers(record: &SessionRecord) -> Option<Vec<TmuxProcessIdentity>> {
    super::old_worker::below(control::front(record)?)
}

pub(crate) fn running(process: &TmuxProcessIdentity) -> bool {
    super::old_worker::live(process)
}
