//! Run a child with its stdout attached to a pseudo-terminal.
//!
//! `is_terminal` is a property of the descriptor a process inherits, so a pipe
//! or a redirected file can never reproduce a terminal stdout. Commands that
//! refuse a terminal — because their stdout is their only destination and
//! carries a secret — can therefore only be tested on a real PTY.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::process::{Command, Stdio};
use std::thread;

/// One run whose stdout was a pseudo-terminal.
pub struct TerminalOutput {
    /// The child's exit code, or `-1` when a signal ended it.
    pub code: i32,
    /// Everything the child wrote to its terminal, as the terminal saw it.
    pub terminal: String,
    /// The child's stderr. Callers must attach `Stdio::piped()` themselves.
    pub stderr: String,
}

/// Run `command` with its stdout attached to a fresh pseudo-terminal.
///
/// The caller decides the child's stdin, stderr and environment; this only
/// replaces stdout, so a command built for an ordinary capture still runs the
/// same way and differs only in where stdout goes.
pub fn run_on_terminal(mut command: Command) -> TerminalOutput {
    let (master, slave) = open_pty();
    command.stdout(Stdio::from(slave.try_clone().expect("clone pty slave")));
    let child = command.spawn().expect("spawn the child on a pty");
    // Both parent copies of the slave have to go: the master reports end of
    // output only once no descriptor holds the slave open.
    drop(command);
    drop(slave);

    // Drain on another thread. The PTY buffer is small, so a child that blocks
    // writing would deadlock a wait-then-read order.
    let reader = thread::spawn(move || drain(master));
    let output = child.wait_with_output().expect("wait for the child");
    let terminal = reader.join().expect("pty reader");

    TerminalOutput {
        code: output.status.code().unwrap_or(-1),
        terminal,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Return the master and slave for tests that interact with a terminal prompt.
pub fn open_pty() -> (File, File) {
    let mut master_fd = -1;
    let mut slave_fd = -1;
    // SAFETY: `openpty` writes two fresh descriptors into these owned locals.
    let opened = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0, "openpty: {}", io::Error::last_os_error());
    // SAFETY: each descriptor `openpty` returned is owned here exactly once.
    let master = unsafe { File::from_raw_fd(master_fd) };
    // SAFETY: as above.
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    (master, slave)
}

/// Read the master until the pty reports end of output.
fn drain(master: File) -> String {
    let mut captured = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        // SAFETY: `buffer` outlives the call and `master` owns the descriptor.
        let read =
            unsafe { libc::read(master.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if read > 0 {
            captured.extend_from_slice(&buffer[..read as usize]);
            continue;
        }
        // A pty whose last slave descriptor closed reports EIO on Linux and 0
        // elsewhere; both end the run. Retrying EAGAIN keeps a momentarily
        // empty buffer from truncating the capture, which would let a leaked
        // payload slip past a caller's assertions.
        let error = io::Error::last_os_error();
        if read < 0 && error.raw_os_error() == Some(libc::EAGAIN) {
            thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }
        break;
    }
    String::from_utf8_lossy(&captured).into_owned()
}
