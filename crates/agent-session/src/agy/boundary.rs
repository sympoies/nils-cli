//! A worker can outlive its parent and lose its ancestry during reload.
//! Remember the pane's occupants before any provider can create a child.
use crate::{SessionRecord, TmuxProcessIdentity, TmuxRuntimeIdentity};

pub(super) struct Boundary {
    runtime: TmuxRuntimeIdentity,
    original: Vec<TmuxProcessIdentity>,
}

impl Boundary {
    pub(super) fn capture(record: &SessionRecord) -> Option<Self> {
        let runtime = crate::persisted_tmux_runtime_identity(record).ok()??;
        let original = members(&runtime)?;
        Some(Self { runtime, original })
    }

    pub(super) fn clear(&self, record: &SessionRecord) -> bool {
        crate::persisted_tmux_runtime_identity(record)
            .is_ok_and(|current| current.as_ref() == Some(&self.runtime))
            && only_original(&self.original, || members(&self.runtime))
    }
}

// A fork or a changing identity during enumeration invalidates the proof.
fn only_original(
    original: &[TmuxProcessIdentity],
    mut list: impl FnMut() -> Option<Vec<TmuxProcessIdentity>>,
) -> bool {
    let Some(first) = list() else { return false };
    first.iter().all(|member| original.contains(member)) && list().as_ref() == Some(&first)
}

fn members(runtime: &TmuxRuntimeIdentity) -> Option<Vec<TmuxProcessIdentity>> {
    let mut members = live_members(runtime)?;
    members.sort_unstable_by_key(|member| (member.pid, member.start_time));
    members.dedup();
    let bridge = std::process::id() as libc::pid_t;
    for pid in [runtime.pane_pid, bridge] {
        if !members.iter().any(|member| member.pid == pid) {
            return None;
        }
    }
    Some(members)
}

#[cfg(target_os = "linux")]
fn live_members(runtime: &TmuxRuntimeIdentity) -> Option<Vec<TmuxProcessIdentity>> {
    use std::os::unix::fs::MetadataExt;

    let group = crate::linux_process_group_members(runtime.process_group_id?).ok()?;
    let mut members =
        crate::process_session_members(Some(runtime.process_session_id?), runtime.pane_pid).ok()?;
    members.extend(
        group
            .into_iter()
            .filter(|p| !p.zombie)
            .map(|p| TmuxProcessIdentity {
                pid: p.pid,
                start_time: p.start_time,
            }),
    );
    if let Some(scope) = &runtime.control_group {
        // The bridge is itself a member. The teardown reader intended for
        // an outside caller rejects that, so use the read-only scope walk.
        let path = crate::linux_control_group_full_path(std::path::Path::new(&scope.path)).ok()?;
        let matches = || {
            std::fs::metadata(&path).is_ok_and(|meta| {
                meta.is_dir() && meta.dev() == scope.device && meta.ino() == scope.inode
            })
        };
        if !crate::linux_cgroup_mount_identity_matches(runtime) || !matches() {
            return None;
        }
        let pids = crate::delete_recovery::codex_daemons::scope_pids(&path).ok()?;
        if !pids.contains(&(std::process::id() as libc::pid_t)) || !matches() {
            return None;
        }
        for pid in pids {
            members.push(super::control::process_identity(pid).ok()??);
        }
    }
    Some(members)
}

#[cfg(target_os = "macos")]
fn live_members(runtime: &TmuxRuntimeIdentity) -> Option<Vec<TmuxProcessIdentity>> {
    // The pane's session includes its entire process group and any other
    // groups created in that session. The listing helper has already exited
    // before we read identities, so it needs no name-based exemption.
    let session = unsafe { libc::getsid(runtime.pane_pid) };
    if session <= 1 || session != unsafe { libc::getsid(0) } || runtime.control_group.is_some() {
        return None;
    }
    let mut members = Vec::new();
    for (pid, _) in super::old_worker::listing()? {
        if pid <= 1 {
            continue;
        }
        let sid = unsafe { libc::getsid(pid) };
        if sid == -1 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
            return None;
        }
        if sid == session {
            members.extend(super::control::process_identity(pid).ok()?);
        }
    }
    Some(members)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn live_members(_: &TmuxRuntimeIdentity) -> Option<Vec<TmuxProcessIdentity>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_exit_requires_two_complete_matching_memberships() {
        let bridge = TmuxProcessIdentity {
            pid: 10,
            start_time: 1,
        };
        let worker = TmuxProcessIdentity {
            pid: 11,
            start_time: 2,
        };
        let reused = TmuxProcessIdentity {
            pid: 10,
            start_time: 3,
        };
        let original = vec![bridge.clone()];
        for second in [None, Some(vec![bridge, worker]), Some(vec![reused.clone()])] {
            let mut readings = [Some(original.clone()), second].into_iter();
            assert!(!only_original(&original, || readings.next().unwrap()));
        }
        assert!(!only_original(&original, || Some(vec![reused.clone()])));
        assert!(!only_original(&original, || None));
        assert!(only_original(&original, || Some(original.clone())));
    }
}
