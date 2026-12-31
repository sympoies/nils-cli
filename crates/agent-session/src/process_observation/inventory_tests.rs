use super::*;
use pretty_assertions::assert_eq;

fn scope(root: &Path) -> TmuxControlGroupIdentity {
    let path = root.join("tmux-spawn-00000000-0000-4000-8000-000000000001.scope");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("cgroup.events"), "populated 1\n").unwrap();
    let meta = fs::metadata(&path).unwrap();
    TmuxControlGroupIdentity {
        path: format!("/{}", path.file_name().unwrap().to_str().unwrap()),
        device: meta.dev(),
        inode: meta.ino(),
        boot_id: Some(linux_boot_id().unwrap()),
    }
}

#[test]
fn unreadable_membership_is_reported_as_incomplete() {
    let root = tempfile::tempdir().unwrap();
    let group = scope(root.path());
    let mut record = crate::codex_account::record_with_binding_value(json!(null));
    let identity = serde_json::from_value(json!({
        "launch_id": record.runtime.as_ref().unwrap().launch_id,
        "session_id": "$1", "pane_id": "%1", "pane_pid": 2000000000,
        "control_group": group,
    }))
    .unwrap();
    persist_tmux_runtime_identity(&mut record, &identity).unwrap();
    let report = describe_cgroups(&record, root.path(), None);
    assert!(report.contains("incomplete"));
}

fn directory(root: &Path, group: &TmuxControlGroupIdentity) -> PathBuf {
    root.join(group.path.trim_start_matches('/'))
}

#[test]
fn invisible_or_invalid_pids_cannot_prove_clearance() {
    let root = tempfile::tempdir().unwrap();
    let group = scope(root.path());
    let dir = directory(root.path(), &group);
    let pid = std::process::id();
    for content in ["", "0\n", "-1\n", "invalid\n", "2147483647\n"] {
        fs::write(dir.join("cgroup.procs"), content).unwrap();
        let scan = inventory::scan(&group, root.path());
        assert!(!scan.complete);
        assert!(scan.members.is_empty());
    }
    fs::write(dir.join("cgroup.procs"), format!("{pid}\n2147483647\n")).unwrap();
    let scan = inventory::scan(&group, root.path());
    assert!(!scan.complete);
    assert_eq!(scan.members.len(), 1);
    assert_eq!(scan.members[0].pid, pid as i32);
    fs::write(dir.join("cgroup.procs"), "").unwrap();
    fs::write(dir.join("cgroup.events"), "unreadable\n").unwrap();
    assert!(!inventory::scan(&group, root.path()).complete);
    fs::write(dir.join("cgroup.events"), "populated 0\n").unwrap();
    let scan = inventory::scan(&group, root.path());
    assert!(scan.complete);
    assert!(scan.members.is_empty());
}

#[test]
fn wrong_boot_or_replaced_scope_cannot_name_members() {
    let root = tempfile::tempdir().unwrap();
    let mut group = scope(root.path());
    let dir = directory(root.path(), &group);
    fs::write(dir.join("cgroup.procs"), std::process::id().to_string()).unwrap();
    group.boot_id = Some("different-boot".into());
    let scan = inventory::scan(&group, root.path());
    assert!(!scan.complete);
    assert!(scan.members.is_empty());
    group.boot_id = Some(linux_boot_id().unwrap());
    fs::rename(&dir, root.path().join("old")).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("cgroup.events"), "populated 1\n").unwrap();
    fs::write(dir.join("cgroup.procs"), std::process::id().to_string()).unwrap();
    let scan = inventory::scan(&group, root.path());
    assert!(!scan.complete);
    assert!(scan.members.is_empty());
}

struct Helper(std::process::Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn classify_nested_members_by_verified_pane_session_and_redact_launch_data() {
    use std::os::unix::process::CommandExt;

    let root = tempfile::tempdir().unwrap();
    let group = scope(root.path());
    let dir = directory(root.path(), &group);
    let pane = read_linux_process_identity(std::process::id() as i32)
        .unwrap()
        .unwrap();
    let attached = Helper(
        ProcessCommand::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap(),
    );
    let bin = root
        .path()
        .join("Cellar/private-package/private-version/bin");
    fs::create_dir_all(&bin).unwrap();
    let executable = bin.join("codex");
    fs::copy("/bin/sh", &executable).unwrap();
    let mut command = ProcessCommand::new(executable);
    command
        .arg0("private-argument")
        .args(["-c", "read line"])
        .stdin(std::process::Stdio::piped())
        .env("MARKER", "private-environment");
    // SAFETY: setsid is async-signal-safe and only affects the new child.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let detached = Helper(command.spawn().unwrap());
    let helper = detached.0.id() as i32;
    let peer = attached.0.id() as i32;
    fs::create_dir(dir.join("nested")).unwrap();
    fs::write(dir.join("nested/cgroup.procs"), format!("{helper}\n")).unwrap();
    fs::write(
        dir.join("cgroup.procs"),
        format!("{peer}\n{}\n{peer}\n", pane.pid),
    )
    .unwrap();
    let mut identity: TmuxRuntimeIdentity = serde_json::from_value(json!({
        "session_id": "$1", "pane_id": "%1", "pane_pid": pane.pid,
        "pane_start_time": pane.start_time, "process_session_id": pane.session_id,
        "control_group": group,
    }))
    .unwrap();
    let scan = inventory::scan(&group, root.path());
    assert!(scan.complete);
    let mut expected = vec![pane.pid, peer, helper];
    expected.sort_unstable();
    assert_eq!(
        scan.members.iter().map(|m| m.pid).collect::<Vec<_>>(),
        expected
    );
    let session = scan.pane_session(&identity).unwrap();
    let blockers: Vec<_> = scan
        .members
        .iter()
        .filter(|m| m.detached_from(session))
        .collect();
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].pid, helper);
    assert_eq!(blockers[0].command, "codex");
    let mut record = crate::codex_account::record_with_binding_value(json!(null));
    identity.launch_id = record.runtime.as_ref().map(|r| r.launch_id.clone());
    persist_tmux_runtime_identity(&mut record, &identity).unwrap();
    let report = describe_cgroups(&record, root.path(), None);
    assert!(report.contains(&format!("pid {helper}, command codex")));
    assert!(!report.contains("private-"));
    assert!(inventory::process(pane.pid, pane.start_time + 1).is_none());
    identity.pane_start_time = Some(pane.start_time + 1);
    assert!(scan.pane_session(&identity).is_none());
    identity.pane_start_time = Some(pane.start_time);
    identity.process_session_id = Some(pane.session_id + 1);
    assert!(scan.pane_session(&identity).is_none());
}

