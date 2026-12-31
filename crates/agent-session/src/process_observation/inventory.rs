//! Linux survivor evidence. Only the runtime probe decides liveness.
use super::*;
use delete_recovery::codex_daemons::{proven_pid, scope_pids};

#[derive(Default)]
pub(crate) struct Inventory {
    pub(crate) members: Vec<Member>,
    pub(crate) complete: bool,
}

pub(crate) struct Member {
    pub(crate) pid: libc::pid_t,
    pub(crate) command: String,
    start_time: u64,
    session_id: libc::pid_t,
}

impl Inventory {
    /// A stale pane PID must not exempt a replacement's POSIX session.
    pub(crate) fn pane_session(&self, identity: &TmuxRuntimeIdentity) -> Option<libc::pid_t> {
        let pane = self.members.iter().find(|m| m.pid == identity.pane_pid)?;
        (pane.start_time == identity.resolved_pane_start_time().ok()??
            && pane.session_id == identity.process_session_id?)
            .then_some(pane.session_id)
    }
}

impl Member {
    pub(crate) fn detached_from(&self, pane_session: libc::pid_t) -> bool {
        self.session_id != pane_session
    }

    pub(crate) fn describe(&self) -> String {
        // Keep separators and the detached label outside the quoted name.
        if self
            .command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        {
            format!("pid {}, command {}", self.pid, self.command)
        } else {
            format!("pid {}, command {:?}", self.pid, self.command)
        }
    }
}

fn live(pid: libc::pid_t) -> Option<LinuxProcessIdentity> {
    let process = read_linux_process_identity(pid).ok()??;
    (!process.zombie && process.session_id > 0).then_some(process)
}

fn unchanged(before: LinuxProcessIdentity) -> bool {
    live(before.pid).is_some_and(|after| {
        after.start_time == before.start_time && after.session_id == before.session_id
    })
}

fn member(process: LinuxProcessIdentity) -> Member {
    // comm and argv[0] are writable process titles. Never use them for display.
    let command = fs::read_link(format!("/proc/{}/exe", process.pid))
        .ok()
        .and_then(|path| {
            // Trimming the path first could promote a parent directory to the name.
            let leaf = path.file_name()?.to_string_lossy();
            Some(delete_recovery::command_name(
                leaf.strip_suffix(" (deleted)").unwrap_or(&leaf),
            ))
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown command".into());
    Member {
        pid: process.pid,
        start_time: process.start_time,
        session_id: process.session_id,
        command,
    }
}

fn caller_files() -> Option<(String, String)> {
    Some((
        fs::read_to_string("/proc/self/stat").ok()?,
        fs::read_to_string("/proc/self/status").ok()?,
    ))
}

// cgroup.procs uses the caller's PID namespace. An inherited procfs mount
// can use another namespace even when the numeric PID is present in both.
// NStgid lists one value per level from the procfs mount to the caller.
fn same_pid_view(stat: &str, status: &str) -> bool {
    let mut levels = status
        .lines()
        .filter_map(|line| line.strip_prefix("NStgid:"));
    let Some(ids) = levels.next() else {
        return false;
    };
    let pid = unsafe { libc::getpid() };
    let group = unsafe { libc::getpgrp() };
    let session = unsafe { libc::getsid(0) };
    pid > 0
        && group > 0
        && session > 0
        && levels.next().is_none()
        && ids.trim_ascii() == pid.to_string()
        && linux_procfs_identity_matches_caller(stat, pid, group, session)
}

pub(super) fn process(pid: libc::pid_t, start_time: u64) -> Option<Member> {
    let (stat, status) = caller_files()?;
    if !same_pid_view(&stat, &status) {
        return None;
    }
    let before = live(pid)?;
    if before.start_time != start_time {
        return None;
    }
    let named = member(before);
    unchanged(before).then_some(named)
}

pub(crate) fn scan(group: &TmuxControlGroupIdentity, root: &Path) -> Inventory {
    let Some((stat, status)) = caller_files() else {
        return Inventory::default();
    };
    scan_with_caller(group, root, &stat, &status)
}

pub(super) fn scan_with_caller(
    group: &TmuxControlGroupIdentity,
    root: &Path,
    stat: &str,
    status: &str,
) -> Inventory {
    if !same_pid_view(stat, status) {
        return Inventory::default();
    }
    checked_scan(group, root).unwrap_or_default()
}

fn checked_scan(group: &TmuxControlGroupIdentity, root: &Path) -> Option<Inventory> {
    if let Some(boot) = &group.boot_id
        && linux_boot_id().ok().as_ref() != Some(boot)
    {
        return None;
    }
    let path = Path::new(&group.path);
    if !valid_tmux_spawn_control_group_path(path) {
        return None;
    }
    let path = linux_control_group_full_path_at_root(path, root).ok()?;
    let matches_group = || {
        fs::metadata(&path).is_ok_and(|meta| {
            meta.is_dir() && meta.dev() == group.device && meta.ino() == group.inode
        })
    };
    if !matches_group() {
        return None;
    }
    let pids = scope_pids(&path).ok()?;
    let observed: Vec<_> = pids
        .iter()
        .copied()
        .filter_map(live)
        .map(|process| {
            let named =
                (!proven_pid(process.pid, Some(process.start_time))).then(|| member(process));
            (process, named)
        })
        .collect();

    // Recheck the full set, including exempt daemons, before trusting any name.
    if scope_pids(&path).ok()? != pids {
        return None;
    }
    let events = fs::read_to_string(path.join("cgroup.events")).ok();
    let populated = events
        .as_deref()
        .and_then(|text| control_group_event(text, "populated"));
    let mut complete = group.boot_id.is_some()
        && observed.len() == pids.len()
        && populated == Some(if pids.is_empty() { "0" } else { "1" });
    let mut members = Vec::new();
    for (process, named) in observed {
        if !unchanged(process) {
            complete = false;
        } else if let Some(named) = named {
            members.push(named);
        }
    }
    matches_group().then_some(Inventory { members, complete })
}
