//! Read-only evidence for delete receipts. Never used to authorize termination.
use super::*;

#[derive(Clone, Debug, Serialize)]
pub struct SkippedProcess {
    pub pid: libc::pid_t,
    pub reason: &'static str,
    pub membership: &'static str,
    #[cfg(any(target_os = "linux", test))]
    #[serde(skip)]
    pub(super) start_time: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Boundary {
    pub populated: Option<bool>,
    pub member_pids: Vec<libc::pid_t>,
    pub members_complete: bool,
    pub populated_without_visible_members: bool,
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn observe(
    mut scan: ProcessScan,
    record: &SessionRecord,
    root: &Path,
    proc_root: &Path,
    read_start: impl Fn(libc::pid_t) -> Option<u64>,
) -> ProcessScan {
    let current = persisted_tmux_runtime_identity(record);
    let prior = persisted_prior_tmux_runtime_identities(record);
    let mut verified = current.is_ok() && prior.is_ok();
    let mut paths = Vec::new();
    let mut boundary = Boundary {
        populated: Some(false),
        members_complete: true,
        ..Default::default()
    };
    let mut seen = std::collections::HashSet::new();
    for group in current
        .ok()
        .flatten()
        .into_iter()
        .chain(prior.unwrap_or_default())
        .filter_map(|identity| identity.control_group)
        .filter(|group| seen.insert((group.device, group.inode, group.path.clone())))
    {
        let path = root.join(group.path.trim_start_matches('/'));
        let matches = || {
            fs::metadata(&path).is_ok_and(|meta| {
                meta.is_dir() && meta.dev() == group.device && meta.ino() == group.inode
            })
        };
        if !matches()
            || group.boot_id.as_ref().is_some_and(|boot| {
                fs::read_to_string(proc_root.join("sys/kernel/random/boot_id"))
                    .map_or(true, |current| current.trim() != boot)
            })
        {
            verified = false;
            continue;
        }
        let populated = population(&path);
        let (members, complete) = visible_members(&path);
        if !matches() {
            verified = false;
            continue;
        }
        paths.push(group.path);
        let invisible = populated == Some(true) && members.is_empty();
        boundary.populated_without_visible_members |= invisible;
        boundary.members_complete &= complete && !invisible;
        if populated == Some(true) {
            boundary.populated = Some(true);
        } else if (populated.is_none() || !members.is_empty()) && boundary.populated != Some(true) {
            boundary.populated = None;
        }
        boundary.member_pids.extend(members);
    }
    if !verified || paths.is_empty() {
        boundary.members_complete = false;
        if boundary.populated != Some(true) {
            boundary.populated = None;
        }
    }
    boundary.member_pids.sort_unstable();
    boundary.member_pids.dedup();
    if paths.is_empty() {
        scan.boundary = boundary;
        return scan;
    }
    for process in &mut scan.skipped {
        let Some(start) = process.start_time else {
            continue;
        };
        let Some(path) = marker_cgroup_path(&proc_root.join(process.pid.to_string())) else {
            continue;
        };
        if read_start(process.pid) != Some(start) {
            continue;
        }
        let listed = boundary.member_pids.binary_search(&process.pid).is_ok();
        let inside = paths
            .iter()
            .any(|scope| Path::new(&path).starts_with(scope));
        process.membership = if inside
            && (listed || !boundary.members_complete)
            && boundary.populated != Some(false)
        {
            "inside"
        } else if !inside && !listed && verified {
            "outside"
        } else {
            "unknown"
        };
    }
    scan.boundary = boundary;
    scan
}

#[cfg(any(target_os = "linux", test))]
fn population(path: &Path) -> Option<bool> {
    let events = fs::read_to_string(path.join("cgroup.events")).ok()?;
    let mut values = events
        .lines()
        .filter_map(|line| line.strip_prefix("populated "));
    match (values.next()?, values.next()) {
        ("0", None) => Some(false),
        ("1", None) => Some(true),
        _ => None,
    }
}

// Unlike the strict scope_pids guard, keep readable portions of a partial walk.
#[cfg(any(target_os = "linux", test))]
fn visible_members(path: &Path) -> (Vec<libc::pid_t>, bool) {
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut pending = vec![path.to_path_buf()];
    let mut inspected = 0;
    let mut members = Vec::new();
    let mut complete = true;
    while let Some(directory) = pending.pop() {
        inspected += 1;
        if Instant::now() >= deadline {
            return (members, false);
        }
        match fs::read_to_string(directory.join("cgroup.procs")) {
            Ok(text) => {
                for value in text.split_whitespace() {
                    if members.len() == 128 {
                        return (members, false);
                    }
                    match value.parse::<libc::pid_t>() {
                        Ok(pid) if pid > 0 => members.push(pid),
                        _ => complete = false,
                    }
                }
            }
            Err(_) => complete = false,
        }
        let Ok(entries) = fs::read_dir(directory) else {
            complete = false;
            continue;
        };
        for entry in entries {
            match entry.and_then(|entry| Ok((entry.file_type()?, entry.path()))) {
                Ok((kind, child)) if kind.is_dir() => {
                    if inspected + pending.len() < 128 {
                        pending.push(child);
                    } else {
                        complete = false;
                    }
                }
                Ok(_) => {}
                Err(_) => complete = false,
            }
        }
    }
    (members, complete)
}
