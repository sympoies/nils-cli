use super::{LinuxProcessIdentity, SessionTerminationFailure};
use std::path::PathBuf;
use std::{fs, io};

pub(super) fn read_linux_process_identity(
    pid: libc::pid_t,
) -> Result<Option<LinuxProcessIdentity>, SessionTerminationFailure> {
    identity_from_stat(pid, fs::read_to_string(format!("/proc/{pid}/stat")))
}

fn identity_from_stat(
    pid: libc::pid_t,
    stat: io::Result<String>,
) -> Result<Option<LinuxProcessIdentity>, SessionTerminationFailure> {
    let stat = match stat {
        Ok(stat) => stat,
        // procfs can open the stat inode before exit, then return ESRCH when
        // reading it after the task is reaped. Both errors prove absence.
        Err(err)
            if err.kind() == io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(_) => return Err(SessionTerminationFailure::VerificationFailed),
    };
    let fields: Vec<&str> = stat
        .rsplit_once(") ")
        .map(|(_, fields)| fields.split_whitespace().collect())
        .ok_or(SessionTerminationFailure::VerificationFailed)?;
    if fields.len() <= 19 {
        return Err(SessionTerminationFailure::VerificationFailed);
    }
    let process_group_id = fields[2]
        .parse()
        .map_err(|_| SessionTerminationFailure::VerificationFailed)?;
    let session_id = fields[3]
        .parse()
        .map_err(|_| SessionTerminationFailure::VerificationFailed)?;
    let start_time = fields[19]
        .parse()
        .map_err(|_| SessionTerminationFailure::VerificationFailed)?;
    Ok(Some(LinuxProcessIdentity {
        pid,
        process_group_id,
        session_id,
        start_time,
        zombie: fields[0] == "Z",
    }))
}

pub(super) fn linux_process_control_group_path(
    pid: libc::pid_t,
) -> Result<Option<PathBuf>, SessionTerminationFailure> {
    cgroup_path_from_text(fs::read_to_string(format!("/proc/{pid}/cgroup")))
}

fn cgroup_path_from_text(
    text: io::Result<String>,
) -> Result<Option<PathBuf>, SessionTerminationFailure> {
    let text = match text {
        Ok(text) => text,
        // procfs can open the cgroup inode before exit, then return ESRCH when
        // reading it after the task is reaped. Both errors prove absence.
        Err(err)
            if err.kind() == io::ErrorKind::NotFound || err.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(_) => return Err(SessionTerminationFailure::VerificationFailed),
    };
    let mut unified = text.lines().filter_map(|line| {
        let (hierarchy, rest) = line.split_once(':')?;
        let (controllers, path) = rest.split_once(':')?;
        (hierarchy == "0" && controllers.is_empty()).then_some(path)
    });
    let Some(path) = unified.next() else {
        return Ok(None);
    };
    if unified.next().is_some() {
        return Err(SessionTerminationFailure::VerificationFailed);
    }
    let path = PathBuf::from(path);
    if !path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(SessionTerminationFailure::VerificationFailed);
    }
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    #[test]
    fn reaped_process_stat_descriptor_is_absent_not_unverified() {
        let mut child = Command::new("sh")
            .args(["-c", "read line"])
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let mut stat = fs::File::open(format!("/proc/{pid}/stat")).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();

        let mut text = String::new();
        let read = stat.read_to_string(&mut text).map(|_| text);
        assert_eq!(read.as_ref().unwrap_err().raw_os_error(), Some(libc::ESRCH));
        assert!(identity_from_stat(pid, read).unwrap().is_none());
        assert!(read_linux_process_identity(pid).unwrap().is_none());
        assert!(identity_from_stat(pid, Err(io::ErrorKind::PermissionDenied.into())).is_err());
    }

    #[test]
    fn reaped_process_cgroup_descriptor_is_absent_not_unverified() {
        let mut child = Command::new("sh")
            .args(["-c", "read line"])
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let mut cgroup = fs::File::open(format!("/proc/{pid}/cgroup")).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();

        let mut text = String::new();
        let read = cgroup.read_to_string(&mut text).map(|_| text);
        assert_eq!(read.as_ref().unwrap_err().raw_os_error(), Some(libc::ESRCH));
        assert_eq!(cgroup_path_from_text(read), Ok(None));
        assert_eq!(linux_process_control_group_path(pid), Ok(None));
        assert_eq!(
            cgroup_path_from_text(Err(io::ErrorKind::PermissionDenied.into())),
            Err(SessionTerminationFailure::VerificationFailed)
        );
    }
}