fn attached_report(name: &str) -> String {
    let root = tempfile::tempdir().unwrap();
    let group = scope(root.path());
    let parent = root.path().join("parent-marker");
    fs::create_dir(&parent).unwrap();
    let executable = parent.join(name);
    fs::copy("/bin/sh", &executable).unwrap();
    let child = Helper(
        ProcessCommand::new(executable)
            .args(["-c", "read line"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let pane = read_linux_process_identity(std::process::id() as i32)
        .unwrap()
        .unwrap();
    fs::write(
        directory(root.path(), &group).join("cgroup.procs"),
        format!("{}\n{}\n", pane.pid, child.0.id()),
    )
    .unwrap();
    let mut record = crate::codex_account::record_with_binding_value(json!(null));
    let identity = serde_json::from_value(json!({
        "launch_id": record.runtime.as_ref().unwrap().launch_id,
        "session_id": "$1", "pane_id": "%1", "pane_pid": pane.pid,
        "pane_start_time": pane.start_time, "process_session_id": pane.session_id,
        "control_group": group,
    }))
    .unwrap();
    persist_tmux_runtime_identity(&mut record, &identity).unwrap();
    describe_cgroups(&record, root.path(), None)
}

#[test]
fn empty_executable_leaf_never_discloses_its_parent() {
    for name in ["   ", " (deleted)"] {
        let report = attached_report(name);
        assert!(!report.contains("parent-marker"));
        assert!(report.contains("unknown command"));
    }
}

#[test]
fn attached_names_cannot_impersonate_detached_labels_or_extra_members() {
    for name in [
        "worker (detached)",
        "worker; pid 42, command other",
        "worker\"; pid 42",
    ] {
        let report = attached_report(name);
        assert!(report.contains(&format!("command {name:?}")));
    }
}

fn pane_fixture(
    root: &Path,
) -> (
    TmuxControlGroupIdentity,
    TmuxRuntimeIdentity,
    LinuxProcessIdentity,
) {
    let group = scope(root);
    let pane = read_linux_process_identity(std::process::id() as i32)
        .unwrap()
        .unwrap();
    fs::write(
        directory(root, &group).join("cgroup.procs"),
        pane.pid.to_string(),
    )
    .unwrap();
    let identity = serde_json::from_value(json!({
        "session_id": "$1", "pane_id": "%1", "pane_pid": pane.pid,
        "pane_start_time": pane.start_time, "process_session_id": pane.session_id,
        "control_group": group,
    }))
    .unwrap();
    (group, identity, pane)
}

#[test]
fn a_different_procfs_pid_view_cannot_name_or_classify_members() {
    let root = tempfile::tempdir().unwrap();
    let (group, identity, pane) = pane_fixture(root.path());
    let status = format!("NStgid:\t{}\n", pane.pid);
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let matching = inventory::scan_with_caller(&group, root.path(), &stat, &status);
    assert!(matching.complete);
    assert_eq!(matching.pane_session(&identity), Some(pane.session_id));
    let mismatched = stat.replacen(&pane.pid.to_string(), &(pane.pid + 1).to_string(), 1);
    for text in [mismatched.as_str(), "malformed"] {
        let scan = inventory::scan_with_caller(&group, root.path(), text, &status);
        assert!(!scan.complete);
        assert!(scan.members.is_empty());
        assert!(scan.pane_session(&identity).is_none());
    }
}

#[test]
fn matching_stat_alone_cannot_prove_a_single_pid_view() {
    let root = tempfile::tempdir().unwrap();
    let (group, identity, pane) = pane_fixture(root.path());
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let pid = pane.pid;
    for status in [
        String::new(),
        format!("NStgid:\t{pid}\t{pid}\n"),
        format!("NStgid:\t{pid}\nNStgid:\t{pid}\n"),
        format!("NStgid:\t{}\n", pid + 1),
        "NStgid:\tinvalid\n".into(),
    ] {
        let scan = inventory::scan_with_caller(&group, root.path(), &stat, &status);
        assert!(!scan.complete);
        assert!(scan.members.is_empty());
        assert!(scan.pane_session(&identity).is_none());
    }
}
