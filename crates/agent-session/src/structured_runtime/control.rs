//! Local bridge control. The existing wire enums and strict decoders also
//! serve bridges that outlive the daemon. Provider commands are dispatched
//! to the single writer through the bounded channel.

use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

use crate::{CliContext, CliError, SessionRecord, SessionTerminationFailure, TmuxProcessIdentity};

use super::delivery::{self, Delivery};
use super::turn::{Confirmation, Outcome, Refusal, SendRefusal, SharedView, View};
use super::turn::{Reply, SendReply};
use crate::agy::clear::{ClearRefusal, Cleared, Conversation};
use crate::agy::{CLEAR_TIMEOUT, CONTROL_TIMEOUT, INTERRUPT_TIMEOUT};

/// Local adapter metadata. Never serialized on the control wire.
pub(crate) struct Spec {
    pub(crate) prefix: &'static str,
    pub(crate) process_key: &'static str,
    pub(crate) socket: fn(&CliContext, &SessionRecord) -> Result<PathBuf, CliError>,
    pub(crate) valid_conversation: fn(&str) -> bool,
    pub(crate) extensions: &'static [&'static str],
    pub(crate) unavailable: &'static str,
    pub(crate) no_work: &'static str,
}

fn spec(record: &SessionRecord) -> Result<&'static Spec, CliError> {
    super::for_record(record)
        .map(|runtime| runtime.bridge())
        .ok_or_else(invalid_binding)
}

pub(crate) const CONTROL_LIMIT: u64 = 64 * 1024;
/// The longest a send may wait for provider evidence.
pub(crate) const SEND_WAIT_LIMIT: Duration = Duration::from_secs(10);
/// Concurrent control connections. Interrupt waits must not starve inspects.
const MAX_CONNECTIONS: usize = 8;

