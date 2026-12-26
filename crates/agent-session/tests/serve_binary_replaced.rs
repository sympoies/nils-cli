//! A package-manager upgrade replaces or removes the installed `agent-session`
//! under a running `serve` (sympoies/nils-cli#1817). The daemon must notice,
//! drain, and exit with the documented restart code so its supervisor starts
//! the new binary, without touching the tmux sessions it already launched.

#[path = "common/serve_fixture.rs"]
mod serve_fixture;

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;

/// `EX_TEMPFAIL`: the documented "restart me on the new binary" exit code.
const BINARY_REPLACED_EXIT: i32 = 75;
const OPT_OUT_ENV: &str = "AGENT_SESSION_SERVE_EXIT_ON_BINARY_CHANGE";
const TMUX_SCOPE_ENV: &str = "AGENT_SESSION_TMUX_SCOPE";
/// The supported restart setup: sessions live in their own tmux scope.
const SCOPED: &[(&str, &str)] = &[(TMUX_SCOPE_ENV, "1")];

/// A versioned install prefix holding a private copy of the built binary, so
/// the test can replace or remove it without disturbing the Cargo artifact.
struct Install {
    prefix: PathBuf,
    version_dir: PathBuf,
    binary: PathBuf,
}

impl Install {
    fn new(prefix: &Path) -> Self {
        Self::release(prefix, "1.0.0")
    }

    fn release(prefix: &Path, version: &str) -> Self {
        let version_dir = prefix.join("Cellar/nils-cli").join(version);
        let bin = version_dir.join("bin");
        fs::create_dir_all(&bin).expect("install bin");
        let binary = bin.join("agent-session");
        copy_executable(&binary);
        Self {
            prefix: prefix.to_path_buf(),
            version_dir,
            binary,
        }
    }

    /// Points the package `bin/` link at this release by atomic rename.
    fn link(&self) -> PathBuf {
        let bin = self.prefix.join("bin");
        fs::create_dir_all(&bin).expect("link dir");
        let link = bin.join("agent-session");
        let staged = bin.join("agent-session.new");
        symlink(&self.binary, &staged).expect("staged link");
        fs::rename(&staged, &link).expect("point bin link");
        link
    }

    /// Atomic rename over the installed path, as package managers upgrade.
    fn replace(&self) {
        let staged = self.binary.with_extension("new");
        copy_executable(&staged);
        fs::rename(&staged, &self.binary).expect("replace installed binary");
    }

    /// The old versioned release disappears, as after a Homebrew cleanup.
    fn remove(&self) {
        fs::remove_dir_all(&self.version_dir).expect("remove installed release");
    }
}

fn copy_executable(to: &Path) {
    fs::copy(nils_test_support::bin::resolve("agent-session"), to).expect("copy agent-session");
    fs::set_permissions(to, fs::Permissions::from_mode(0o755)).expect("binary mode");
}

/// A tmux stand-in with no server that records every invocation, so the test
/// can prove the draining daemon never issued a destructive tmux command.
fn fake_tmux(root: &Path) -> (PathBuf, PathBuf) {
    let bin = root.join("tmux");
    let log = root.join("tmux.log");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nprintf '%s\\n' 'no server running on /tmp/tmux-test/default' >&2\nexit 1\n",
            log.display()
        ),
    )
    .expect("fake tmux");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("fake tmux mode");
    (bin, log)
}

fn unused_loopback_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("loopback port")
}

/// Spawns the private binary copy, retrying while Linux reports `ETXTBSY`.
/// Tests in this binary copy and exec concurrently, so a sibling thread's
/// spawn can briefly inherit the copy's write descriptor across its fork until
/// that child execs; the busy state clears on its own within that window.
fn spawn_retrying_text_busy(command: &mut Command) -> Child {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match command.spawn() {
            Ok(child) => return child,
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("spawn serve: {error}"),
        }
    }
}

/// Kills its serve on drop, so a failed assertion cannot orphan a daemon.
struct Serve {
    child: Child,
    addr: SocketAddr,
    stderr_path: PathBuf,
    tmux_log: PathBuf,
}

impl Serve {
    fn spawn(root: &Path, install: &Install, env: &[(&str, &str)]) -> Self {
        Self::spawn_as(root, &install.binary, env, |_| {})
    }

