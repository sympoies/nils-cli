//! Narrow exemptions for shared per-user daemons that escaped the runtime.
use super::ProcessInventory;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct RetainedDaemon {
    pub(super) pid: libc::pid_t,
    pub(super) command: String,
    pub(super) reason: &'static str,
}

#[derive(Clone)]
pub(super) struct DaemonPaths {
    roots: Vec<std::path::PathBuf>,
    excluded: Vec<std::path::PathBuf>,
}

const COMMON_INSTALL_ROOTS: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/libexec",
    "/usr/local",
    "/opt/homebrew",
    "/opt/local",
    "/nix/store",
];

fn install_roots_for_os(target_os: &str) -> impl Iterator<Item = &'static str> {
    // Only Linux uses /home/linuxbrew/.linuxbrew; on macOS, /home is managed
    // by the automounter and must not be probed during session close.
    COMMON_INSTALL_ROOTS
        .iter()
        .copied()
        .chain((target_os == "linux").then_some("/home/linuxbrew/.linuxbrew"))
}

impl DaemonPaths {
    pub(super) fn for_session(cwd: &std::path::Path, state: &std::path::Path) -> Option<Self> {
        Self::for_session_for_os(cwd, state, std::env::consts::OS, |root| {
            std::fs::canonicalize(root).ok()
        })
    }

    fn for_session_for_os(
        cwd: &std::path::Path,
        state: &std::path::Path,
        target_os: &str,
        mut resolve_root: impl FnMut(&'static str) -> Option<std::path::PathBuf>,
    ) -> Option<Self> {
        let roots = install_roots_for_os(target_os)
            .filter_map(&mut resolve_root)
            .collect();
        let cwd = std::fs::canonicalize(cwd).ok()?;
        let worktree = cwd
            .ancestors()
            .find(|path| path.join(".git").exists())
            .unwrap_or(&cwd)
            .to_path_buf();
        let mut excluded = vec![
            worktree,
            std::fs::canonicalize(state).ok()?,
            std::fs::canonicalize(std::env::temp_dir()).ok()?,
        ];
        excluded.extend(
            ["/tmp", "/var/tmp"]
                .iter()
                .filter_map(|path| std::fs::canonicalize(path).ok()),
        );
        Some(Self { roots, excluded })
    }

    fn allows(&self, path: &std::path::Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
            && !self.excluded.iter().any(|root| path.starts_with(root))
    }

    #[cfg(test)]
    pub(super) fn fixture(root: &std::path::Path) -> Self {
        Self {
            roots: vec![std::fs::canonicalize(root).unwrap()],
            excluded: Vec::new(),
        }
    }
}

pub(super) fn gnupg_executable(
    path: &std::path::Path,
    policy: Option<&DaemonPaths>,
) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let path = std::fs::canonicalize(path).ok()?;
    let name = path.file_name()?.to_str()?;
    (is_gnupg(name) && policy?.allows(&path)).then(|| name.to_owned())
}

