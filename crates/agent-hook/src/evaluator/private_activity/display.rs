//! stderr is an untrusted request queue, never a reply channel. Only the
//! selected process can transfer a fresh reply socket for this exact event.

use crate::model::Product;
use crate::session_metadata::{DISPLAY_CHANNEL, DISPLAY_TIMEOUT, display_result};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
#[cfg(target_os = "linux")]
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant, SystemTime};

#[cfg(target_os = "linux")]
use nix::sys::socket::{self, sockopt};

pub(in crate::evaluator) struct Offer<'a> {
    socket: UnixDatagram,
    id: &'a str,
    expected: [u8; 36],
    pending: &'a mut Option<Vec<u8>>,
}

impl<'a> Offer<'a> {
    pub(super) fn prepare(
        command: &mut Command,
        product: Product,
        id: &'a str,
        event: &[u8],
        pending: &'a mut Option<Vec<u8>>,
    ) -> Option<Self> {
        command.env_remove(DISPLAY_CHANNEL);
        if !cfg!(target_os = "linux") || product != Product::Claude || pending.is_none() {
            return None;
        }
        let (socket, peer) = UnixDatagram::pair().ok()?;
        socket.set_nonblocking(true).ok()?;
        peer.set_nonblocking(true).ok()?;
        #[cfg(target_os = "linux")]
        {
            socket::setsockopt(&socket, sockopt::PassCred, &true).ok()?;
            socket::setsockopt(&socket, sockopt::ReceiveTimestampns, &true).ok()?;
        }
        command
            .env(DISPLAY_CHANNEL, "1")
            .stderr(OwnedFd::from(peer));
        Some(Self {
            socket,
            id,
            expected: display_result(id, event, 0),
            pending,
        })
    }

    pub(in crate::evaluator) fn wait(&self, remaining: Duration) {
        #[cfg(target_os = "linux")]
        {
            use nix::poll::{PollFd, PollFlags, poll};
            use std::os::fd::AsFd;
            let mut fds = [PollFd::new(self.socket.as_fd(), PollFlags::POLLIN)];
            let _ = poll(&mut fds, remaining.as_millis() as u16);
        }
        #[cfg(not(target_os = "linux"))]
        std::thread::sleep(remaining);
    }

    pub(in crate::evaluator) fn confirms_success(&self, stdout: &[u8]) -> bool {
        crate::strict_json::from_slice(stdout).is_ok_and(|output| {
            output["schema_version"] == "cli.agent-session.activity-event.v1"
                && output["ok"] == true
                && output["data"]["id"] == self.id
                && output.get("error").is_none()
        })
    }

    pub(in crate::evaluator) fn finish_if_admitted(
        &mut self,
        child: &mut Child,
        cutoff: SystemTime,
    ) -> Option<Completion> {
        let (reply, queued, rendered) = receive(&self.socket, child.id(), &self.expected, cutoff)?;
        if queued >= cutoff {
            return Some(Completion::Late);
        }
        let start = Instant::now();
        // Submission is atomic. An unsent projection can only fall back
        // after successful event completion.
        if let Some(data) = self.pending.as_ref()
            && reply.set_nonblocking(true).is_ok()
            && reply.send(data).is_ok()
        {
            self.pending.take();
        }
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some(Completion::Exited(status, start.elapsed())),
                Ok(None) if start.elapsed() < DISPLAY_TIMEOUT => {
                    std::thread::sleep(
                        Duration::from_millis(10)
                            .min(DISPLAY_TIMEOUT.saturating_sub(start.elapsed())),
                    );
                }
                Ok(None) => {
                    // Only this forced stop needs the helper's rendered status.
                    // The caller also requires the matching success envelope.
                    super::super::terminate_process_group(child);
                    return Some(Completion::Stalled(rendered, start.elapsed()));
                }
                Err(_) => return None,
            }
        }
    }
}

pub(in crate::evaluator) enum Completion {
    Late,
    Exited(ExitStatus, Duration),
    Stalled(ExitStatus, Duration),
}

#[cfg(target_os = "linux")]
fn receive(
    socket: &UnixDatagram,
    pid: u32,
    expected: &[u8; 36],
    cutoff: SystemTime,
) -> Option<(UnixDatagram, SystemTime, ExitStatus)> {
    use socket::{ControlMessageOwned, MsgFlags};
    use std::io::IoSliceMut;
    use std::os::fd::{AsRawFd, FromRawFd};

    let mut data = [0u8; 37];
    // Reserve Linux's full SCM_MAX_FD, so even a malformed request cannot
    // truncate the control list and leave installed descriptors unowned.
    let mut control = nix::cmsg_space!(libc::ucred, libc::timespec, [libc::c_int; 253]);
    loop {
        let mut buffers = [IoSliceMut::new(&mut data)];
        let message = socket::recvmsg::<()>(
            socket.as_raw_fd(),
            &mut buffers,
            Some(&mut control),
            MsgFlags::MSG_CMSG_CLOEXEC,
        )
        .ok()?;
        let mut sender = None;
        let mut timestamp = None;
        let mut rights = Vec::new();
        for item in message.cmsgs().ok()? {
            match item {
                ControlMessageOwned::ScmCredentials(cred) => sender = Some(cred.pid()),
                ControlMessageOwned::ScmTimestampns(ts) => timestamp = Some(ts),
                ControlMessageOwned::ScmRights(fds) => {
                    // SAFETY: recvmsg installed a new descriptor for every right.
                    rights.extend(
                        fds.into_iter()
                            .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) }),
                    );
                }
                _ => {}
            }
        }
        let len = message.bytes;
        let ts = timestamp?;
        let queued =
            SystemTime::UNIX_EPOCH + Duration::new(ts.tv_sec() as u64, ts.tv_nsec() as u32);
        if sender == Some(pid as libc::pid_t) && rights.len() == 1 && &data[..len] == expected {
            let reply = UnixDatagram::from(rights.pop()?);
            if socket::getsockopt(&reply, sockopt::PeerCredentials)
                .is_ok_and(|cred| cred.pid() == pid as libc::pid_t)
            {
                let status = i32::from_be_bytes(data[..4].try_into().ok()?);
                return Some((reply, queued, ExitStatus::from_raw(status << 8)));
            }
        }
        // Drain past unrelated stderr already in front of a timely result,
        // without letting new traffic keep the event alive after its deadline.
        if queued >= cutoff {
            return None;
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn receive(
    _: &UnixDatagram,
    _: u32,
    _: &[u8; 36],
    _: SystemTime,
) -> Option<(UnixDatagram, SystemTime, ExitStatus)> {
    None
}
