//! Warm the per-user cache before tmux can give Cargo the session's identity.
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub(super) fn prepare(tmux: &mut Command) {
    let Some(binary) = nils_common::process::find_in_path("sccache") else {
        return;
    };
    let uid = unsafe { libc::geteuid() };
    let shared = format!("/tmp/nils-cli-sccache-{uid}/server.sock");
    let socket = crate::non_empty_env("SCCACHE_SERVER_UDS").unwrap_or_else(|| shared.clone());
    // Library tests launch in-process. Only an explicit fixture socket may
    // reach the cache probe, even when the caller exports a custom endpoint.
    #[cfg(test)]
    if socket == shared
        || nils_test_support::hermetic::ambient_baseline()
            .get(std::ffi::OsStr::new("SCCACHE_SERVER_UDS"))
            .is_some_and(|value| value == socket.as_str())
    {
        return;
    }
    if warm(&binary, &socket, &shared, uid).is_ok() {
        // Pin the endpoint even when the long-running tmux server predates it.
        tmux.arg("-e").arg(format!("SCCACHE_SERVER_UDS={socket}"));
    } else if env::var_os("RUSTC_WRAPPER").is_none_or(|path| Path::new(&path).ends_with("sccache"))
    {
        // A cold socket would let Cargo start a marked server inside the pane.
        // Keep the session usable without the optional cache.
        tmux.arg("-e").arg("RUSTC_WRAPPER=");
    }
}

fn warm(binary: &Path, socket: &str, shared: &str, uid: u32) -> io::Result<()> {
    if socket == shared {
        let dir = Path::new(shared).parent().unwrap();
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
            _ => {}
        }
        let metadata = dir.symlink_metadata()?;
        if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    if UnixStream::connect(socket).is_ok() {
        return Ok(());
    }

    // Match scripts/ci/sccache-warmup.sh. The manager also has an environment
    // of its own, so clear it inside the service before invoking the server.
    let runtime =
        crate::non_empty_env("XDG_RUNTIME_DIR").unwrap_or_else(|| format!("/run/user/{uid}"));
    let managed = Path::new(&runtime)
        .join("systemd/private")
        .metadata()
        .is_ok_and(|m| m.file_type().is_socket());
    let mut start = if managed {
        let mut command = Command::new("/usr/bin/systemd-run");
        command.env("XDG_RUNTIME_DIR", runtime).args([
            "--user",
            "--quiet",
            "--collect",
            "--property=Type=forking",
            "--",
            "/usr/bin/env",
        ]);
        command
    } else {
        // Without a user manager the launcher is still outside the new pane.
        Command::new("/usr/bin/env")
    };
    start.args(["-i", "TMPDIR=/tmp", "SCCACHE_IDLE_TIMEOUT=0"]);
    let literal = |s: String| if managed { s.replace('$', "$$") } else { s };
    start.arg(literal(format!("SCCACHE_SERVER_UDS={socket}")));
    for key in [
        "HOME",
        "PATH",
        "SCCACHE_DIR",
        "SCCACHE_CACHE_SIZE",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "RUSTUP_HOME",
        "CARGO_HOME",
    ] {
        if let Some(value) = crate::non_empty_env(key) {
            start.arg(literal(format!("{key}={value}")));
        }
    }
    start
        .arg(literal(binary.to_string_lossy().into_owned()))
        .arg("--start-server");
    // Another launcher may have won the race. Only a live socket proves readiness.
    let _ = crate::run_output_with_timeout(start, Duration::from_secs(10));
    UnixStream::connect(socket).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{EnvGuard, GlobalStateLock, short_socket_path};
    use pretty_assertions::assert_eq;
    use std::os::unix::net::UnixListener;

    fn assignments() -> Vec<String> {
        let mut tmux = Command::new("tmux");
        prepare(&mut tmux);
        tmux.get_args()
            .map(|s| s.to_str().unwrap().into())
            .collect()
    }

    #[test]
    fn only_a_ready_cache_is_pinned_in_the_pane() {
        let lock = GlobalStateLock::new();
        let (dir, socket) = short_socket_path("cache.sock");
        let root = dir.path().to_str().unwrap();
        let path = socket.to_str().unwrap();
        let _path = EnvGuard::set(&lock, "PATH", root);
        let _runtime = EnvGuard::set(&lock, "XDG_RUNTIME_DIR", root);
        let _socket = EnvGuard::set(&lock, "SCCACHE_SERVER_UDS", path);
        let _wrapper = EnvGuard::set(&lock, "RUSTC_WRAPPER", "sccache");
        assert!(assignments().is_empty(), "no cache installed");

        let log = dir.path().join("sccache.log");
        nils_test_support::fs::write_executable(
            &dir.path().join("sccache"),
            r#"#!/bin/sh
printf '%s %s\n' "$SCCACHE_SERVER_UDS" "$*" >> "$0.log"
exit 1
"#,
        );
        assert_eq!(assignments(), ["-e", "RUSTC_WRAPPER="]);
        let start = format!("{path} --start-server\n");
        assert_eq!(fs::read_to_string(&log).unwrap(), start);
        let _other = EnvGuard::set(&lock, "RUSTC_WRAPPER", "other-wrapper");
        assert!(assignments().is_empty(), "preserve other wrappers");
        assert_eq!(fs::read_to_string(&log).unwrap(), start.repeat(2));

        let _listener = UnixListener::bind(&socket).unwrap();
        assert_eq!(assignments(), ["-e", &format!("SCCACHE_SERVER_UDS={path}")]);
        assert_eq!(fs::read_to_string(&log).unwrap(), start.repeat(2));
    }
}