    /// Starts serve as `program`, exactly as a supervisor would name it.
    fn spawn_as(
        root: &Path,
        program: impl AsRef<OsStr>,
        env: &[(&str, &str)],
        configure: impl FnOnce(&mut Command),
    ) -> Self {
        let home = root.join("home");
        fs::create_dir_all(&home).expect("serve home");
        let (tmux, tmux_log) = fake_tmux(root);
        let addr = unused_loopback_addr();
        let stderr_path = root.join("serve.stderr");
        let mut command =
            serve_fixture::command(root, program, &root.join("state"), &tmux, |command| {
                command
                    .arg("--bind")
                    .arg(addr.to_string())
                    .envs(env.iter().copied())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::from(
                        fs::File::create(&stderr_path).expect("serve stderr"),
                    ));
                configure(command);
            });
        let child = spawn_retrying_text_busy(&mut command);
        let mut serve = Self {
            child,
            addr,
            stderr_path,
            tmux_log,
        };
        serve.wait_listening();
        serve
    }

    fn wait_listening(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while TcpStream::connect(self.addr).is_err() {
            if let Some(status) = self.child.try_wait().expect("poll serve") {
                panic!("serve exited before listening: {status}; {}", self.stderr());
            }
            assert!(
                Instant::now() < deadline,
                "serve did not listen: {}",
                self.stderr()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll serve") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    fn destructive_tmux_calls(&self) -> Vec<String> {
        fs::read_to_string(&self.tmux_log)
            .unwrap_or_default()
            .lines()
            .filter(|call| call.split_whitespace().any(|arg| arg.starts_with("kill-")))
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn assert_exits_for_restart(change: impl FnOnce(&Install)) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let install = Install::new(&tmp.path().join("prefix"));
    let serve = Serve::spawn(tmp.path(), &install, SCOPED);

    change(&install);

    assert_exited_for_restart(serve);
}

fn assert_exited_for_restart(mut serve: Serve) {
    let status = serve.wait_exit(Duration::from_secs(20));
    assert!(status.is_some(), "serve kept running: {}", serve.stderr());
    assert_eq!(
        status.and_then(|status| status.code()),
        Some(BINARY_REPLACED_EXIT),
        "{}",
        serve.stderr()
    );
    assert!(
        serve.stderr().contains("serve-binary-replaced"),
        "{}",
        serve.stderr()
    );
    assert_eq!(serve.destructive_tmux_calls(), Vec::<String>::new());
}

#[test]
fn serve_exits_for_restart_when_its_binary_is_replaced() {
    assert_exits_for_restart(Install::replace);
}

#[test]
fn serve_exits_for_restart_when_its_release_is_removed() {
    assert_exits_for_restart(Install::remove);
}

/// An upgrade that keeps the old release installed only repoints the `bin/`
/// link serve was started through (sympoies/nils-cli#5171).
fn assert_exits_after_its_start_link_moves(
    program: impl FnOnce(&Path) -> PathBuf,
    configure: impl FnOnce(&mut Command, &Path),
) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let prefix = tmp.path().join("prefix");
    let old = Install::new(&prefix);
    let link = old.link();
    let serve = Serve::spawn_as(tmp.path(), program(&link), SCOPED, |command| {
        configure(command, link.parent().expect("link dir"));
    });

    Install::release(&prefix, "1.0.1").link();

    assert!(old.binary.exists());
    assert_exited_for_restart(serve);
}

#[test]
fn serve_exits_when_the_absolute_link_it_was_started_by_moves() {
    assert_exits_after_its_start_link_moves(Path::to_path_buf, |_, _| {});
}

#[test]
fn serve_exits_when_the_relative_link_it_was_started_by_moves() {
    assert_exits_after_its_start_link_moves(
        |_| PathBuf::from("./agent-session"),
        |command, bin| {
            command.current_dir(bin);
        },
    );
}

#[test]
fn serve_exits_when_the_path_link_it_was_started_by_moves() {
    assert_exits_after_its_start_link_moves(
        |_| PathBuf::from("agent-session"),
        |command, bin| {
            let path = format!("{}:{}", bin.display(), serve_fixture::SYSTEM_PATH);
            command.env("PATH", path);
        },
    );
}

/// A start name that leads to another release says nothing about the running
/// file, so serve must keep watching that file itself.
#[test]
fn serve_watches_its_own_file_when_its_start_name_is_another_release() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let prefix = tmp.path().join("prefix");
    let running = Install::new(&prefix);
    let other_link = Install::release(&prefix, "1.0.1").link();
    let mut serve = Serve::spawn_as(tmp.path(), &running.binary, SCOPED, |command| {
        command.arg0(&other_link);
    });
    assert!(
        serve.wait_exit(Duration::from_secs(3)).is_none(),
        "serve exited: {}",
        serve.stderr()
    );

    running.replace();

    assert_exited_for_restart(serve);
}

#[test]
fn serve_bounds_the_drain_when_a_request_stays_open() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let install = Install::new(&tmp.path().join("prefix"));
    let mut serve = Serve::spawn(tmp.path(), &install, SCOPED);
    // Wait until the server is reading an unfinished request body before
    // replacing the binary. An incomplete header alone can still be queued
    // in the listener when graceful shutdown starts, so it does not prove an
    // in-flight request will hold the drain open.
    let mut held = TcpStream::connect(serve.addr).expect("held connection");
    held.set_read_timeout(Some(Duration::from_secs(15)))
        .expect("held response deadline");
    held.write_all(
        b"POST /sessions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n",
    )
    .expect("request headers");
    let mut interim = [0_u8; 25];
    held.read_exact(&mut interim).expect("server accepts body");
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    held.write_all(b"{").expect("partial request body");

    let replaced_at = Instant::now();
    install.replace();

    let status = serve
        .wait_exit(Duration::from_secs(30))
        .unwrap_or_else(|| panic!("serve kept running: {}", serve.stderr()));
    assert_eq!(
        status.code(),
        Some(BINARY_REPLACED_EXIT),
        "{}",
        serve.stderr()
    );
    assert!(
        serve.stderr().contains("drain deadline elapsed"),
        "{}",
        serve.stderr()
    );
    assert!(replaced_at.elapsed() >= Duration::from_secs(9));
    assert_eq!(serve.destructive_tmux_calls(), Vec::<String>::new());
}

fn assert_keeps_running_after_replacement(env: &[(&str, &str)]) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let install = Install::new(&tmp.path().join("prefix"));
    let mut serve = Serve::spawn(tmp.path(), &install, env);

    install.replace();

    assert!(
        serve.wait_exit(Duration::from_secs(4)).is_none(),
        "serve exited: {}",
        serve.stderr()
    );
    assert!(TcpStream::connect(serve.addr).is_ok());
}

#[test]
fn serve_keeps_running_after_replacement_when_opted_out() {
    assert_keeps_running_after_replacement(&[(TMUX_SCOPE_ENV, "1"), (OPT_OUT_ENV, "0")]);
}

/// Unscoped sessions share the service cgroup, so exiting would let the
/// supervisor's cleanup kill them; serve keeps running instead.
#[test]
fn serve_keeps_running_after_replacement_without_tmux_scope() {
    assert_keeps_running_after_replacement(&[]);
}
