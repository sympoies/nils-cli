use super::*;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Command, Stdio};

#[test]
fn independent_flock_blocks_both_layouts_even_before_credential_creation() {
    let state = GlobalStateLock::new();
    let dir = tempfile::tempdir().unwrap();
    let alias = dir.path().join("alias");
    symlink(dir.path(), &alias).unwrap();
    let active = alias.join("auth.json");
    for configured in [false, true] {
        let _env = if configured {
            EnvGuard::set(&state, "CODEX_AUTH_LOCK_DIR", dir.path().to_str().unwrap())
        } else {
            EnvGuard::remove(&state, "CODEX_AUTH_LOCK_DIR")
        };
        // Derive the path independently, including realpath of just the parent.
        let mut holder = Command::new("python3")
            .arg("-c")
            .arg(
                r#"
import fcntl, hashlib, os, select, sys
parent, name = os.path.split(os.fsencode(sys.argv[1]))
path = os.path.join(os.path.realpath(parent), name)
root = os.environb.get(b'CODEX_AUTH_LOCK_DIR')
if root:
    path = os.path.join(root, hashlib.sha256(path).hexdigest().encode())
with open(path + b'.lock', 'a+b') as handle:
    fcntl.flock(handle, fcntl.LOCK_EX)
    print('locked', flush=True)
    select.select([sys.stdin], [], [], 10)
"#,
            )
            .arg(&active)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(holder.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready.trim(), "locked");
        let error = lock_many_with_attempts(&[&active], 1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(!active.exists());
        drop(holder.stdin.take());
        assert!(holder.wait().unwrap().success());
        let guard = lock(&active).unwrap();
        fs::write(&active, b"synthetic").unwrap();
        assert_eq!(
            lock_many_with_attempts(&[&active], 1).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        drop(guard);
        assert!(lock_path(&active).unwrap().exists());
        fs::remove_file(&active).unwrap();
    }
}

#[test]
fn reversed_and_aliased_paths_take_each_lock_once_in_byte_order() {
    let state = GlobalStateLock::new();
    let _env = EnvGuard::remove(&state, "CODEX_AUTH_LOCK_DIR");
    let dir = tempfile::tempdir().unwrap();
    let alias = dir.path().join("alias");
    symlink(dir.path(), &alias).unwrap();
    let a = dir.path().join("a.json");
    let b = dir.path().join("b.json");
    let guards = lock_many(&[&b, &alias.join("a.json"), &a]).unwrap();
    assert_eq!(guards.len(), 2);
    let first = dir.path().join("a.json.lock");
    assert_eq!(
        fs::metadata(&first).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(guards);
    let _held = lock(&b).unwrap();
    // A later timeout must release the earlier guard.
    assert_eq!(
        lock_many_with_attempts(&[&b, &a], 1).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    drop(lock(&a).unwrap());
    let c = dir.path().join("c.json");
    symlink(&first, dir.path().join("c.json.lock")).unwrap();
    // Contention precedes the permanent open failure even for reversed input.
    for paths in [[c.as_path(), b.as_path()], [b.as_path(), c.as_path()]] {
        assert_eq!(
            lock_many_with_attempts(&paths, 1).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
    assert_eq!(
        lock_many(&[&c, &a]).unwrap_err().raw_os_error(),
        Some(libc::ELOOP)
    );
    drop(lock(&a).unwrap());
}

#[test]
fn unavailable_lock_directory_never_falls_back_to_the_sibling() {
    let state = GlobalStateLock::new();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let _env = EnvGuard::set(&state, "CODEX_AUTH_LOCK_DIR", missing.to_str().unwrap());
    let credential = dir.path().join("auth.json");
    assert_eq!(
        lock(&credential).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(!dir.path().join("auth.json.lock").exists());
}
