//! Read-only diagnostics. The stop verdict comes from the original probe.
use super::*;
use delete_recovery::command_name;

pub(super) fn describe(observation: Observation, record: &SessionRecord, root: &Path) -> String {
    let snapshot = observation.primary;
    #[cfg(target_os = "linux")]
    {
        let mut description = String::new();
        if snapshot.flags & 2 != 0
            && let Some(process) = linux_process(snapshot.pid, snapshot.start_time)
        {
            description.push_str(&format!("; {process}"));
        }
        if observation.cgroup.is_some() || snapshot.kind == kind_code("cgroup") {
            description.push_str(&describe_cgroups(record, root, observation.cgroup));
        }
        if snapshot.kind != kind_code("process group") {
            return description;
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (record, root);
    if snapshot.kind == kind_code("process group") {
        return describe_process_group(snapshot.pid);
    }
    String::new()
}

#[cfg(target_os = "linux")]
fn describe_cgroups(record: &SessionRecord, root: &Path, scope: Option<(u64, u64)>) -> String {
    let current = persisted_tmux_runtime_identity(record).ok().flatten();
    let prior = persisted_prior_tmux_runtime_identities(record).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let report: String = current
        .iter()
        .chain(&prior)
        .filter_map(|identity| identity.control_group.as_ref())
        .filter(|group| scope.is_none_or(|scope| scope == (group.device, group.inode)))
        .filter(|group| seen.insert((group.device, group.inode)))
        .map(|group| {
            let members = cgroup_members(group, root).unwrap_or_default();
            let description = if members.is_empty() {
                "no live member could be identified".into()
            } else {
                members.join("; ")
            };
            format!("; cgroup {:?}: {description}", group.path)
        })
        .collect();
    if report.is_empty() {
        "; no live member could be identified".into()
    } else {
        report
    }
}

#[cfg(target_os = "linux")]
fn cgroup_members(group: &TmuxControlGroupIdentity, root: &Path) -> Option<Vec<String>> {
    use delete_recovery::codex_daemons::{proven_pid, scope_pids};

    if let Some(boot_id) = &group.boot_id
        && linux_boot_id().ok().as_ref() != Some(boot_id)
    {
        return None;
    }
    let path = linux_control_group_full_path_at_root(Path::new(&group.path), root).ok()?;
    let matches_group = || {
        fs::metadata(&path).is_ok_and(|meta| {
            meta.is_dir() && meta.dev() == group.device && meta.ino() == group.inode
        })
    };
    if !matches_group() {
        return None;
    }
    let members = scope_pids(&path).ok()?;
    let processes = members
        .iter()
        .filter_map(|&pid| {
            let process = read_linux_process_identity(pid).ok()??;
            if proven_pid(pid, Some(process.start_time)) {
                return None;
            }
            linux_process(pid, process.start_time)
        })
        .collect();
    // Do not report PIDs from a replaced cgroup or a changing membership scan.
    (scope_pids(&path).ok()? == members && matches_group()).then_some(processes)
}

#[cfg(target_os = "linux")]
fn linux_process(pid: libc::pid_t, start_time: u64) -> Option<String> {
    let before = read_linux_process_identity(pid).ok()??;
    if before.zombie || before.start_time != start_time {
        return None;
    }
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let executable = fs::read_link(proc.join("exe")).ok();
    let command = executable
        .as_deref()
        .map(|path| command_name(path.to_string_lossy().trim_end_matches(" (deleted)")))
        .or_else(|| {
            fs::read_to_string(proc.join("comm"))
                .ok()
                .map(|name| command_name(&name))
        })
        .unwrap_or_else(|| "unknown command".into());
    let after = read_linux_process_identity(pid).ok()??;
    if after.zombie || before.start_time != after.start_time {
        return None;
    }
    let keg = executable
        .as_deref()
        .and_then(keg_suffix)
        .unwrap_or_default();
    Some(format!(
        "pid {pid}, start time {}, command {command}{keg}",
        after.start_time
    ))
}

fn describe_process_group(group: libc::pid_t) -> String {
    let mut command = ProcessCommand::new("/bin/ps");
    command.args(["-axo", "pid=,pgid=,stat="]);
    let mut found = String::new();
    if let Ok(output) =
        run_output_with_timeout_and_strict_cap(command, Duration::from_secs(1), 1024 * 1024)
        && output.status.success()
    {
        let listing = String::from_utf8_lossy(&output.stdout);
        for line in listing.lines() {
            let mut fields = line.split_whitespace();
            let (Some(pid), Some(pgid), Some(status)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let Ok(pid) = pid.parse::<libc::pid_t>() else {
                continue;
            };
            if pgid.parse() != Ok(group) || status.starts_with('Z') {
                continue;
            }
            if let Some(process) = describe_group_member(pid, group) {
                found.push_str(&format!("; {process}"));
            }
        }
    }
    if found.is_empty() {
        found.push_str("; no live member could be identified");
    }
    found
}

#[cfg(target_os = "linux")]
fn describe_group_member(pid: libc::pid_t, group: libc::pid_t) -> Option<String> {
    let process = read_linux_process_identity(pid).ok()??;
    if process.process_group_id != group {
        return None;
    }
    linux_process(pid, process.start_time)
}

#[cfg(target_os = "macos")]
fn describe_group_member(pid: libc::pid_t, group: libc::pid_t) -> Option<String> {
    use delete_recovery::{macos_codex_daemons::executable_path, macos_orphans::process_info};

    let identity = || {
        let info = process_info(pid).ok()??;
        (info.pbi_pid == pid as u32 && info.pbi_pgid == group as u32)
            .then_some((info.pbi_start_tvsec, info.pbi_start_tvusec))
    };
    let before = identity()?;
    let executable = executable_path(pid);
    if identity()? != before {
        return None;
    }
    let Some(executable) = executable else {
        return Some(format!("pid {pid}, unknown command"));
    };
    let command = command_name(&executable.to_string_lossy());
    let keg = keg_suffix(&executable).unwrap_or_default();
    Some(format!("pid {pid}, command {command}{keg}"))
}

fn keg_suffix(path: &Path) -> Option<String> {
    let mut parts = path.iter().skip_while(|part| *part != "Cellar");
    parts.next()?;
    let formula = command_name(parts.next()?.to_str()?);
    let version = command_name(parts.next()?.to_str()?);
    parts.next()?;
    Some(format!(", keg {formula}/{version}"))
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn macos_survivor_uses_the_executable_and_ignores_launch_text() {
    use std::os::unix::process::CommandExt;

    let tmp = tempfile::TempDir::new().unwrap();
    let bin = tmp.path().join("Cellar/scope-helper/1.2.3/bin");
    fs::create_dir_all(&bin).unwrap();
    let executable = bin.join("helper");
    // macOS can end a copy of a system binary at launch, also when it is signed
    // again, so the helper is compiled here.
    let source = tmp.path().join("helper.c");
    fs::write(
        &source,
        "#include <unistd.h>\nint main(void) { sleep(10); return 0; }\n",
    )
    .unwrap();
    let compiled = ProcessCommand::new("/usr/bin/cc")
        .arg(&source)
        .arg("-o")
        .arg(&executable)
        .status()
        .unwrap();
    assert!(compiled.success(), "cc failed: {compiled}");
    let mut child = ProcessCommand::new(&executable)
        .arg0("private-launch-label")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = child.id() as libc::pid_t;
    let description = describe_process_group(pid);
    let ended = child.try_wait().unwrap();
    let _ = child.kill();
    child.wait().unwrap();

    assert!(
        ended.is_none(),
        "the helper ended early: {ended:?}{description}"
    );
    assert!(
        !description.contains("private-launch-label"),
        "{description}"
    );
    assert!(
        description.contains(&format!(
            "pid {pid}, command helper, keg scope-helper/1.2.3"
        )),
        "{description}"
    );
}
