use super::super::boundary::observe;
use super::*;
use pretty_assertions::assert_eq;

fn scope(root: &Path, record: &SessionRecord, populated: u8, pids: &str) -> TmuxRuntimeIdentity {
    let name = format!("tmux-spawn-{}.scope", uuid::Uuid::new_v4());
    let dir = root.join(&name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("cgroup.procs"), pids).unwrap();
    fs::write(
        dir.join("cgroup.events"),
        format!("populated {populated}\n"),
    )
    .unwrap();
    let meta = fs::metadata(dir).unwrap();
    serde_json::from_value(json!({
        "session_id": "$1", "pane_id": "%1", "pane_pid": 456, "process_group_id": 456,
        "launch_id": record.runtime.as_ref().map(|runtime| &runtime.launch_id),
        "control_group": {"path": format!("/{name}"), "device": meta.dev(), "inode": meta.ino()}
    }))
    .unwrap()
}

fn denied(proc_root: &Path, paths: &[(i32, &str)]) -> ProcessScan {
    for (pid, path) in paths {
        let dir = proc_root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cgroup"), format!("0::{path}\n")).unwrap();
    }
    #[cfg(target_os = "linux")]
    {
        scan_linux_processes(
            "fixture",
            "launch",
            proc_root,
            None,
            |_| Err(io::ErrorKind::PermissionDenied.into()),
            |pid| {
                Ok(Some(LinuxProcessIdentity {
                    pid,
                    session_id: pid,
                    process_group_id: pid,
                    start_time: 10,
                    zombie: false,
                }))
            },
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut scan = ProcessScan::default();
        for &(pid, _) in paths {
            scan.read_failed(pid, &io::ErrorKind::PermissionDenied.into(), Some(10));
        }
        scan
    }
}

#[test]
fn outside_only_qualifies_the_warning_only_after_a_full_scan_of_empty_scopes() {
    let (tmp, context, mut record) = session_fixture();
    let root = tmp.path();
    let proc_root = root.join("proc");
    let identity = scope(root, &record, 0, "");
    let sibling = format!("{}-other", identity.control_group.as_ref().unwrap().path);
    persist_tmux_runtime_identity(&mut record, &identity).unwrap();
    let collect = || {
        observe(
            denied(&proc_root, &[(42, &sibling), (41, "/other")]),
            &record,
            root,
            &proc_root,
            |_| Some(10),
        )
    };
    let mut interrupted = collect();
    interrupted.incomplete("entry-limit-reached");
    let inventory = interrupted.inventory();
    assert_eq!(inventory.skipped_processes.len(), 2);
    assert!(inventory_warning(&inventory).contains("additional processes may remain"));
    let result = finish_session_delete_with_scan(
        &context,
        record.clone(),
        session_dir(&context, &record.id),
        SessionRegistryFence::from_record(&record),
        board::CloseReason::Deleted,
        collect(),
    )
    .unwrap();
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(
        value["process_inventory"],
        json!({
            "complete": false, "inspected_processes": 0, "uninspected_processes": 2,
            "reasons": {"permission-denied": 2},
            "skipped_processes": [
                {"pid": 41, "reason": "permission-denied", "membership": "outside"},
                {"pid": 42, "reason": "permission-denied", "membership": "outside"}
            ],
            "boundary": {"populated": false, "member_pids": [], "members_complete": true,
                "populated_without_visible_members": false}
        })
    );
    let text = render_delete_text(&result);
    assert!(text.contains("process inventory incomplete (inspected: 0, uninspected: 2; permission-denied: 2); all uninspected processes are outside the session boundary"));
    assert!(!text.contains("additional processes may remain"));
    assert!(result.deleted && result.killed);
}

#[test]
fn prior_descendant_members_survive_partial_walk_and_do_not_change_refusal() {
    let (tmp, context, mut record) = session_fixture();
    let root = tmp.path();
    let proc_root = root.join("proc");
    let current = scope(root, &record, 1, "");
    let prior = scope(root, &record, 1, "82\n");
    let path = format!("{}/child", prior.control_group.as_ref().unwrap().path);
    let child = root.join(&path[1..]);
    fs::create_dir_all(child.join("unreadable")).unwrap();
    fs::write(child.join("cgroup.procs"), "82\n41\n").unwrap();
    persist_tmux_runtime_identities(&mut record, &current, &[prior]).unwrap();
    let scan = observe(
        denied(&proc_root, &[(41, &path), (42, "/other")]),
        &record,
        root,
        &proc_root,
        |_| Some(10),
    );
    let error = termination_error_with_scan(
        &record,
        SessionTerminationFailure::ProcessStillRunning,
        SessionTerminationOperation::Delete,
        scan,
    );
    let details = error.0.details.unwrap();
    let inventory = &details["process_inventory"];
    assert_eq!(inventory["skipped_processes"][0]["membership"], "inside");
    assert_eq!(
        inventory["boundary"],
        json!({"populated": true, "member_pids": [41, 82],
        "members_complete": false, "populated_without_visible_members": true})
    );
    assert_eq!(details["blocking_processes"], json!([]));
    assert!(
        error
            .0
            .hint
            .unwrap()
            .contains("additional processes may remain")
    );
    assert!(
        session_dir(&context, &record.id)
            .join("session.json")
            .exists()
    );
}

#[test]
fn populated_without_visible_members_is_reported_even_after_a_complete_marker_scan() {
    let (tmp, _, mut record) = session_fixture();
    let root = tmp.path();
    let current = scope(root, &record, 1, "");
    persist_tmux_runtime_identity(&mut record, &current).unwrap();
    let scan = observe(
        ProcessScan {
            complete: true,
            ..Default::default()
        },
        &record,
        root,
        root,
        |_| None,
    );
    let error = termination_error_with_scan(
        &record,
        SessionTerminationFailure::ProcessStillRunning,
        SessionTerminationOperation::Delete,
        scan,
    );
    let details = error.0.details.unwrap();
    assert_eq!(details["process_inventory"]["complete"], true);
    assert_eq!(
        details["process_inventory"]["boundary"],
        json!({"populated": true,
        "member_pids": [], "members_complete": false, "populated_without_visible_members": true})
    );
    assert!(error.0.hint.unwrap().contains("process_inventory.boundary"));
}

#[test]
fn missing_or_stale_evidence_never_clears_the_warning() {
    let (tmp, _, mut record) = session_fixture();
    let root = tmp.path();
    let proc_root = root.join("proc");
    let current = scope(root, &record, 0, "");
    let dir = root.join(&current.control_group.as_ref().unwrap().path[1..]);
    persist_tmux_runtime_identity(&mut record, &current).unwrap();
    let collect = |start| {
        observe(
            denied(&proc_root, &[(41, "/other")]),
            &record,
            root,
            &proc_root,
            |_| Some(start),
        )
        .inventory()
    };
    let missing = observe(
        denied(&proc_root, &[(41, "/../hidden")]),
        &record,
        root,
        &proc_root,
        |_| Some(10),
    )
    .inventory();
    assert_eq!(missing.skipped_processes[0].membership, "unknown");
    let reused = collect(11);
    assert_eq!(reused.skipped_processes[0].membership, "unknown");
    assert!(inventory_warning(&reused).contains("additional processes may remain"));
    fs::write(dir.join("cgroup.events"), "populated ?\n").unwrap();
    let malformed = collect(10);
    assert_eq!(malformed.boundary.populated, None);
    assert!(inventory_warning(&malformed).contains("additional processes may remain"));
    fs::rename(&dir, root.join("old")).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("cgroup.events"), "populated 0\n").unwrap();
    let replaced = collect(10);
    assert_eq!(replaced.boundary.populated, None);
    assert_eq!(replaced.skipped_processes[0].membership, "unknown");
}
