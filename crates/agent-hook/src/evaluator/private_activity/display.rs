//! A single private datagram in each direction. Event stdin and stdout keep
//! their ordinary formats. Only the event child gets the peer in place of
//! its discarded stderr. No settings are sent until it requests them.

use crate::model::Product;
use crate::session_metadata::{DISPLAY_CHANNEL, DISPLAY_TIMEOUT, EVENT_ADMITTED};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

pub(in crate::evaluator) struct Offer<'a> {
    socket: UnixDatagram,
    pending: &'a mut Option<Vec<u8>>,
}

impl<'a> Offer<'a> {
    pub(super) fn prepare(
        command: &mut Command,
        product: Product,
        pending: &'a mut Option<Vec<u8>>,
    ) -> Option<Self> {
        command.env_remove(DISPLAY_CHANNEL);
        if product != Product::Claude || pending.is_none() {
            return None;
        }
        let (socket, peer) = UnixDatagram::pair().ok()?;
        socket.set_nonblocking(true).ok()?;
        peer.set_nonblocking(true).ok()?;
        command
            .env(DISPLAY_CHANNEL, "1")
            .stderr(OwnedFd::from(peer));
        Some(Self { socket, pending })
    }

    pub(in crate::evaluator) fn finish_if_admitted(
        &mut self,
        child: &mut Child,
    ) -> Option<Duration> {
        let mut reply = [0; EVENT_ADMITTED.len() + 1];
        let len = self.socket.recv(&mut reply).ok()?;
        if &reply[..len] != EVENT_ADMITTED {
            return None;
        }
        let start = Instant::now();
        // Datagram delivery is atomic. Never replay a submitted observation,
        // even if the helper exits before finishing its best-effort write.
        if let Some(data) = self.pending.as_ref()
            && self.socket.send(data).is_ok()
        {
            self.pending.take();
        }
        // Admission succeeded even if display persistence fails or hangs.
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if start.elapsed() < DISPLAY_TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    super::super::terminate_process_group(child);
                    break;
                }
            }
        }
        Some(start.elapsed())
    }
}
