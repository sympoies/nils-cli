//! Teardown for fixture daemons started with `process_group(0)`.

use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

pub(crate) fn stop(child: &mut Child) {
    if child.try_wait().expect("poll serve").is_some() {
        return;
    }
    // The tmux probes and usage helpers have their own process groups. Let
    // serve drain its blocking work and reap them before removing the fixture.
    let pid = child.id() as libc::pid_t;
    // SAFETY: the fixture owns this unreaped child.
    let interrupted = unsafe { libc::kill(pid, libc::SIGINT) } == 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    while interrupted && Instant::now() < deadline {
        if child.try_wait().expect("poll draining serve").is_some() {
            return wait_for_group_exit(pid);
        }
        thread::sleep(Duration::from_millis(10));
    }

    // SAFETY: the unreaped child leads the group created by the fixture.
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    child.wait().expect("wait for serve");
    wait_for_group_exit(pid);
    if !thread::panicking() {
        panic!("serve did not drain before fixture teardown");
    }
}

fn wait_for_group_exit(pid: libc::pid_t) {
    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: signal zero checks whether the fixture process group remains.
    while unsafe { libc::kill(-pid, 0) } == 0 {
        assert!(Instant::now() < deadline, "serve descendants did not exit");
        thread::sleep(Duration::from_millis(10));
    }
}
