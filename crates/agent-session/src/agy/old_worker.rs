//! The processes of an agy worker that is being replaced after a login expiry.
//!
//! `session/close` ends the worker, but nothing shows that a command it had
//! started ends too. Such a command must not keep running beside the new
//! worker. The bridge ends a process only when its descent from the closed
//! worker is proved, and otherwise reports that the worker is not settled.

use std::process::Command;
use std::time::{Duration, Instant};

use super::control::process_identity;
use crate::TmuxProcessIdentity;

/// How long one send waits for the closed worker to exit.
const EXIT_WAIT: Duration = Duration::from_secs(1);

/// How often a capture is repeated when a parent changed under it.
const CAPTURE_ATTEMPTS: usize = 3;

/// Process IDs with their parents.
type Listing = Vec<(libc::pid_t, libc::pid_t)>;

/// Start times between two listings. A process is proved to descend from
/// another one only if both listings agree on every parent in between.
struct Snapshot {
    before: Listing,
    identities: Vec<TmuxProcessIdentity>,
    after: Listing,
}

fn listing() -> Option<Listing> {
    let mut command = Command::new("/bin/ps");
    command.args(["-axo", "pid=,ppid="]);
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, Duration::from_secs(1), 1024 * 1024)
            .ok()
            .filter(|output| output.status.success())?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect()
}

fn children(listing: &Listing, parent: libc::pid_t) -> Vec<libc::pid_t> {
    listing
        .iter()
        .filter(|(pid, ppid)| *ppid == parent && *pid != parent)
        .map(|(pid, _)| *pid)
        .collect()
}

impl Snapshot {
    fn below(roots: &[libc::pid_t]) -> Option<Self> {
        let before = listing()?;
        let mut identities = Vec::new();
        let mut parents = roots.to_vec();
        while let Some(parent) = parents.pop() {
            for pid in children(&before, parent) {
                parents.push(pid);
                identities.extend(process_identity(pid).ok()?);
            }
        }
        Some(Self {
            before,
            identities,
            after: listing()?,
        })
    }

    fn descendants(&self, root: libc::pid_t) -> Option<Vec<TmuxProcessIdentity>> {
        let mut found = Vec::new();
        let mut parents = vec![root];
        while let Some(parent) = parents.pop() {
            for pid in children(&self.before, parent) {
                parents.push(pid);
                match self.after.iter().find(|(current, _)| *current == pid) {
                    // It exited, so there is nothing to end.
                    None => {}
                    Some((_, ppid)) if *ppid == parent => {
                        found.extend(self.identities.iter().find(|known| known.pid == pid));
                    }
                    Some(_) => return None,
                }
            }
        }
        Some(found.into_iter().cloned().collect())
    }
}

/// One direct child of the agy front process and everything below it.
struct Tree {
    root: TmuxProcessIdentity,
    below: Vec<TmuxProcessIdentity>,
}

pub(super) struct OldWorker(Vec<Tree>);

fn live(process: &TmuxProcessIdentity) -> bool {
    // An unreadable identity counts as live, so it is never taken as ended.
    process_identity(process.pid).map_or(true, |current| current.as_ref() == Some(process))
}

fn kill(process: &TmuxProcessIdentity) {
    if process_identity(process.pid).is_ok_and(|current| current.as_ref() == Some(process)) {
        // SAFETY: kill takes no pointers, and the start time was just matched.
        unsafe { libc::kill(process.pid, libc::SIGKILL) };
    }
}

impl OldWorker {
    /// Record the worker's processes while it still runs.
    pub(super) fn capture(front: libc::pid_t) -> Option<Self> {
        (0..CAPTURE_ATTEMPTS).find_map(|_| {
            let snapshot = Snapshot::below(&[front])?;
            let all = snapshot.descendants(front)?;
            children(&snapshot.before, front)
                .into_iter()
                .filter_map(|pid| all.iter().find(|known| known.pid == pid))
                .map(|root| {
                    Some(Tree {
                        root: root.clone(),
                        below: snapshot.descendants(root.pid)?,
                    })
                })
                .collect::<Option<_>>()
                .map(Self)
        })
    }

    /// Wait until the closed worker has exited, and end what it left behind.
    pub(super) async fn settled(&self) -> bool {
        let deadline = Instant::now() + EXIT_WAIT;
        while !self.settle() {
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        true
    }

    fn settle(&self) -> bool {
        let exited: Vec<_> = self.0.iter().filter(|tree| !live(&tree.root)).collect();
        if exited.is_empty() {
            // A front without children runs no worker process.
            return self.0.is_empty();
        }
        let left: Vec<_> = exited
            .iter()
            .filter(|tree| tree.below.iter().any(live))
            .collect();
        match left.as_slice() {
            [] => return true,
            [worker] => end(&worker.below),
            // Two children of the front left processes. Neither is proved to
            // be the worker, because the front can have helpers.
            _ => {}
        }
        false
    }
}

/// End the commands with what they have started since the capture, or nothing
/// if that is not proved. The caller checks again.
fn end(commands: &[TmuxProcessIdentity]) {
    let commands: Vec<_> = commands.iter().filter(|process| live(process)).collect();
    let roots: Vec<_> = commands.iter().map(|process| process.pid).collect();
    let Some(snapshot) = Snapshot::below(&roots) else {
        return;
    };
    let started: Option<Vec<_>> = roots.iter().map(|pid| snapshot.descendants(*pid)).collect();
    // The start times still match, so the snapshot saw these same commands.
    if let Some(started) = started
        && commands.iter().all(|process| live(process))
    {
        commands.into_iter().for_each(kill);
        started.iter().flatten().for_each(kill);
    }
}
