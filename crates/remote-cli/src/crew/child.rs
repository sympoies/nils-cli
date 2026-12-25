//! A local helper process with a time limit and file-backed output.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Output beyond this is cut off.
pub(super) const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Run `command` without stdin and without the operator's crew settings.
/// Returns its exit status and stdout, or `None` when it cannot run or does
/// not finish within `limit`. Its stderr is discarded.
pub(super) fn run(mut command: Command, limit: Duration) -> Option<(ExitStatus, Vec<u8>)> {
    let stdout = tempfile::tempfile().ok()?;
    super::env::scrub(&mut command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().ok()?)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let status = wait(&mut child, Instant::now() + limit)?;
    Some((status, read(&stdout).ok()?))
}

fn wait(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                // SAFETY: The unreaped child leads its own process group.
                if unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) } != 0 {
                    let _ = child.kill();
                }
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn read(file: &File) -> io::Result<Vec<u8>> {
    let len = file.metadata()?.len().min(MAX_OUTPUT_BYTES as u64) as usize;
    let mut output = vec![0; len];
    file.read_exact_at(&mut output, 0)?;
    Ok(output)
}