#[cfg(target_os = "linux")]
pub(super) fn linux_shared_daemon(
    process: &std::path::Path,
    environment: &[u8],
    policy: Option<&DaemonPaths>,
) -> Option<String> {
    // Use the executable, never the mutable/truncated comm field. Keep this
    // allowlist deliberately small: a new daemon needs its own server contract.
    let executable = std::fs::read_link(process.join("exe")).ok()?;
    let name = executable.file_name()?.to_str()?;
    if name == "codex" {
        return super::codex_daemons::classify(process).map(str::to_owned);
    }
    let stat = std::fs::read_to_string(process.join("stat")).ok()?;
    let (_, fields) = stat.rsplit_once(") ")?;
    let parent = fields.split_whitespace().nth(1)?;
    if parent != "1" {
        return None;
    }
    if is_gnupg(name) {
        return gnupg_executable(&process.join("exe"), policy);
    }
    if !sccache_server(&executable, environment) {
        return None;
    }
    // The detached server re-execs without arguments. A compiler wrapper or
    // --start-server client is still ordinary session work, even if orphaned.
    let arguments = std::fs::read(process.join("cmdline")).ok()?;
    let mut arguments = arguments.split(|byte| *byte == 0);
    if arguments.next()?.is_empty() || arguments.any(|argument| !argument.is_empty()) {
        return None;
    }
    Some("sccache".to_string())
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
pub(super) fn sccache_server(executable: &std::path::Path, environment: &[u8]) -> bool {
    // The sccache client sets this only in the child it starts in server mode.
    executable.is_absolute()
        && executable.file_name() == Some(std::ffi::OsStr::new("sccache"))
        && environment
            .split(|byte| *byte == 0)
            .any(|entry| entry == b"SCCACHE_START_SERVER=1")
}

pub(super) fn is_gnupg(name: &str) -> bool {
    matches!(name, "gpg-agent" | "dirmngr" | "keyboxd")
}

pub(super) fn render_retained(inventory: &ProcessInventory) -> String {
    inventory
        .retained_shared_daemons
        .iter()
        .map(|daemon| format!("{}: {} {}\n", daemon.reason, daemon.pid, daemon.command))
        .collect()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn renamed_copy_outside_package_location_is_not_exempt() {
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("package");
        std::fs::create_dir(&package).unwrap();
        let renamed = temp.path().join("dirmngr");
        std::fs::write(&renamed, b"fixture").unwrap();
        let link = package.join("dirmngr");
        std::os::unix::fs::symlink(&renamed, &link).unwrap();
        let policy = DaemonPaths::fixture(&package);
        assert!(gnupg_executable(&renamed, Some(&policy)).is_none());
        assert!(gnupg_executable(&link, Some(&policy)).is_none());
        let copy = package.join("keyboxd");
        std::fs::write(&copy, b"fixture").unwrap();
        let mut policy = policy;
        policy
            .excluded
            .push(std::fs::canonicalize(&package).unwrap());
        assert!(gnupg_executable(&copy, Some(&policy)).is_none());
    }

    #[test]
    fn relative_executable_does_not_grant_an_exemption() {
        let temp = tempfile::Builder::new().tempdir_in(".").unwrap();
        let executable = temp.path().join("dirmngr");
        std::fs::write(&executable, b"fixture").unwrap();
        let policy = DaemonPaths::fixture(temp.path());
        let cwd = std::env::current_dir().unwrap();
        let relative = executable.strip_prefix(cwd).unwrap();
        assert!(gnupg_executable(relative, Some(&policy)).is_none());
    }

    #[test]
    fn session_directories_exclude_daemon_copies() {
        let fixture = tempfile::Builder::new().tempdir_in(".").unwrap();
        let worktree = fixture.path().join("worktree");
        let cwd = worktree.join("nested");
        let state = fixture.path().join("state");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir(worktree.join(".git")).unwrap();
        std::fs::create_dir(&state).unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let mut policy = DaemonPaths::for_session(&cwd, &state).unwrap();
        let locations = [&worktree, &state, temporary.path()];
        policy.roots = locations
            .iter()
            .map(|path| std::fs::canonicalize(path).unwrap())
            .collect();
        let mut without_exclusions = policy.clone();
        without_exclusions.excluded.clear();
        for location in locations {
            let executable = location.join("dirmngr");
            std::fs::write(&executable, b"fixture").unwrap();
            let executable = std::fs::canonicalize(executable).unwrap();
            assert!(gnupg_executable(&executable, Some(&without_exclusions)).is_some());
            let uid = unsafe { libc::geteuid() };
            let listing = format!("41000 {uid} S 1 daemon\n");
            let scan = super::super::scan_macos_processes(
                "session",
                "runtime",
                listing.as_bytes(),
                Some(&policy),
                |_| {
                    let mut bytes = 1i32.to_ne_bytes().to_vec();
                    bytes.extend_from_slice(executable.as_os_str().as_encoded_bytes());
                    bytes.extend_from_slice(
                        b"\0daemon\0AGENT_SESSION_ID=session\0AGENT_SESSION_RUNTIME_ID=runtime\0",
                    );
                    Ok(bytes)
                },
            );
            assert_eq!(scan.processes.len(), 1);
            assert!(scan.shared_daemons.is_empty());
        }
    }

    #[test]
    fn missing_daemon_inspection_data_never_grants_an_exemption() {
        let temp = tempfile::tempdir().unwrap();
        let process = temp.path();
        std::os::unix::fs::symlink("/opt/bin/sccache", process.join("exe")).unwrap();
        std::fs::write(process.join("stat"), "123 (sccache) S 1 0 0").unwrap();
        std::fs::write(process.join("cmdline"), b"sccache\0").unwrap();
        let environment = b"SCCACHE_START_SERVER=1\0";
        assert!(linux_shared_daemon(process, environment, None).is_some());
        for file in ["exe", "stat", "cmdline"] {
            let original = process.join(file);
            let hidden = process.join(format!("{file}.hidden"));
            std::fs::rename(&original, &hidden).unwrap();
            assert!(linux_shared_daemon(process, environment, None).is_none());
            std::fs::rename(&hidden, &original).unwrap();
        }
    }
}

#[cfg(test)]
mod platform_root_tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn macos_for_session_does_not_probe_below_home() {
        let fixture = tempfile::tempdir().unwrap();
        let cwd = fixture.path().join("cwd");
        let state = fixture.path().join("state");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::create_dir(&state).unwrap();

        let mut probed = Vec::new();
        DaemonPaths::for_session_for_os(&cwd, &state, "macos", |root| {
            probed.push(root);
            None
        })
        .unwrap();

        let home_roots: Vec<&str> = probed
            .iter()
            .copied()
            .filter(|root| std::path::Path::new(root).starts_with("/home"))
            .collect();
        assert_eq!(home_roots, Vec::<&str>::new());
    }

    #[test]
    fn linux_for_session_includes_linuxbrew_root() {
        let fixture = tempfile::tempdir().unwrap();
        let cwd = fixture.path().join("cwd");
        let state = fixture.path().join("state");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::create_dir(&state).unwrap();

        let mut probed = Vec::new();
        DaemonPaths::for_session_for_os(&cwd, &state, "linux", |root| {
            probed.push(root);
            None
        })
        .unwrap();

        assert!(probed.contains(&"/home/linuxbrew/.linuxbrew"));
    }
}
