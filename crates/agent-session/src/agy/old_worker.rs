//! The processes of an agy worker that is being replaced after a login expiry.
//!
//! `session/close` ends the worker, but nothing shows that a command it had
//! started ends too. Such a command must not keep running beside the new
//! worker. The bridge ends a process only when its descent from the closed
//! worker is proved, and otherwise reports that the worker is not settled.

#[cfg(not(target_os = "linux"))]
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

// Spawning ps while a stop is pinning the Linux runtime can change the
// membership under that proof. Read the parent links without adding a child.
#[cfg(target_os = "linux")]
fn listing() -> Option<Listing> {
    let mut rows = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()? {
        let entry = entry.ok()?;
        let Some(pid) = entry.file_name().to_str()?.parse::<libc::pid_t>().ok() else {
            continue;
        };
        let stat = match std::fs::read(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                continue;
            }
            Err(_) => return None,
        };
        // The command name can contain spaces, parentheses or non-UTF-8 bytes.
        let end = stat.iter().rposition(|byte| *byte == b')')?;
        let fields = std::str::from_utf8(&stat[end + 1..]).ok()?;
        rows.push((pid, fields.split_whitespace().nth(1)?.parse().ok()?));
    }
    Some(rows)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn listing() -> Option<Listing> {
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
        #[cfg(test)]
        let fork = listing_barrier();
        let after = listing()?;
        #[cfg(test)]
        if let Some((pid, parent)) = fork {
            assert!(!before.iter().any(|&(seen, _)| seen == pid));
            assert!(after.contains(&(pid, parent)));
            std::fs::write("second-listing-confirmed", []).unwrap();
        }
        Some(Self {
            before,
            identities,
            after,
        })
    }

    /// Every path starts at the front. If either listing extends a recorded
    /// path, its next PID must also have a retained, parent-verified identity.
    /// This checks the trees we will actually recheck, including missing
    /// identities and roots that vanished while the snapshot was taken.
    fn accounted_for(&self, front: libc::pid_t, trees: &[Tree]) -> bool {
        let recorded: std::collections::BTreeSet<_> = trees
            .iter()
            .flat_map(|tree| std::iter::once(&tree.root).chain(&tree.below))
            .map(|process| process.pid)
            .collect();
        self.before.iter().chain(&self.after).all(|(pid, parent)| {
            (*parent != front && !recorded.contains(parent)) || recorded.contains(pid)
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

/// The processes below `front`, or nothing if their descent is not proved.
pub(super) fn below(front: libc::pid_t) -> Option<Vec<TmuxProcessIdentity>> {
    (0..CAPTURE_ATTEMPTS).find_map(|_| Snapshot::below(&[front])?.descendants(front))
}

/// One direct child of the agy front process and everything below it.
struct Tree {
    root: TmuxProcessIdentity,
    below: Vec<TmuxProcessIdentity>,
}

pub(super) struct OldWorker {
    trees: Vec<Tree>,
    // A retry can prove descent for normal close, but may no longer see a
    // process observed during the failed attempt. Never replace on that basis.
    complete: bool,
}

pub(super) fn live(process: &TmuxProcessIdentity) -> bool {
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
    /// Record the worker's processes while it still runs. Without a direct
    /// child of the front nothing could prove its end, so there is no record.
    pub(super) fn capture(front: libc::pid_t) -> Option<Self> {
        (0..CAPTURE_ATTEMPTS).find_map(|attempt| {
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
                .collect::<Option<Vec<_>>>()
                .filter(|trees| !trees.is_empty())
                .map(|trees| Self {
                    complete: attempt == 0 && snapshot.accounted_for(front, &trees),
                    trees,
                })
        })
    }

    /// After a front exit there is no close acknowledgement. Keep the
    /// identities already seen, including children that were reparented.
    /// Never signal them on this path. A survivor vetoes automatic recovery.
    pub(super) fn include(old: &mut Option<Self>, next: Option<Self>) {
        let (Some(previous), Some(next)) = (old.as_mut(), next) else {
            *old = None;
            return;
        };
        previous.complete &= next.complete;
        for tree in next.trees {
            if let Some(existing) = previous
                .trees
                .iter_mut()
                .find(|item| item.root == tree.root)
            {
                for process in tree.below {
                    if !existing.below.contains(&process) {
                        existing.below.push(process);
                    }
                }
            } else {
                previous.trees.push(tree);
            }
        }
    }

    pub(super) fn gone(&self) -> bool {
        self.complete
            && self
                .trees
                .iter()
                .all(|tree| !live(&tree.root) && !tree.below.iter().any(live))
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
        // Nothing tells the worker from another child of the front. Only the
        // exit of all of them proves that the worker ended.
        if self.trees.iter().any(|tree| live(&tree.root)) {
            return false;
        }
        if !self.trees.iter().flat_map(|tree| &tree.below).any(live) {
            return true;
        }
        if let [worker] = self.trees.as_slice() {
            end(&worker.below);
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

/// The fixture acknowledges a fork or ACP write between real listings.
#[cfg(test)]
fn listing_barrier() -> Option<(libc::pid_t, libc::pid_t)> {
    use std::{fs, path::Path};
    if std::env::var_os("NILS_AGENT_SESSION_TEST_AGY_CAPTURE_STATE").is_none()
        || Path::new("capture-done-marker").exists()
    {
        return None;
    }
    if (!Path::new("split-update").exists() || Path::new("write-before-close").exists())
        && !Path::new("entry-captured").exists()
    {
        fs::write("entry-captured", []).unwrap();
        return None;
    }
    fs::write("capture-go", b"go\n").unwrap();
    let pid: libc::pid_t = fs::read_to_string("capture-done")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    fs::write("capture-done-marker", []).unwrap();
    if pid == 0 {
        return None;
    }
    let parent = if Path::new("deep-escape").exists() {
        "worker-pid"
    } else {
        "front-pid"
    };
    Some((
        pid,
        fs::read_to_string(parent).unwrap().trim().parse().unwrap(),
    ))
}