pub(crate) async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncBufRead + Unpin),
    limit: u64,
) -> io::Result<T> {
    let mut bytes = Vec::new();
    let count = reader.take(limit + 1).read_until(b'\n', &mut bytes).await?;
    if count == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if count as u64 > limit || bytes.last() != Some(&b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(crate) async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(message).map_err(|_| io::ErrorKind::InvalidData)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub(crate) launch_id: String,
    pub(crate) generation: u64,
    pub(crate) cwd: String,
}

impl Binding {
    pub(crate) fn from_record(record: &SessionRecord) -> Result<Self, CliError> {
        let runtime = record.runtime.as_ref().ok_or_else(invalid_binding)?;
        if runtime.launch_id.is_empty()
            || runtime.generation == 0
            || runtime.tmux_session != record.tmux_session
            || !Path::new(&record.cwd).is_absolute()
        {
            return Err(invalid_binding());
        }
        Ok(Self {
            launch_id: runtime.launch_id.clone(),
            generation: runtime.generation,
            cwd: record.cwd.clone(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Processes {
    pub(crate) bridge: TmuxProcessIdentity,
    pub(crate) child: TmuxProcessIdentity,
}

/// The processes a launch published once its bridge was ready. The launch id
/// tells a published generation from one recorded by a prior launch.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Published {
    launch_id: String,
    processes: Processes,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BridgeStatus {
    pub(crate) model: Option<String>,
    pub(crate) binding: Binding,
    pub(crate) conversation_id: String,
    pub(crate) processes: Processes,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Inspect {
        binding: Binding,
        conversation_id: Option<String>,
    },
    Interrupt {
        binding: Binding,
        conversation_id: Option<String>,
    },
    /// What the bridge loop would admit right now.
    Readiness {
        binding: Binding,
        conversation_id: Option<String>,
    },
    ReserveShell {
        device: u64,
        inode: u64,
        binding: Binding,
        conversation_id: Option<String>,
    },
    /// Hold the idle state while the caller deletes this session.
    ReserveRetirement {
        binding: Binding,
        conversation_id: Option<String>,
    },
    /// Give the next send a worker with the current login, before the send
    /// claims its key.
    ReadyWorker {
        binding: Binding,
        conversation_id: Option<String>,
    },
    Send {
        binding: Binding,
        conversation_id: Option<String>,
        text: String,
        /// How long to wait for provider evidence of the prompt.
        wait_ms: u64,
        /// Names the durable proof to keep for the prompt.
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery: Option<String>,
    },
    /// Start a fresh conversation on the live connection (#4934).
    Clear {
        binding: Binding,
        conversation_id: Option<String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Response {
    Ready {
        status: BridgeStatus,
    },
    InvalidBinding,
    Interrupted {
        result: Outcome,
    },
    Refused {
        refusal: Refusal,
    },
    Readiness {
        view: View,
    },
    Sent {
        confirmation: Confirmation,
    },
    SendRefused {
        refusal: SendRefusal,
    },
    Cleared {
        conversation_id: String,
        model: Option<String>,
    },
    ClearRefused {
        refusal: ClearRefusal,
    },
}

/// A request from control to the bridge loop, which alone writes to the child.
pub(crate) enum Command {
    Interrupt(Reply),
    /// Get the worker ready before a send claims its key.
    ReadyWorker(oneshot::Sender<Result<(), SendRefusal>>),
    Send {
        text: String,
        reply: SendReply,
        finished: oneshot::Receiver<()>,
        delivery: Option<Delivery>,
    },
    /// Start a fresh conversation on the live connection (#4934).
    Clear {
        reply: oneshot::Sender<Result<Cleared, ClearRefusal>>,
    },
}

/// What the bridge loop shares with control connections.
pub(crate) struct Control {
    pub(crate) spec: &'static Spec,
    pub(crate) view: SharedView,
    pub(crate) commands: mpsc::Sender<Command>,
    pub(crate) conversation: Conversation,
}

pub(crate) use crate::agy::runtime::{invalid_binding, invalid_peer, unavailable};

fn owner() -> libc::uid_t {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn verify_peer(stream: &UnixStream, expected_uid: libc::uid_t) -> Result<(), CliError> {
    if stream
        .peer_cred()
        .ok()
        .is_some_and(|peer| peer.uid() == expected_uid)
    {
        Ok(())
    } else {
        Err(invalid_peer())
    }
}

pub(crate) fn socket_name(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<String, CliError> {
    let namespace = crate::codex_app_server::runtime_namespace(context, record)
        .map_err(|_| invalid_binding())?;
    Ok(format!("{}-{namespace}.sock", spec(record)?.prefix))
}

pub(crate) fn check_socket_location(
    context: &CliContext,
    record: &SessionRecord,
    path: &Path,
) -> Result<(), CliError> {
    let dir = path.parent().ok_or_else(invalid_binding)?;
    let root = dir.parent().ok_or_else(invalid_binding)?;
    if path.file_name().and_then(|name| name.to_str()) != Some(&socket_name(context, record)?)
        || !dir.ends_with("agent-session")
    {
        return Err(invalid_binding());
    }
    for parent in [root, dir] {
        crate::codex_app_server::validate_private_runtime_dir(parent)
            .map_err(|_| invalid_peer())?;
    }
    Ok(())
}

pub(crate) fn check_socket(path: &Path) -> Result<fs::Metadata, CliError> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(unavailable()),
        Err(_) => return Err(invalid_peer()),
    };
    if metadata.file_type().is_socket()
        && metadata.uid() == owner()
        && metadata.mode() & 0o777 == 0o600
    {
        Ok(metadata)
    } else {
        Err(invalid_peer())
    }
}

pub(crate) fn remove_socket(
    context: &CliContext,
    record: &SessionRecord,
    path: &Path,
) -> Result<(), CliError> {
    check_socket_location(context, record, path)?;
    match check_socket(path) {
        Ok(_) => fs::remove_file(path).map_err(|_| unavailable())?,
        Err(error) if error.code() == unavailable().code() => {}
        Err(error) => return Err(error),
    }
    let pending = path.with_extension("tmp");
    match pending.symlink_metadata() {
        Ok(metadata) if metadata.file_type().is_socket() && metadata.uid() == owner() => {
            fs::remove_file(&pending).map_err(|_| unavailable())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(invalid_peer()),
    }
}

pub(crate) fn check_process_group(
    record: &SessionRecord,
    pid: libc::pid_t,
) -> Result<(), CliError> {
    let identity = crate::persisted_tmux_runtime_identity(record)
        .map_err(|_| invalid_binding())?
        .ok_or_else(invalid_binding)?;
    if pid > 1
        && !crate::runtime_is_from_prior_boot(&identity)
        && crate::process_group_id(pid).ok() == identity.process_group_id
        && identity.process_group_id.is_some()
        && crate::process_group_id(identity.pane_pid).ok() == identity.process_group_id
    {
        Ok(())
    } else {
        Err(invalid_binding())
    }
}

/// Read the birth identity as well as the numeric PID so a replacement
/// process cannot satisfy the binding or prevent verified teardown.
pub(crate) fn process_identity(
    pid: libc::pid_t,
) -> Result<Option<TmuxProcessIdentity>, SessionTerminationFailure> {
    #[cfg(target_os = "linux")]
    {
        Ok(crate::read_linux_process_identity(pid)?
            .filter(|process| !process.zombie)
            .map(|process| TmuxProcessIdentity {
                pid,
                start_time: process.start_time,
            }))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(crate::delete_recovery::macos_orphans::process_info(pid)
            .map_err(|_| SessionTerminationFailure::ProcessIdentityUnavailable)?
            .map(|info| TmuxProcessIdentity {
                pid,
                start_time: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            }))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        Err(SessionTerminationFailure::ProcessIdentityUnavailable)
    }
}

pub(crate) fn capture_process(
    record: &SessionRecord,
    pid: libc::pid_t,
) -> Result<TmuxProcessIdentity, CliError> {
    check_process_group(record, pid)?;
    process_identity(pid)
        .ok()
        .flatten()
        .ok_or_else(invalid_binding)
}

fn processes_match(record: &SessionRecord, processes: &Processes) -> bool {
    [&processes.bridge, &processes.child]
        .into_iter()
        .all(|process| {
            capture_process(record, process.pid).is_ok_and(|current| current == *process)
        })
}

/// Record the ready bridge's processes for its launch.
pub(crate) fn publish(record: &mut SessionRecord, status: &BridgeStatus) -> Result<(), CliError> {
    let published = Published {
        launch_id: status.binding.launch_id.clone(),
        processes: status.processes.clone(),
    };
    let value = serde_json::to_value(published).map_err(|_| invalid_binding())?;
    let adapter = spec(record)?;
    let runtime = record.runtime.as_mut().ok_or_else(invalid_binding)?;
    runtime.extra.insert(adapter.process_key.into(), value);
    for &key in adapter.extensions {
        runtime
            .extra
            .insert(key.into(), serde_json::json!(status.binding.launch_id));
    }
    Ok(())
}

fn recorded_processes(
    record: &SessionRecord,
) -> Result<Option<Published>, SessionTerminationFailure> {
    let adapter =
        spec(record).map_err(|_| SessionTerminationFailure::ProcessIdentityUnavailable)?;
    record
        .runtime
        .as_ref()
        .and_then(|rt| rt.extra.get(adapter.process_key))
        .map(|value| {
            serde_json::from_value(value.clone())
                .map_err(|_| SessionTerminationFailure::ProcessIdentityUnavailable)
        })
        .transpose()
}

/// The agy front process that this launch published.
pub(crate) fn front(record: &SessionRecord) -> Option<libc::pid_t> {
    let published = recorded_processes(record).ok()??;
    let launch = &record.runtime.as_ref()?.launch_id;
    (published.launch_id == *launch).then_some(published.processes.child.pid)
}

pub(crate) fn verify_stopped(record: &SessionRecord) -> Result<(), SessionTerminationFailure> {
    if crate::recorded_runtime_is_from_prior_boot(record) {
        return Ok(());
    }
    let Some(Published { processes, .. }) = recorded_processes(record)? else {
        return if record.provider_resume.is_some() {
            Err(SessionTerminationFailure::ProcessIdentityUnavailable)
        } else {
            // Startup never published a conversation. The common runtime
            // process boundary is the only eligible stop proof.
            Ok(())
        };
    };
    // Processes recorded by any launch must be gone, including a prior launch
    // whose successor never published its own.
    for process in [processes.bridge, processes.child] {
        if process_identity(process.pid)?.is_some_and(|current| current == process) {
            return Err(SessionTerminationFailure::ProcessStillRunning);
        }
    }
    Ok(())
}

fn conversation(record: &SessionRecord) -> Result<Option<&str>, CliError> {
    record
        .provider_resume
        .as_ref()
        .map(|resume| {
            if resume.provider == record.agent
                && (spec(record)?.valid_conversation)(&resume.session_id)
            {
                Ok(resume.session_id.as_str())
            } else {
                Err(invalid_binding())
            }
        })
        .transpose()
}

/// Processes published by this launch must be the live ones. Processes from a
/// prior launch mean this generation is not published yet, as during resume.
fn published_for(record: &SessionRecord, binding: &Binding, processes: &Processes) -> bool {
    match recorded_processes(record) {
        Ok(Some(published)) if published.launch_id == binding.launch_id => {
            published.processes == *processes
        }
        Ok(Some(_)) => true,
        Ok(None) | Err(_) => false,
    }
}

pub(crate) fn inspect(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<BridgeStatus, CliError> {
    inspect_bound(context, record, false)
}

/// A new bridge can already have a conversation id before the host has
/// published its process pair. Require the id and both live process proofs.
pub(crate) fn inspect_launch(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<BridgeStatus, CliError> {
    if conversation(record)?.is_none() || !matches!(recorded_processes(record), Ok(None)) {
        return Err(invalid_binding());
    }
    inspect_bound(context, record, true)
}

fn inspect_bound(
    context: &CliContext,
    record: &SessionRecord,
    launching: bool,
) -> Result<BridgeStatus, CliError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| unavailable())?;
    runtime.block_on(async {
        tokio::time::timeout(CONTROL_TIMEOUT, inspect_async(context, record, launching))
            .await
            .map_err(|_| unavailable())?
    })
}

async fn inspect_async(
    context: &CliContext,
    record: &SessionRecord,
    launching: bool,
) -> Result<BridgeStatus, CliError> {
    let path = (spec(record)?.socket)(context, record)?;
    let before = check_socket(&path)?;
    check_socket_location(context, record, &path)?;
    let binding = Binding::from_record(record)?;
    let expected_conversation = conversation(record)?;
    let stream = UnixStream::connect(&path)
        .await
        .map_err(|_| unavailable())?;
    verify_peer(&stream, owner())?;
    let after = check_socket(&path)?;
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(invalid_peer());
    }
    let peer_pid = stream.peer_cred().map_err(|_| invalid_peer())?.pid();
    let mut stream = BufReader::new(stream);
    write_frame(
        stream.get_mut(),
        &Request::Inspect {
            binding: binding.clone(),
            conversation_id: expected_conversation.map(String::from),
        },
    )
    .await
    .map_err(|_| unavailable())?;
    let response: Response = read_frame(&mut stream, CONTROL_LIMIT)
        .await
        .map_err(|_| unavailable())?;
    let Response::Ready { status } = response else {
        return Err(invalid_binding());
    };
    if launching {
        if expected_conversation != Some(status.conversation_id.as_str()) {
            return Err(invalid_binding());
        }
        return verify_status(record, binding, None, peer_pid, status);
    }
    verify_status(record, binding, expected_conversation, peer_pid, status)
}

pub(crate) fn verify_status(
    record: &SessionRecord,
    binding: Binding,
    expected_conversation: Option<&str>,
    peer_pid: Option<libc::pid_t>,
    status: BridgeStatus,
) -> Result<BridgeStatus, CliError> {
    if status.binding != binding
        || !(spec(record)?.valid_conversation)(&status.conversation_id)
        || expected_conversation.is_some_and(|id| id != status.conversation_id)
        || peer_pid.is_some_and(|pid| pid != status.processes.bridge.pid)
        || status.processes.bridge.pid == status.processes.child.pid
        || (expected_conversation.is_some() && !published_for(record, &binding, &status.processes))
        || !processes_match(record, &status.processes)
    {
        return Err(invalid_binding());
    }
    Ok(status)
}

pub(crate) struct Listener {
    listener: UnixListener,
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Listener {
    pub(crate) fn bind(path: &Path) -> Result<Self, CliError> {
        // Publish the listening inode only after its permissions are ready.
        // The incarnation lease serializes bind and rename for this path.
        let pending = path.with_extension("tmp");
        let listener = UnixListener::bind(&pending).map_err(|_| unavailable())?;
        let metadata = pending.symlink_metadata().map_err(|_| unavailable())?;
        let mut this = Self {
            listener,
            path: pending,
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        fs::set_permissions(&this.path, fs::Permissions::from_mode(0o600))
            .map_err(|_| invalid_peer())?;
        check_socket(&this.path)?;
        fs::rename(&this.path, path).map_err(|_| unavailable())?;
        this.path = path.to_path_buf();
        Ok(this)
    }

    pub(crate) async fn serve(
        &self,
        context: &CliContext,
        id: &str,
        status: &BridgeStatus,
        control: &Control,
    ) -> Result<(), CliError> {
        let mut inflight = FuturesUnordered::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (stream, _) = accepted.map_err(|_| unavailable())?;
                    if inflight.len() < MAX_CONNECTIONS {
                        inflight.push(answer(context, id, status, stream, owner(), control));
                    }
                }
                Some(_) = inflight.next() => {}
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if self.path.symlink_metadata().is_ok_and(|metadata| {
            metadata.file_type().is_socket()
                && metadata.uid() == owner()
                && (metadata.dev(), metadata.ino()) == (self.device, self.inode)
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

async fn answer(
    context: &CliContext,
    id: &str,
    status: &BridgeStatus,
    stream: UnixStream,
    expected_uid: libc::uid_t,
    control: &Control,
) {
    let _ = answer_inner(context, id, status, stream, expected_uid, control).await;
}

async fn answer_inner(
    context: &CliContext,
    id: &str,
    status: &BridgeStatus,
    stream: UnixStream,
    expected_uid: libc::uid_t,
    control: &Control,
) -> Result<(), CliError> {
    verify_peer(&stream, expected_uid)?;
    let mut stream = BufReader::new(stream);
    let request: Request =
        tokio::time::timeout(CONTROL_TIMEOUT, read_frame(&mut stream, CONTROL_LIMIT))
            .await
            .map_err(|_| invalid_binding())?
            .map_err(|_| invalid_binding())?;
    let (Request::Inspect {
        binding,
        conversation_id,
    }
    | Request::Interrupt {
        binding,
        conversation_id,
    }
    | Request::Readiness {
        binding,
        conversation_id,
    }
    | Request::ReadyWorker {
        binding,
        conversation_id,
    }
    | Request::ReserveShell {
        binding,
        conversation_id,
        ..
    }
    | Request::ReserveRetirement {
        binding,
        conversation_id,
    }
    | Request::Send {
        binding,
        conversation_id,
        ..
    }
    | Request::Clear {
        binding,
        conversation_id,
    }) = &request;
    let valid = crate::load_session_record(context, id).is_ok_and(|current| {
        spec(&current).is_ok_and(|active| std::ptr::eq(active, control.spec))
            && Binding::from_record(&current).is_ok_and(|current| current == status.binding)
            && *binding == status.binding
            && conversation(&current).is_ok_and(|current| {
                conversation_id.as_deref() == current
                    // The record binds the conversation until the CLI persists
                    // a confirmed clear; the cell is what the bridge serves (#4934).
                    && current.is_none_or(|id| id == control.conversation.get())
            })
            && processes_match(&current, &status.processes)
    });
    // Keep the bridge alive until this socket has carried a pre-write
    // refusal. Dropping the sender also releases the waiter on disconnect.
    let mut send_finished = None;
    let response = match (valid, &request) {
        (
            true,
            Request::ReserveShell { .. }
            | Request::ReserveRetirement { .. }
            | Request::Clear { .. }
            | Request::ReadyWorker { .. },
        ) if control.spec.extensions.is_empty() => Response::Refused {
            refusal: Refusal::Unsupported,
        },
        (true, Request::ReserveShell { device, inode, .. }) => {
            crate::agy::shell::verify_workspace(*device, *inode)?;
            return crate::agy::shell::hold(
                &control.view,
                &current_status(status, &control.conversation),
                stream,
            )
            .await;
        }
        (true, Request::ReserveRetirement { .. }) => {
            return crate::agy::shell::hold(
                &control.view,
                &current_status(status, &control.conversation),
                stream,
            )
            .await;
        }
        (
            false,
            Request::Inspect { .. }
            | Request::Readiness { .. }
            | Request::ReserveShell { .. }
            | Request::ReserveRetirement { .. },
        ) => Response::InvalidBinding,
        (false, Request::Interrupt { .. }) => Response::Refused {
            refusal: Refusal::TargetChanged,
        },
        (false, Request::Send { .. } | Request::ReadyWorker { .. }) => Response::SendRefused {
            refusal: SendRefusal::TargetChanged,
        },
        (false, Request::Clear { .. }) => Response::ClearRefused {
            refusal: ClearRefusal::TargetChanged,
        },
        (true, Request::Inspect { .. }) => Response::Ready {
            status: current_status(status, &control.conversation),
        },
        (true, Request::Interrupt { .. }) => interrupt_active(control).await,
        (true, Request::Readiness { .. }) => control
            .view
            .lock()
            .map_or(Response::Readiness { view: View::Closed }, |view| {
                Response::Readiness { view: *view }
            }),
        (true, Request::ReadyWorker { .. }) => ready_worker(control).await,
        (
            true,
            Request::Send {
                text,
                wait_ms,
                conversation_id,
                delivery: token,
                ..
            },
        ) => {
            let delivery = match token {
                None => Ok(None),
                Some(token) if control.spec.extensions.contains(&delivery::CAPABILITY) => {
                    let launch = &status.binding.launch_id;
                    conversation_id
                        .as_deref()
                        .and_then(|served| Delivery::new(context, id, token, launch, served))
                        .map(Some)
                        .ok_or(SendRefusal::Unavailable)
                }
                Some(_) => Err(SendRefusal::Unavailable),
            };
            match delivery {
                Ok(delivery) => {
                    let (finished, wait) = oneshot::channel();
                    send_finished = Some(finished);
                    send_prompt(control, text.clone(), *wait_ms, wait, delivery).await
                }
                Err(refusal) => Response::SendRefused { refusal },
            }
        }
        (true, Request::Clear { .. }) => dispatch_clear(control).await,
    };
    let result = tokio::time::timeout(CONTROL_TIMEOUT, write_frame(stream.get_mut(), &response))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable());
    drop(send_finished);
    result
}

/// Dispatch cancellation to the bridge loop, which alone writes to the child.
async fn interrupt_active(control: &Control) -> Response {
    let view = control.view.lock().map(|view| *view);
    match view {
        Ok(View::Idle | View::Reserved) => {
            return Response::Interrupted {
                result: Outcome::NoActiveTurn,
            };
        }
        Ok(View::Active) => {}
        Ok(View::NeedsWorker | View::Closed) | Err(_) => {
            return Response::Refused {
                refusal: Refusal::Unavailable,
            };
        }
    }
    let (reply, wait) = oneshot::channel();
    if let Err(error) = control.commands.try_send(Command::Interrupt(reply)) {
        return Response::Refused {
            refusal: match error {
                mpsc::error::TrySendError::Full(_) => Refusal::Busy,
                mpsc::error::TrySendError::Closed(_) => Refusal::Unavailable,
            },
        };
    }
    match tokio::time::timeout(INTERRUPT_TIMEOUT, wait).await {
        Ok(Ok(Ok(result))) => Response::Interrupted { result },
        Ok(Ok(Err(refusal))) => Response::Refused { refusal },
        Ok(Err(_)) => Response::Refused {
            refusal: Refusal::Unavailable,
        },
        Err(_) => Response::Refused {
            refusal: Refusal::OutcomeUnknown,
        },
    }
}

/// Let the bridge loop get the worker ready. No prompt is written either way.
async fn ready_worker(control: &Control) -> Response {
    let refused = |refusal| Response::SendRefused { refusal };
    match control.view.lock().map(|view| *view) {
        Ok(View::Idle | View::NeedsWorker) => {}
        Ok(View::Active | View::Reserved) => return refused(SendRefusal::Busy),
        Ok(View::Closed) | Err(_) => return refused(SendRefusal::Unavailable),
    }
    let (reply, wait) = oneshot::channel();
    if let Err(error) = control.commands.try_send(Command::ReadyWorker(reply)) {
        return refused(match error {
            mpsc::error::TrySendError::Full(_) => SendRefusal::Busy,
            mpsc::error::TrySendError::Closed(_) => SendRefusal::Unavailable,
        });
    }
    match wait.await {
        Ok(Ok(())) => Response::Readiness { view: View::Idle },
        Ok(Err(refusal)) => refused(refusal),
        Err(_) => refused(SendRefusal::Unavailable),
    }
}

/// Hand the prompt to the bridge loop, which alone writes to the child, and
/// wait for provider evidence attributable to it.
async fn send_prompt(
    control: &Control,
    text: String,
    wait_ms: u64,
    finished: oneshot::Receiver<()>,
    delivery: Option<Delivery>,
) -> Response {
    let refused = |refusal| Response::SendRefused { refusal };
    match control.view.lock().map(|view| *view) {
        Ok(View::Idle) => {}
        Ok(View::Active | View::Reserved | View::NeedsWorker) => {
            return refused(SendRefusal::Busy);
        }
        Ok(View::Closed) | Err(_) => return refused(SendRefusal::Unavailable),
    }
    let (reply, wait) = oneshot::channel();
    if let Err(error) = control.commands.try_send(Command::Send {
        text,
        reply,
        finished,
        delivery,
    }) {
        return refused(match error {
            mpsc::error::TrySendError::Full(_) => SendRefusal::Busy,
            mpsc::error::TrySendError::Closed(_) => SendRefusal::Unavailable,
        });
    }
    let wait_for = Duration::from_millis(wait_ms).min(SEND_WAIT_LIMIT);
    match tokio::time::timeout(wait_for, wait).await {
        Ok(Ok(Ok(confirmation))) => Response::Sent { confirmation },
        Ok(Ok(Err(refusal))) => refused(refusal),
        // The bridge accepted the prompt, so a missing answer cannot be read
        // as a refusal that wrote nothing.
        Ok(Err(_)) | Err(_) => refused(SendRefusal::Unconfirmed),
    }
}

/// The published status with the conversation the bridge serves now: a clear
/// replaces it while the binding and processes stay (#4934).
fn current_status(status: &BridgeStatus, conversation: &Conversation) -> BridgeStatus {
    let mut current = status.clone();
    current.conversation_id = conversation.get();
    current
}

/// Hand the clear to the bridge loop, which alone writes to the child, and
/// wait for the confirmed switch. The bridge re-checks admission there.
async fn dispatch_clear(control: &Control) -> Response {
    let refused = |refusal| Response::ClearRefused { refusal };
    match control.view.lock().map(|view| *view) {
        Ok(View::Idle) => {}
        // A bridge that needs a worker is not settled for a confirmed
        // switch: `session/new` would race the replacement, and the bridge
        // loop's re-check refuses the same state.
        Ok(View::Active | View::Reserved | View::NeedsWorker) => {
            return refused(ClearRefusal::Busy);
        }
        Ok(View::Closed) | Err(_) => return refused(ClearRefusal::Unavailable),
    }
    let (reply, wait) = oneshot::channel();
    if let Err(error) = control.commands.try_send(Command::Clear { reply }) {
        return refused(match error {
            mpsc::error::TrySendError::Full(_) => ClearRefusal::Busy,
            mpsc::error::TrySendError::Closed(_) => ClearRefusal::Unavailable,
        });
    }
    match tokio::time::timeout(CLEAR_TIMEOUT, wait).await {
        Ok(Ok(Ok(cleared))) => Response::Cleared {
            conversation_id: cleared.conversation_id,
            model: cleared.model,
        },
        Ok(Ok(Err(refusal))) => refused(refusal),
        // The bridge may have switched before its answer was lost.
        Ok(Err(_)) | Err(_) => refused(ClearRefusal::Unconfirmed),
    }
}

/// Ask the bridge to cancel the active turn of the bound conversation.
pub(crate) fn interrupt(context: &CliContext, record: &SessionRecord) -> Result<Outcome, Refusal> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Refusal::Unavailable)?;
    runtime.block_on(async {
        tokio::time::timeout(
            INTERRUPT_TIMEOUT + CONTROL_TIMEOUT * 4,
            interrupt_async(context, record),
        )
        .await
        .map_err(|_| Refusal::OutcomeUnknown)?
    })
}

/// A verified connection to the bridge of the record's runtime.
pub(crate) struct Connection {
    pub(crate) stream: BufReader<UnixStream>,
    pub(crate) binding: Binding,
    pub(crate) conversation_id: Option<String>,
}

/// Why no connection exists: nothing was written to the bridge either way.
pub(crate) enum Unreachable {
    Unavailable,
    TargetChanged,
}

pub(crate) async fn connect(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<Connection, Unreachable> {
    let unavailable = |_| Unreachable::Unavailable;
    let path = (spec(record).map_err(unavailable)?.socket)(context, record).map_err(unavailable)?;
    let before = check_socket(&path).map_err(unavailable)?;
    check_socket_location(context, record, &path).map_err(unavailable)?;
    let binding = Binding::from_record(record).map_err(|_| Unreachable::TargetChanged)?;
    let expected = conversation(record).map_err(|_| Unreachable::TargetChanged)?;
    let stream = UnixStream::connect(&path)
        .await
        .map_err(|_| Unreachable::Unavailable)?;
    verify_peer(&stream, owner()).map_err(unavailable)?;
    let after = check_socket(&path).map_err(unavailable)?;
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(Unreachable::Unavailable);
    }
    Ok(Connection {
        stream: BufReader::new(stream),
        binding,
        conversation_id: expected.map(String::from),
    })
}

async fn interrupt_async(context: &CliContext, record: &SessionRecord) -> Result<Outcome, Refusal> {
    let Connection {
        mut stream,
        binding,
        conversation_id,
    } = connect(context, record)
        .await
        .map_err(|error| match error {
            Unreachable::Unavailable => Refusal::Unavailable,
            Unreachable::TargetChanged => Refusal::TargetChanged,
        })?;
    tokio::time::timeout(
        CONTROL_TIMEOUT,
        write_frame(
            stream.get_mut(),
            &Request::Interrupt {
                binding,
                conversation_id,
            },
        ),
    )
    .await
    .map_err(|_| Refusal::Unavailable)?
    .map_err(|_| Refusal::Unavailable)?;
    // Once the request is written, the cancellation may have been dispatched.
    let response: Response = tokio::time::timeout(
        INTERRUPT_TIMEOUT + CONTROL_TIMEOUT,
        read_frame(&mut stream, CONTROL_LIMIT),
    )
    .await
    .map_err(|_| Refusal::OutcomeUnknown)?
    .map_err(|_| Refusal::OutcomeUnknown)?;
    match response {
        Response::Interrupted { result } => Ok(result),
        Response::Refused { refusal } => Err(refusal),
        Response::Ready { .. }
        | Response::InvalidBinding
        | Response::Readiness { .. }
        | Response::Sent { .. }
        | Response::SendRefused { .. }
        | Response::Cleared { .. }
        | Response::ClearRefused { .. } => Err(Refusal::TargetChanged),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[tokio::test]
    async fn control_socket_authenticates_kernel_uid() {
        let (_socket_dir, socket) = nils_test_support::short_socket_path("control.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let _client = UnixStream::connect(&socket).await.unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        assert!(verify_peer(&stream, owner()).is_ok());
        let error = verify_peer(&stream, owner().wrapping_add(1)).unwrap_err();
        assert_eq!(error.code(), "agy-bridge-peer-unverified");
    }
}
