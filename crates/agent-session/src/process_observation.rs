use super::*;

#[cfg(target_os = "linux")]
pub(crate) mod inventory;
mod survivors;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Snapshot {
    kind: u8,
    state: u8,
    pid: libc::pid_t,
    start_time: u64,
    observed_at: u64,
    flags: u8,
}

fn kind_code(value: &str) -> u8 {
    match value {
        "identity" => 1,
        "process group" => 2,
        "session" => 3,
        "cgroup" => 4,
        "tmux verification" => 5,
        _ => unreachable!(),
    }
}
fn kind_name(value: u8) -> &'static str {
    match value {
        1 => "identity",
        2 => "process group",
        3 => "session",
        4 => "cgroup",
        5 => "tmux verification",
        _ => unreachable!(),
    }
}
fn state_code(value: &str) -> u8 {
    match value {
        "present" => 1,
        "unreadable" => 2,
        "absent" => 3,
        "boot identity unreadable" => 4,
        "path unavailable" => 5,
        "unknown (no verified mount provenance)" => 6,
        "metadata unreadable" => 7,
        "identity mismatch" => 8,
        "events unreadable" => 9,
        "events invalid" => 10,
        "stopped" => 11,
        _ => unreachable!(),
    }
}
fn state_name(value: u8) -> &'static str {
    match value {
        1 => "present",
        2 => "unreadable",
        3 => "absent",
        4 => "boot identity unreadable",
        5 => "path unavailable",
        6 => "unknown (no verified mount provenance)",
        7 => "metadata unreadable",
        8 => "identity mismatch",
        9 => "events unreadable",
        10 => "events invalid",
        11 => "stopped",
        _ => unreachable!(),
    }
}
impl Snapshot {
    fn describe(self) -> String {
        let identity = if self.flags & 1 == 0 {
            String::new()
        } else if self.flags & 2 != 0 {
            format!(", pid {}, start time {}", self.pid, self.start_time)
        } else {
            format!(", id {}", self.pid)
        };
        format!(
            "{}: {}{}",
            kind_name(self.kind),
            state_name(self.state),
            identity
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Observation {
    primary: Snapshot,
    boundary_id: Option<libc::pid_t>,
    #[cfg(target_os = "linux")]
    cgroup: Option<(u64, u64)>,
    later: [Option<Snapshot>; 2],
}

impl Observation {
    pub(super) fn new(
        kind: &'static str,
        state: &'static str,
        pid: Option<libc::pid_t>,
        start_time: Option<u64>,
    ) -> Self {
        Self {
            primary: Snapshot {
                kind: kind_code(kind),
                state: state_code(state),
                pid: pid.unwrap_or_default(),
                start_time: start_time.unwrap_or_default(),
                observed_at: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
                flags: u8::from(pid.is_some()) | (u8::from(start_time.is_some()) << 1),
            },
            boundary_id: None,
            #[cfg(target_os = "linux")]
            cgroup: None,
            later: [None; 2],
        }
    }
    pub(super) fn describe(self, record: &SessionRecord) -> String {
        self.describe_at_root(record, Path::new("/sys/fs/cgroup"))
    }

    fn describe_at_root(self, record: &SessionRecord, root: &Path) -> String {
        let boundary = self
            .boundary_id
            .map(|id| format!(", session {id}"))
            .unwrap_or_default();
        let mut text = format!(
            "{}{} (observed during verification at Unix time {})",
            self.primary.describe(),
            boundary,
            self.primary.observed_at
        );
        if self.primary.state == state_code("present") {
            text.push_str(&survivors::describe(self, record, root));
        }
        for later in self.later.into_iter().flatten() {
            text.push_str(&format!(
                "; later {} (observed at Unix time {})",
                later.describe(),
                later.observed_at
            ));
        }
        text
    }
    #[cfg(target_os = "linux")]
    pub(super) fn in_session(mut self, id: libc::pid_t) -> Self {
        self.boundary_id = Some(id);
        self
    }
    #[cfg(target_os = "linux")]
    fn in_cgroup(mut self, group: &TmuxControlGroupIdentity) -> Self {
        self.cgroup = Some((group.device, group.inode));
        self
    }

    pub(super) fn followed_by(mut self, later: Observation) -> Self {
        if let Some(slot) = self.later.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(later.primary);
        }
        self
    }
}

type Probe = (ProcessGroupStatus, Option<Observation>);

fn result(
    status: ProcessGroupStatus,
    kind: &'static str,
    state: &'static str,
    pid: Option<libc::pid_t>,
    start: Option<u64>,
) -> Probe {
    (status, Some(Observation::new(kind, state, pid, start)))
}

pub(super) fn runtime(identity: &TmuxRuntimeIdentity) -> Probe {
    if runtime_is_from_prior_boot(identity) {
        return (ProcessGroupStatus::Stopped, None);
    }
    #[cfg(target_os = "linux")]
    if let Some(group) = identity.control_group.as_ref() {
        return cgroup(identity, group, Path::new("/sys/fs/cgroup"));
    }
    #[cfg(target_os = "linux")]
    if let Some(session) = identity.process_session_id
        && !identity.process_session_members.is_empty()
    {
        return session_probe(identity, session);
    }
    match identity.process_group_id {
        Some(group) => {
            let status = process_group_status(group);
            result(
                status,
                "process group",
                if status == ProcessGroupStatus::Running {
                    "present"
                } else if status == ProcessGroupStatus::Unknown {
                    "unreadable"
                } else {
                    "absent"
                },
                Some(group),
                None,
            )
        }
        None => (ProcessGroupStatus::Stopped, None),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn session_probe(identity: &TmuxRuntimeIdentity, session: libc::pid_t) -> Probe {
    for captured in &identity.process_session_members {
        match read_linux_process_identity(captured.pid) {
            Ok(Some(current)) if current.start_time == captured.start_time && !current.zombie => {
                return result(
                    ProcessGroupStatus::Running,
                    "identity",
                    "present",
                    Some(captured.pid),
                    Some(captured.start_time),
                );
            }
            Ok(_) => {}
            Err(_) => {
                return result(
                    ProcessGroupStatus::Unknown,
                    "identity",
                    "unreadable",
                    Some(captured.pid),
                    Some(captured.start_time),
                );
            }
        }
    }
    match linux_process_session_members(session) {
        Ok(members) if members.is_empty() => result(
            ProcessGroupStatus::Stopped,
            "session",
            "stopped",
            Some(session),
            None,
        ),
        Ok(members) => (
            ProcessGroupStatus::Running,
            Some(
                Observation::new(
                    "session",
                    "present",
                    Some(members[0].pid),
                    Some(members[0].start_time),
                )
                .in_session(session),
            ),
        ),
        Err(_) => result(
            ProcessGroupStatus::Unknown,
            "session",
            "unreadable",
            Some(session),
            None,
        ),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn cgroup(
    identity: &TmuxRuntimeIdentity,
    group: &TmuxControlGroupIdentity,
    root: &Path,
) -> Probe {
    let unknown = |state| result(ProcessGroupStatus::Unknown, "cgroup", state, None, None);
    if let Some(boot_id) = group.boot_id.as_deref() {
        match linux_boot_id() {
            Ok(current) if current == boot_id => {}
            Ok(_) => return (ProcessGroupStatus::Stopped, None),
            Err(_) => return unknown("boot identity unreadable"),
        }
    }
    for captured in identity
        .process_session_members
        .iter()
        .chain(&identity.control_group_members)
    {
        match read_linux_process_identity(captured.pid) {
            Ok(Some(current)) if current.start_time == captured.start_time && !current.zombie => {
                if delete_recovery::codex_daemons::proven_pid(
                    captured.pid,
                    Some(captured.start_time),
                ) {
                    continue;
                }
                return (
                    ProcessGroupStatus::Running,
                    Some(
                        Observation::new(
                            "identity",
                            "present",
                            Some(captured.pid),
                            Some(captured.start_time),
                        )
                        .in_cgroup(group),
                    ),
                );
            }
            Ok(_) => {}
            Err(_) => {
                return result(
                    ProcessGroupStatus::Unknown,
                    "identity",
                    "unreadable",
                    Some(captured.pid),
                    Some(captured.start_time),
                );
            }
        }
    }
    let path = match linux_control_group_full_path_at_root(Path::new(&group.path), root) {
        Ok(path) => path,
        Err(_) => return unknown("path unavailable"),
    };
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return if linux_cgroup_absence_is_trusted(identity, root) {
                result(ProcessGroupStatus::Stopped, "cgroup", "stopped", None, None)
            } else {
                unknown("unknown (no verified mount provenance)")
            };
        }
        Err(_) => return unknown("metadata unreadable"),
    };
    if !metadata.is_dir() || metadata.dev() != group.device || metadata.ino() != group.inode {
        return unknown("identity mismatch");
    }
    let events = match fs::read_to_string(path.join("cgroup.events")) {
        Ok(events) => events,
        Err(_) => return unknown("events unreadable"),
    };
    match events.lines().find_map(|line| {
        let (name, value) = line.split_once(' ')?;
        (name == "populated").then_some(value)
    }) {
        Some("0") => result(ProcessGroupStatus::Stopped, "cgroup", "stopped", None, None),
        Some("1") if delete_recovery::codex_daemons::provider_only_scope(&path) => {
            result(ProcessGroupStatus::Stopped, "cgroup", "stopped", None, None)
        }
        Some("1") => (
            ProcessGroupStatus::Running,
            Some(Observation::new("cgroup", "present", None, None).in_cgroup(group)),
        ),
        _ => unknown("events invalid"),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn stopped_runtime_cgroup_names_an_unattributed_survivor() {
        let tmp = tempfile::TempDir::new().unwrap();
        let scope = "tmux-spawn-00000000-0000-4000-8000-000000000001.scope";
        let group_dir = tmp.path().join(scope);
        let subgroup = group_dir.join("helpers");
        fs::create_dir_all(&subgroup).unwrap();
        fs::write(group_dir.join("cgroup.events"), "populated 1\n").unwrap();
        fs::write(group_dir.join("cgroup.procs"), "").unwrap();
        // A member in a descendant cgroup has no captured session identity.
        let pid = std::process::id();
        fs::write(subgroup.join("cgroup.procs"), format!("{pid}\n")).unwrap();
        let metadata = fs::metadata(&group_dir).unwrap();
        let group = TmuxControlGroupIdentity {
            path: format!("/{scope}"),
            device: metadata.dev(),
            inode: metadata.ino(),
            boot_id: None,
        };
        let mut record = crate::codex_account::record_with_binding_value(json!(null));
        let mut identity: TmuxRuntimeIdentity = serde_json::from_value(json!({
            "launch_id": record.runtime.as_ref().unwrap().launch_id,
            "session_id": "$91", "pane_id": "%91", "pane_pid": 2000000000,
            "control_group": group,
        }))
        .unwrap();
        persist_tmux_runtime_identity(&mut record, &identity).unwrap();

        let (status, evidence) = cgroup(&identity, &group, tmp.path());
        assert_eq!(status, ProcessGroupStatus::Running);
        assert!(
            evidence
                .unwrap()
                .primary
                .describe()
                .contains("cgroup: present")
        );
        let report = evidence.unwrap().describe_at_root(&record, tmp.path());
        let executable = fs::read_link("/proc/self/exe").unwrap();
        let command = executable.file_name().unwrap().to_string_lossy();
        assert!(report.contains(&format!("pid {pid},")), "{report}");
        assert!(report.contains(&format!("command {command}")), "{report}");
        assert!(report.contains(scope), "{report}");

        let mut captured = ProcessCommand::new("/bin/sleep").arg("10").spawn().unwrap();
        let captured_pid = captured.id() as libc::pid_t;
        let start_time = read_linux_process_identity(captured_pid)
            .unwrap()
            .unwrap()
            .start_time;
        identity.control_group_members.push(TmuxProcessIdentity {
            pid: captured_pid,
            start_time,
        });
        fs::write(group_dir.join("cgroup.procs"), format!("{captured_pid}\n")).unwrap();
        let other_scope = "/tmux-spawn-00000000-0000-4000-8000-000000000002.scope";
        let other_dir = tmp.path().join(other_scope.trim_start_matches('/'));
        fs::create_dir(&other_dir).unwrap();
        fs::write(other_dir.join("cgroup.procs"), "").unwrap();
        let other_metadata = fs::metadata(&other_dir).unwrap();
        let mut other_identity = identity.clone();
        other_identity.process_group_id = Some(2000000000);
        other_identity.control_group = Some(TmuxControlGroupIdentity {
            path: other_scope.into(),
            device: other_metadata.dev(),
            inode: other_metadata.ino(),
            boot_id: None,
        });
        persist_tmux_runtime_identities(&mut record, &identity, &[other_identity]).unwrap();

        let (status, evidence) = cgroup(&identity, &group, tmp.path());
        let report = evidence.unwrap().describe_at_root(&record, tmp.path());
        let _ = captured.kill();
        captured.wait().unwrap();
        assert_eq!(status, ProcessGroupStatus::Running);
        assert!(report.contains("identity: present"), "{report}");
        assert!(report.contains(&format!("pid {captured_pid},")), "{report}");
        assert!(report.contains(&format!("pid {pid},")), "{report}");
        assert!(report.contains(scope), "{report}");
        assert!(!report.contains(other_scope), "{report}");

        fs::write(group_dir.join("cgroup.procs"), "").unwrap();
        fs::write(subgroup.join("cgroup.procs"), "").unwrap();
        // Empty visible membership alone cannot clear a populated scope.
        assert_eq!(
            cgroup(&identity, &group, tmp.path()).0,
            ProcessGroupStatus::Running
        );
        let refusal = cgroup(&identity, &group, tmp.path()).1.unwrap();
        assert!(
            refusal
                .describe_at_root(&record, tmp.path())
                .contains("no live member")
        );

        fs::write(group_dir.join("cgroup.events"), "populated 0\n").unwrap();
        assert_eq!(
            cgroup(&identity, &group, tmp.path()).0,
            ProcessGroupStatus::Stopped
        );
    }
}

#[cfg(test)]
#[test]
fn resume_refusal_for_a_populated_boundary_explains_guarded_recovery() {
    let record = crate::codex_account::record_with_binding_value(json!(null));
    let observation = Observation::new("cgroup", "present", None, None);
    let error = session_termination_error(
        &record,
        SessionTerminationFailure::ObservedProcessRunning(observation),
        SessionTerminationOperation::Resume,
    )
    .into_inner();

    assert_eq!(error.code, "session-termination-failed");
    assert!(
        error
            .hint
            .as_deref()
            .is_some_and(|hint| { hint.contains("owner") && hint.contains("resume") }),
        "expected owner-verified recovery before retrying resume, got {error:?}"
    );
}
