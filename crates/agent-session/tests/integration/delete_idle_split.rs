use super::*;
use pretty_assertions::{assert_eq, assert_ne};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Instant;

fn cgroup(pid: i32) -> String {
    let text = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    text.trim().strip_prefix("0::").unwrap().to_owned()
}

fn scoped_pane(script: &str, arg: &str) -> Fixture {
    Fixture::with_pane(|dir| {
        let mut pane = Command::new("systemd-run");
        // SAFETY: setsid is async-signal-safe and only affects the new pane.
        unsafe {
            pane.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        pane.args(["--user", "--scope", "--quiet", "--collect"])
            .arg(format!("--unit=tmux-spawn-{}", uuid::Uuid::new_v4()))
            .args(["python3", "-c", script, arg])
            .current_dir(dir)
            .env_remove("AGENT_SESSION_ID")
            .env_remove("AGENT_SESSION_RUNTIME_ID")
            .stdin(Stdio::piped())
            .stdout(fs::File::create(dir.join("members")).unwrap())
            .spawn()
            .unwrap()
    })
}

fn split_pane() -> (Fixture, i32, i32) {
    // The pane launches an unmarked helper in another user scope. A peer
    // shares only that scope. Both see EOF on fixture drop, even on panic.
    let mut fixture = scoped_pane(
        r#"
import subprocess, sys
subprocess.Popen(["systemd-run", "--user", "--scope", "--quiet", "--collect",
                  "python3", "-c", sys.argv[1]])
sys.stdin.read()
"#,
        r#"
import os, select, subprocess, sys
peer = subprocess.Popen(["cat"], start_new_session=True)
os.mkfifo("exit-helper")
stop = os.open("exit-helper", os.O_RDONLY | os.O_NONBLOCK)
print(os.getpid(), peer.pid, flush=True)
select.select([sys.stdin, stop], [], [])
"#,
    );
    let pane = fixture.pane.0.id() as i32;
    let deadline = Instant::now() + Duration::from_secs(3);
    let (child, peer) = loop {
        let members = fs::read_to_string(fixture._tmp.path().join("members")).unwrap();
        if let Some((child, peer)) = members.trim().split_once(' ') {
            break (child.parse().unwrap(), peer.parse().unwrap());
        }
        assert!(fixture.pane.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline, "helper did not enter its scope");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(unsafe { libc::getsid(child) }, pane);
    assert_eq!(unsafe { libc::getsid(peer) }, peer);
    assert_ne!(cgroup(pane), cgroup(child));
    assert_eq!(cgroup(child), cgroup(peer));
    (fixture, child, peer)
}

fn live(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "))
}

#[test]
fn idle_delete_retires_only_same_session_members_in_extra_scope() {
    let (mut fixture, child, peer) = split_pane();
    let _provider = Provider::start(&mut fixture);
    let output = delete(
        &fixture,
        &[
            "--if-idle",
            "--expected-incarnation",
            incarnation(&fixture),
            "--if-unread-empty",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    assert_eq!(output.stdout_json()["data"]["deleted"], true);
    assert!(!fixture.session.exists());
    assert!(fixture.killed.exists());
    assert!(!live(child));
    assert!(live(peer));
    assert_eq!(fixture.pane.0.wait().unwrap().signal(), Some(libc::SIGKILL));
}

#[test]
fn plain_delete_identifies_unmarked_member_without_terminating() {
    let (mut fixture, child, peer) = split_pane();
    let _provider = Provider::start(&mut fixture);
    let output = delete(&fixture, &[]);
    assert_ne!(output.code, 0);
    assert!(fixture.session.join("session.json").exists());
    assert!(!fixture.killed.exists());
    assert!(live(fixture.pane.0.id() as i32) && live(child) && live(peer));
    let error = &output.stdout_json()["error"];
    assert_eq!(error["details"]["check"], "process-session-member-cgroup");
    let message = error["message"].as_str().unwrap();
    let command = fs::read_to_string(format!("/proc/{child}/comm")).unwrap();
    assert!(message.contains(&format!("pid {child},")), "{message}");
    assert!(message.contains(command.trim()), "{message}");
    assert!(message.contains(&cgroup(child)), "{message}");
}

#[test]
fn idle_delete_retains_pane_if_helper_exits_after_capture() {
    let (mut fixture, child, peer) = split_pane();
    let _provider = Provider::start(&mut fixture);
    // The second pane identity probe follows the process-session snapshot.
    let script = fs::read_to_string(&fixture.tmux).unwrap();
    let probe = format!(
        r#"display-message)
   if [ -e "$0.captured" ]; then
     echo exit > "$(dirname "$0")/exit-helper"
     attempts=0
     while [ "$attempts" -lt 100 ] && read -r pid name state rest < /proc/{child}/stat; do
       [ "$state" != Z ] || break
       attempts=$((attempts + 1))
       sleep 0.001
     done
   else
     : > "$0.captured"
   fi
"#
    );
    fs::write(&fixture.tmux, script.replace("display-message)", &probe)).unwrap();
    let output = delete(
        &fixture,
        &["--if-idle", "--expected-incarnation", incarnation(&fixture)],
    );
    assert_ne!(output.code, 0);
    let error = &output.stdout_json()["error"];
    assert_eq!(error["details"]["reason"], "verification-failed", "{error}");
    assert!(!live(child));
    assert!(live(fixture.pane.0.id() as i32) && live(peer));
    assert!(!fixture.killed.exists());
    assert!(fixture.session.join("session.json").exists());
    let retained: Value =
        serde_json::from_slice(&fs::read(fixture.session.join("session.json")).unwrap()).unwrap();
    assert!(
        retained["delete_tmux_identity"]["process_session_members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| member["pid"] == child)
    );
}

#[test]
fn idle_delete_refuses_caller_in_pane_process_session() {
    // A different process group and cgroup must not bypass the caller SID check.
    let mut fixture = scoped_pane(
        r#"
import json, os, subprocess, sys
args = json.loads(sys.stdin.readline())
result = subprocess.run(["systemd-run", "--user", "--scope", "--quiet", "--collect",
                         sys.argv[1], *args], preexec_fn=os.setpgrp, stdout=subprocess.PIPE,
                        env={"PATH": os.environ["PATH"], "HOME": os.getcwd(),
                             "XDG_RUNTIME_DIR": os.environ["XDG_RUNTIME_DIR"]})
with open("response.tmp", "wb") as f:
    f.write(result.stdout)
os.rename("response.tmp", "response")
sys.stdin.read()
"#,
        env!("CARGO_BIN_EXE_agent-session"),
    );
    let _provider = Provider::start(&mut fixture);
    let args = json!([
        "--state-dir",
        fixture.state,
        "delete",
        ID,
        "--if-idle",
        "--expected-incarnation",
        incarnation(&fixture),
        "--tmux-bin",
        fixture.tmux,
        "--format",
        "json"
    ]);
    writeln!(fixture.pane.0.stdin.as_mut().unwrap(), "{args}").unwrap();
    let response = fixture._tmp.path().join("response");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !response.exists() {
        assert!(fixture.pane.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline, "caller did not return");
        thread::sleep(Duration::from_millis(10));
    }
    let reply: Value = serde_json::from_slice(&fs::read(response).unwrap()).unwrap();
    assert_eq!(
        reply["error"]["details"]["reason"], "runtime-identity-unavailable",
        "{reply}"
    );
    assert!(!fixture.killed.exists());
    assert!(fixture.session.join("session.json").exists());
    assert!(fixture.pane.0.try_wait().unwrap().is_none());
}
