//! Reserve the bridge's single writer without sending it any shell text.
use super::control::{self, BridgeStatus, Request, Response};
use super::turn::{SharedView, View};
use super::{CONTROL_TIMEOUT, CliContext, CliError, SessionRecord, protocol};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::UnixStream;

pub(crate) const CAPABILITY: &str = "agy_shell_v1";

pub(crate) fn capabilities(record: &SessionRecord, status: &str) -> Vec<&'static str> {
    if status == "running" && supported(record) {
        vec![CAPABILITY]
    } else {
        Vec::new()
    }
}

pub(crate) fn supported(record: &SessionRecord) -> bool {
    advertised(record, CAPABILITY)
}

/// Whether the bridge of this launch published `capability`.
pub(super) fn advertised(record: &SessionRecord, capability: &str) -> bool {
    super::is_ours(record)
        && control::Binding::from_record(record).is_ok_and(|binding| {
            crate::runtime_extra_string(record, capability) == Some(binding.launch_id.as_str())
        })
        && super::runtime_socket(record).is_ok()
        && record.provider_resume.as_ref().is_some_and(|resume| {
            resume.provider == "agy"
                && resume.capture_method == "agy-acp-session-new"
                && protocol::valid_conversation_id(&resume.session_id)
        })
}

pub(crate) fn workspace(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<std::fs::File, CliError> {
    use std::os::unix::fs::OpenOptionsExt;
    let cwd = Path::new(&record.cwd);
    let home = crate::runtime_extra_string(record, super::HOME_KEY)
        .ok_or_else(control::invalid_binding)?;
    super::config::verify(context, cwd, Path::new(home))?;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(cwd)
        .map_err(|_| control::invalid_binding())
}

/// A directory replaced at the same path must never receive a command
/// intended for the workspace where the bridge started.
pub(crate) fn verify_workspace(device: u64, inode: u64) -> Result<(), CliError> {
    let cwd = std::fs::metadata(".").map_err(|_| control::invalid_binding())?;
    if (cwd.dev(), cwd.ino()) != (device, inode) {
        return Err(control::invalid_binding());
    }
    Ok(())
}

struct Reservation<'a>(&'a SharedView);

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Ok(mut view) = self.0.lock()
            && *view == View::Reserved
        {
            *view = View::Idle;
        }
    }
}

// The control listener polls connections alongside ACP. Dropping the client
// (including a daemon exit) releases the reservation without an unlock RPC.
pub(crate) async fn hold(
    view: &SharedView,
    status: &BridgeStatus,
    mut stream: BufReader<UnixStream>,
) -> Result<(), CliError> {
    let reservation = {
        let mut current = view.lock().map_err(|_| control::unavailable())?;
        match *current {
            View::Idle => {
                *current = View::Reserved;
                Some(Reservation(view))
            }
            View::Active | View::Reserved => None,
            View::NeedsWorker | View::Closed => return Err(control::unavailable()),
        }
    };
    let response = if reservation.is_some() {
        Response::Ready {
            status: status.clone(),
        }
    } else {
        Response::Readiness { view: View::Active }
    };
    tokio::time::timeout(
        CONTROL_TIMEOUT,
        protocol::write_frame(stream.get_mut(), &response),
    )
    .await
    .map_err(|_| control::unavailable())?
    .map_err(|_| control::unavailable())?;
    if reservation.is_some() {
        let _ = stream.read_u8().await;
    }
    Ok(())
}

pub(crate) async fn reserve(
    context: &CliContext,
    record: &SessionRecord,
    workspace: &std::fs::File,
) -> Result<Option<UnixStream>, CliError> {
    let directory = workspace
        .metadata()
        .map_err(|_| control::invalid_binding())?;
    request(context, record, |binding, conversation_id| {
        Request::ReserveShell {
            device: directory.dev(),
            inode: directory.ino(),
            binding,
            conversation_id,
        }
    })
    .await
}

/// Send one reserving request. The reservation lasts as long as the stream.
pub(super) async fn request(
    context: &CliContext,
    record: &SessionRecord,
    request: impl FnOnce(control::Binding, Option<String>) -> Request,
) -> Result<Option<UnixStream>, CliError> {
    tokio::time::timeout(CONTROL_TIMEOUT * 4, async {
        let control::Connection {
            mut stream,
            binding,
            conversation_id,
        } = control::connect(context, record)
            .await
            .map_err(|_| control::unavailable())?;
        let pid = stream
            .get_ref()
            .peer_cred()
            .map_err(|_| control::invalid_peer())?
            .pid();
        protocol::write_frame(
            stream.get_mut(),
            &request(binding.clone(), conversation_id.clone()),
        )
        .await
        .map_err(|_| control::unavailable())?;
        match protocol::read_frame(&mut stream, control::CONTROL_LIMIT)
            .await
            .map_err(|_| control::unavailable())?
        {
            Response::Ready { status } => {
                control::verify_status(record, binding, conversation_id.as_deref(), pid, status)?;
                Ok(Some(stream.into_inner()))
            }
            Response::Readiness { view: View::Active } => Ok(None),
            _ => Err(control::invalid_binding()),
        }
    })
    .await
    .map_err(|_| control::unavailable())?
}
