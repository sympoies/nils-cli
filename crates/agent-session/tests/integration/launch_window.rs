//! The interval between writing a session record and creating its tmux session
//! (sympoies/nils-cli#5653). The stub tmux has no server. It stops inside
//! `new-session` until the test releases it, so no assertion depends on time.
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::cli::{fake_agent, write_executable, write_resumable_session_record_with_agent_bin};

const ID: &str = "launch-window";
const TOKEN: &str = "fixture-token";
const WAIT: Duration = Duration::from_secs(20);

struct Fixture {
    dir: tempfile::TempDir,
    tmux: PathBuf,
    provider: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["home", "repo"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let release = dir.path().join("release");
        mkfifo(&release);
        let tmux = dir.path().join("tmux");
        write_executable(
            &tmux,
            r#"#!/bin/sh
root=${0%/*}
case "$1" in
  new-session)
    # Hold both ends, so a release written before the read is not lost.
    exec 3<>"$root/release"
    : > "$root/entered"
    read -r _ <&3
    echo 'fixture refuses to create the session' >&2
    exit 1 ;;
  list-panes) echo listed >> "$root/inventories" ;;
esac
echo "no server running on $root/tmux.sock" >&2
exit 1
"#,
        );
        let provider = fake_agent(dir.path(), "provider");
        Self {
            dir,
            tmux,
            provider,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn configure(&self, command: &mut Command) {
        command
            .env("HOME", self.path("home"))
            .env("CODEX_HOME", self.path("home"))
            .env("AGENT_HOME", self.path("agent-home"))
            .env("AGENT_SESSION_TMUX_BIN", &self.tmux)
            .env("AGENT_SESSION_CODEX_BIN", &self.provider)
            .env("AGENT_SESSION_CLAUDE_BIN", &self.provider)
            .stdin(Stdio::null());
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command =
            crate::claude_env::command(nils_test_support::bin::resolve("agent-session"));
        nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
        command
            .arg("--state-dir")
            .arg(self.path("state"))
            .args(args)
            .args(["--format", "json"])
            .env_remove("CLAUDE_CONFIG_DIR")
            .current_dir(self.dir.path());
        self.configure(&mut command);
        command
    }

    fn read(&self, args: &[&str]) -> Value {
        let output = self.command(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn listed(&self) -> Value {
        self.read(&["list"])["data"][0].clone()
    }

    fn launch(&self, verb: &str) -> Launch {
        let repo = self.path("repo");
        let mut command = match verb {
            "resume" => self.command(&["resume", ID]),
            _ => self.command(&[verb, "--agent", "codex", "--id", ID]),
        };
        if verb != "resume" {
            command.arg("--cwd").arg(repo);
        }
        if verb == "run" {
            command.args(["--prompt", "fixture prompt"]);
        }
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut launch = Launch(Some(child));
        self.wait_for_window(launch.0.as_mut().unwrap());
        launch
    }

    /// Wait until the owner's `new-session` call is inside the stub.
    fn wait_for_window(&self, owner: &mut Child) {
        wait_until("the launch reached tmux", || {
            assert!(
                owner.try_wait().unwrap().is_none(),
                "the launch ended before tmux"
            );
            self.path("entered").exists()
        });
    }

    /// Let the blocked `new-session` call fail.
    fn release(&self) {
        // Both ends, so opening never waits for a reader that is gone.
        let mut fifo = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.path("release"))
            .unwrap();
        fifo.write_all(b"go\n").unwrap();
    }

    fn finish(&self, mut launch: Launch) -> Output {
        self.release();
        let output = launch.0.take().unwrap().wait_with_output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        fs::remove_file(self.path("entered")).unwrap();
        output
    }

    fn assert_no_exit_recorded(&self) {
        let journal = self.path("state/lifecycle").join(ID);
        assert!(!journal.join("exit-observed.json").exists());
        let rows = fs::read_to_string(journal.join("current.jsonl")).unwrap_or_default();
        assert!(!rows.contains("exit-observed"), "{rows}");
    }

    fn serve(&self) -> (Daemon, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut command = crate::serve_fixture::command(
            self.dir.path(),
            nils_test_support::bin::resolve("agent-session"),
            &self.path("state"),
            &self.tmux,
            |command| {
                self.configure(command);
                command
                    .args(["--bind", &addr.to_string()])
                    .env("AGENT_SESSION_TOKEN", TOKEN)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
            },
        );
        let mut daemon = Daemon(command.spawn().unwrap());
        wait_until("serve listens", || {
            assert!(daemon.0.try_wait().unwrap().is_none(), "serve exited");
            TcpStream::connect(addr).is_ok()
        });
        (daemon, addr)
    }

    /// A row that was projected from an inventory taken after this call began.
    fn served(&self, addr: SocketAddr) -> Value {
        let inventories = || {
            fs::read_to_string(self.path("inventories")).map_or(0, |calls| calls.lines().count())
        };
        let mut row = Value::Null;
        wait_until("serve refreshed its inventory", || {
            let before = inventories();
            let body: Value = client()
                .get(format!("http://{addr}/sessions"))
                .bearer_auth(TOKEN)
                .send()
                .unwrap()
                .json()
                .unwrap();
            row = body["data"]["sessions"][0].clone();
            inventories() > before
        });
        row
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // A killed launch leaves its stub waiting.
        self.release();
    }
}

struct Launch(Option<Child>);

impl Drop for Launch {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn mkfifo(path: &Path) {
    let status = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(status.success());
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(WAIT)
        .build()
        .unwrap()
}

/// The members of a `list` or `serve` row that say whether the session lives.
fn liveness(row: &Value) -> Value {
    json!({
        "status": row["status"],
        "startup": row["startup"]["state"],
        "last_terminal_activity_at": row["last_terminal_activity_at"],
        "runtime_exit": row["runtime_exit"],
    })
}

fn creating(startup: Value) -> Value {
    json!({
        "status": "unknown",
        "startup": startup,
        "last_terminal_activity_at": null,
        "runtime_exit": null,
    })
}

fn failed() -> Value {
    json!({
        "status": "stopped",
        "startup": "failed",
        "last_terminal_activity_at": null,
        "runtime_exit": null,
    })
}

#[test]
fn a_session_being_created_is_not_reported_as_stopped() {
    // A one-shot record has no startup projection.
    for (verb, startup) in [("start", json!("starting")), ("run", Value::Null)] {
        let fixture = Fixture::new();
        let launch = fixture.launch(verb);
        assert_eq!(liveness(&fixture.listed()), creating(startup), "{verb}");
        let glance = fixture.read(&["glance", ID]);
        assert_eq!(glance["data"]["status"], "unknown", "{verb}");
        let board = fixture.read(&["board"]);
        let row = &board["data"]["board"]["records"][0];
        assert_eq!(
            json!([
                row["state"],
                row["runtime_status"],
                row["messaging_supported"]
            ]),
            json!(["live", "unknown", false]),
            "{verb}"
        );
        fixture.assert_no_exit_recorded();

        fixture.finish(launch);
        if verb == "start" {
            assert_eq!(liveness(&fixture.listed()), failed());
            let board = fixture.read(&["board"]);
            assert_eq!(board["data"]["board"]["records"][0]["state"], "stopped");
        } else {
            assert_eq!(fixture.read(&["list"])["data"], json!([]));
        }
    }
}

#[test]
fn a_start_that_dies_before_tmux_exists_becomes_a_failed_stop() {
    let fixture = Fixture::new();
    let launch = fixture.launch("start");
    drop(launch);
    // The stub is still waiting. Only the owner of the launch is gone.
    assert_eq!(liveness(&fixture.listed()), failed());
    assert_eq!(liveness(&fixture.listed()), failed());
}

#[test]
fn a_session_being_resumed_is_not_reported_as_stopped() {
    let fixture = Fixture::new();
    let repo = fixture.path("repo");
    write_resumable_session_record_with_agent_bin(
        &fixture.path("state"),
        ID,
        "codex",
        "hs-codex-launch-window",
        &repo,
        &[
            "resume",
            "resume-session-id",
            "--cd",
            repo.to_str().unwrap(),
            "--no-alt-screen",
        ],
        Some(&fixture.provider),
    );
    let before = fixture.listed();
    assert_eq!(before["status"], "stopped");

    let resume = fixture.launch("resume");
    let row = fixture.listed();
    assert_eq!(liveness(&row), creating(json!("starting")));
    assert!(row["session_incarnation"] != before["session_incarnation"]);
    fixture.assert_no_exit_recorded();

    // A failed resume puts the stopped record back.
    fixture.finish(resume);
    let after = fixture.listed();
    assert_eq!(liveness(&after), liveness(&before));
    assert_eq!(after["session_incarnation"], before["session_incarnation"]);
}

#[test]
fn serve_and_list_agree_while_the_daemon_creates_and_after_it_dies() {
    let fixture = Fixture::new();
    let (mut daemon, addr) = fixture.serve();
    let repo = fixture.path("repo");
    let create = thread::spawn(move || {
        client()
            .post(format!("http://{addr}/sessions"))
            .bearer_auth(TOKEN)
            .json(&json!({"agent": "claude", "id": ID, "cwd": repo}))
            .send()
            .is_ok()
    });
    fixture.wait_for_window(&mut daemon.0);
    assert_eq!(
        liveness(&fixture.served(addr)),
        creating(json!("starting")),
        "serve"
    );
    assert_eq!(
        liveness(&fixture.listed()),
        creating(json!("starting")),
        "list"
    );
    fixture.assert_no_exit_recorded();

    drop(daemon);
    assert!(!create.join().unwrap(), "the create cannot have answered");
    let (_daemon, addr) = fixture.serve();
    assert_eq!(liveness(&fixture.served(addr)), failed(), "serve");
    assert_eq!(liveness(&fixture.listed()), failed(), "list");
}
