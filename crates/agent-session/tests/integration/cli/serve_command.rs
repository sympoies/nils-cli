use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};

use super::fake_tmux;
use crate::serve_fixture;

pub(super) fn isolated_serve_command(
    fixture: &Path,
    daemon_root: &Path,
    state_dir: &Path,
    addr: SocketAddr,
) -> Command {
    let home = daemon_root.join("home");
    fs::create_dir_all(&home).expect("serve home");
    let (tmux, tmux_log) = fake_tmux(daemon_root);
    serve_fixture::command(
        fixture,
        nils_test_support::bin::resolve("agent-session"),
        state_dir,
        &tmux,
        |command| {
            command
                .args(["--bind", &addr.to_string()])
                .env("HOME", home)
                .env("AGENT_SESSION_FAKE_TMUX_LOG", tmux_log)
                .env("AGENT_SESSION_FAKE_TMUX_LIST_WINDOWS", "")
                .stdin(Stdio::null())
                .stdout(Stdio::null());
        },
    )
}

pub(super) fn usage_serve_command(root: &Path, addr: SocketAddr) -> Command {
    let command = isolated_serve_command(root, root, &root.join("state"), addr);
    // Usage uses provider helpers and needs no terminal sessions. A daemon
    // probe can still be running when the fixture stops the daemon.
    super::write_executable(&root.join("tmux"), "#!/bin/sh\nexit 0\n");
    command
}

pub(super) fn assert_direct_serve_roots(fixture: &Path, command: &Command) {
    let fixture = fixture.canonicalize().expect("resolve exact TempDir");
    let assert_inside = |key: &str, value: &Path| {
        let resolved = value
            .ancestors()
            .find(|path| path.symlink_metadata().is_ok())
            .and_then(|path| path.canonicalize().ok());
        assert!(
            resolved.is_some_and(|path| path.starts_with(&fixture)),
            "{key} must resolve inside the exact TempDir"
        );
    };
    let env = |key: &str| {
        command
            .get_envs()
            .find_map(|(name, value)| (name == key).then_some(value).flatten())
            .unwrap_or_else(|| panic!("missing fixture environment variable {key}"))
    };
    for key in [
        "HOME",
        "AGENT_HOME",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_CONFIG_DIRS",
        "XDG_DATA_HOME",
        "XDG_DATA_DIRS",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "AGENT_SESSION_STATE_DIR",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "AGENT_SESSION_CODEX_BIN",
        "AGENT_SESSION_CLAUDE_BIN",
        "AGENT_SESSION_TMUX_BIN",
        "AGENT_SESSION_FAKE_TMUX_LOG",
        "TMUX_TMPDIR",
    ] {
        assert_inside(key, Path::new(env(key)));
    }
    let socket = env("TMUX")
        .to_str()
        .and_then(|value| value.strip_suffix(",0,0"))
        .expect("fixture TMUX socket");
    assert_inside("TMUX socket", Path::new(socket));
}

// Wait for daemon descendants before the owning TempDir is removed.
pub(super) fn stop_serve_group(child: &mut std::process::Child) {
    if child.try_wait().expect("poll serve").is_none() {
        let group = -(child.id() as libc::pid_t);
        // SAFETY: this live child leads the process group created by ServeGuard.
        unsafe { libc::kill(group, libc::SIGKILL) };
        child.wait().expect("wait for serve");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            // SAFETY: signal zero checks whether the owned process group remains.
            if unsafe { libc::kill(group, 0) } != 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "serve descendants did not exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

/// A serve-fixture temp root that clears fake-tmux residue before it closes.
///
/// The fake-tmux logger and its `python3 -c` helpers write diagnostic logs,
/// flock files, and — on host interpreters that cache bytecode — cache entries
/// under the daemon roots. `TempDir`'s `Drop` discards the `remove_dir_all`
/// error, so a tree a host interpreter leaves in a state cleanup cannot empty
/// leaks silently into the tempdir probe (sympoies/nils-cli#4900). This wrapper
/// removes that residue once every daemon has stopped, then lets a scoped temp
/// dir close the tree and turn anything that remains into a test failure.
pub(super) struct ServeFixtureTempDir {
    inner: nils_test_support::tempdir::ScopedTempDir,
}

impl ServeFixtureTempDir {
    pub(super) fn new() -> Self {
        Self {
            inner: nils_test_support::tempdir::ScopedTempDir::new(),
        }
    }

    pub(super) fn path(&self) -> &Path {
        self.inner.path()
    }
}

impl Drop for ServeFixtureTempDir {
    fn drop(&mut self) {
        remove_serve_fixture_residue(self.inner.path());
        // The scoped temp dir's own Drop closes the tree next and reports any
        // leftover instead of discarding it.
    }
}

fn remove_serve_fixture_residue(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // The state-root alias symlink points back into the tree; never follow it.
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_serve_fixture_residue(&name) {
            let _ = if file_type.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
        } else if file_type.is_dir() {
            remove_serve_fixture_residue(&path);
        }
    }
}

fn is_serve_fixture_residue(name: &str) -> bool {
    name.starts_with("tmux.log")
        || name.starts_with(".pane-ready-")
        || name == "__pycache__"
        || name.ends_with(".pyc")
}
