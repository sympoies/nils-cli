#![cfg(unix)]
#[allow(dead_code)]
#[path = "integration/support.rs"]
mod support;
use std::{
    fs,
    os::unix::process::{CommandExt, ExitStatusExt},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use support::{StubEnv, run_forge_cli, spawn_forge_cli};
fn backend(delay: &str) -> StubEnv {
    StubEnv::new().gh_stub(&format!(
        r#"#!/bin/sh
set -eu
case "$1 $2" in
  "pr view")
    echo '{{"headRefOid":"test-head","baseRefName":"main","url":"https://github.com/example/project/pull/1"}}';;
  "pr checks")
    case " $* " in
      *" --required "*) echo '[]';;
      *) echo '[{{"name":"build","bucket":"pass","state":"COMPLETED"}}]';;
    esac;;
  "api graphql")
    case " $* " in
      *ForgeCheckPoll*)
        fixture_repo=example/project
        fixture_head=test-head
        {poll_reply};;
      *) echo '{{"data":{{"repository":{{"ref":{{"branchProtectionRule":null}}}}}}}}';;
    esac;;
  "api repos/example/project/rules/branches/main?per_page=100")
    {delay}
    echo '[]';;
  "api repos/example/project/commits/test-head/check-runs?per_page=100")
    echo '{{"total_count":1,"check_runs":[{{"name":"build","status":"completed","conclusion":"success"}}]}}';;
  "api repos/example/project/commits/test-head/status?per_page=100")
    echo '{{"total_count":0,"statuses":[]}}';;
  *) echo "unexpected fixture request: $*" >&2; exit 99;;
esac
"#,
        poll_reply = support::check_gate_fixture::POLL_REPLY,
    ))
}

fn warm_binary(stub: &StubEnv) {
    // Keep first-launch artifact inspection outside the measured wait operation.
    let out = run_forge_cli(stub, &["--version"]);
    assert_eq!(out.code, 0);
}

struct ForgeCleanup(Option<i32>);
impl Drop for ForgeCleanup {
    fn drop(&mut self) {
        unsafe {
            if let Some(pid) = self.0 {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
}
struct Cleanup(Option<i32>);
impl Drop for Cleanup {
    fn drop(&mut self) {
        unsafe {
            if let Some(pid) = self.0 {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}
fn running(pid: i32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout);
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}
fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    condition()
}
fn check(group: bool) {
    let stub = backend(
        "printf '%s\\n' \"$$\" > \"$STUB_PID_FILE\"; while :; do printf 'call\\n' >> \"$CALL_LOG\"; sleep 0.1; done",
    );
    let pidfile = stub.tempdir.path().join("pid");
    let log = stub.tempdir.path().join("calls");
    let stub = stub
        .env("STUB_PID_FILE", pidfile.to_string_lossy())
        .env("CALL_LOG", log.to_string_lossy());
    warm_binary(&stub);
    let (mut child, _home) = spawn_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "example/project",
            "pr",
            "wait-checks",
            "1",
            "--timeout",
            "60s",
            "--interval",
            "1s",
        ],
        |cmd| {
            if group {
                cmd.process_group(0);
            }
        },
    );
    let forge_pid = child.id() as i32;
    let mut forge_cleanup = ForgeCleanup(Some(forge_pid));
    assert!(
        wait_until(Duration::from_secs(30), || pidfile.exists()
            && fs::read_to_string(&log).is_ok_and(|s| !s.is_empty())),
        "fixture did not start"
    );
    let pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mut cleanup = Cleanup(Some(pid));
    assert_ne!(unsafe { libc::getpgid(pid) }, unsafe {
        libc::getpgid(forge_pid)
    });
    assert_eq!(
        unsafe {
            if group {
                libc::killpg(forge_pid, libc::SIGTERM)
            } else {
                libc::kill(forge_pid, libc::SIGTERM)
            }
        },
        0
    );
    let mut status = None;
    assert!(wait_until(Duration::from_secs(10), || {
        status = child.try_wait().unwrap();
        status.is_some()
    }));
    forge_cleanup.0 = None;
    assert_eq!(status.unwrap().signal(), Some(libc::SIGTERM));
    let stopped = wait_until(Duration::from_secs(2), || !running(pid));
    if stopped {
        cleanup.0 = None;
    }
    let count = fs::read_to_string(&log).unwrap().lines().count();
    thread::sleep(Duration::from_secs(1));
    let later = fs::read_to_string(&log).unwrap().lines().count();
    assert!(
        stopped,
        "provider child survived termination; calls grew from {count} to {later}"
    );
    assert_eq!(count, later, "provider calls continued after termination");
}
#[test]
fn sigterm_to_forge_cli_pid_stops_timed_backend_child() {
    check(false);
}
#[test]
fn group_sigterm_like_timeout_stops_timed_backend_child() {
    check(true);
}
