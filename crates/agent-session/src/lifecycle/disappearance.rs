//! A tmux inventory covers one server. Check the recorded pane independently
//! before inferring a disappearance or correcting an earlier inference.
use super::*;
use crate::{ProcessGroupStatus, RuntimeInfo, TmuxRuntimeIdentity};
use ProcessGroupStatus::{Running, Stopped, Unknown};

pub(super) fn marker(context: &CliContext, target: &SessionRecord) -> PathBuf {
    context
        .state_dir
        .join("lifecycle")
        .join(&target.id)
        .join("exit-observed.json")
}

pub(super) fn marked(path: &Path, runtime: &RuntimeInfo) -> bool {
    let Ok(file) = open(path, false) else {
        return false;
    };
    serde_json::from_reader::<_, Value>(std::io::BufReader::new(file.take(RECORD_BYTES as u64)))
        .ok()
        == Some(json!([runtime.launch_id, runtime.generation]))
}

pub(super) fn pane_status(
    _target: &SessionRecord,
    identity: &TmuxRuntimeIdentity,
) -> ProcessGroupStatus {
    #[cfg(target_os = "linux")]
    {
        use crate::LinuxPidNamespaceRelation;
        match crate::linux_runtime_pid_namespace_relation(identity) {
            LinuxPidNamespaceRelation::PriorBoot => return Stopped,
            LinuxPidNamespaceRelation::Unverified if identity.pid_namespace.is_some() => {
                return Unknown;
            }
            _ => {}
        }
        if let Ok(Some(start)) = identity.resolved_pane_start_time() {
            return match crate::read_linux_process_identity(identity.pane_pid) {
                Ok(Some(pane)) if !pane.zombie && pane.start_time == start => Running,
                Ok(_) => Stopped,
                Err(_) => Unknown,
            };
        }
    }
    #[cfg(not(target_os = "linux"))]
    if crate::runtime_is_from_prior_boot(identity) {
        return Stopped;
    }
    // A numeric group alone cannot prove that the original launch is alive.
    let Some(group) = identity.process_group_id else {
        return Unknown;
    };
    if crate::process_group_status(group) == Stopped {
        return Stopped;
    }
    #[cfg(target_os = "macos")]
    {
        // macOS can hide the held shell's environment. A saved kernel start
        // time identifies the pane even when its launch markers are hidden.
        if let Some(start) = identity.pane_start_time {
            return match crate::coordination::process_start(identity.pane_pid as u32) {
                Some(current) if current == start => Running,
                Some(_) => Stopped,
                None => Unknown,
            };
        }
        if crate::delete_recovery::macos_pane_matches(_target, identity.pane_pid) {
            return Running;
        }
    }
    Unknown
}
