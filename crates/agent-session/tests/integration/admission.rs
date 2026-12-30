//! Admission contracts exercised through independent CLI processes and HTTP.
use super::cli::{
    fake_agent, fake_tmux, tmux_calls, write_resumable_session_record_with_agent_bin,
};
use super::daemon_teardown::{Daemon, TmuxGroups};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

#[path = "admission/claude.rs"]
mod claude;
#[path = "admission/replacement.rs"]
mod replacement;
#[path = "admission/resume_readiness.rs"]
mod resume_readiness;

struct Fixture {
    dir: tempfile::TempDir,
    tmux: PathBuf,
    log: PathBuf,
    provider: PathBuf,
}
impl Fixture {
    fn new(limit: Option<u64>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (tmux, log) = fake_tmux(dir.path());
        let provider = fake_agent(dir.path(), "provider");
        fs::create_dir(dir.path().join("state")).unwrap();
        fs::create_dir(dir.path().join("home")).unwrap();
        if let Some(limit) = limit {
            fs::write(
                dir.path().join("state/admission.json"),
                json!({"max_active_sessions":limit}).to_string(),
            )
            .unwrap();
        }
        Self {
            dir,
            tmux,
            log,
            provider,
        }
    }
    fn command(&self) -> Command {
        let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
        nils_test_support::cmd::strip_ambient_managed_session_env(&mut command);
        command
            .arg("--state-dir")
            .arg(self.dir.path().join("state"))
            .env("AGENT_HOME", self.dir.path().join("agent-home"))
            .env_remove("CLAUDE_CONFIG_DIR")
            // Fake tmux never runs the wrapper that consumes Claude's private environment.
            .env_remove("CLAUDE_CODE_MAX_CONTEXT_TOKENS")
            .env_remove("ANTHROPIC_BASE_URL")
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .env("AGENT_SESSION_TMUX_BIN", &self.tmux);
        self.configure_runtime(&mut command);
        command
    }
    fn configure_runtime(&self, command: &mut Command) {
        command
            .current_dir(self.dir.path())
            .args(["--host", "example-host"])
            .env("HOME", self.dir.path().join("home"))
            .env("CODEX_HOME", self.dir.path().join("home"))
            .env("AGENT_SESSION_MACHINE", "example-host")
            .env("AGENT_SESSION_CODEX_BIN", &self.provider)
            .env("AGENT_SESSION_CLAUDE_BIN", &self.provider)
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &self.log)
            // The fake provider never shows a composer, so start would
            // otherwise observe the full default capture window.
            .env("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "25")
            .env("AGENT_SESSION_FAKE_TMUX_ABSENT_AFTER_KILL", "1")
            .env("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1")
            .stdin(Stdio::null());
    }
    fn start(&self, id: &str) -> Command {
        self.start_for(id, "codex")
    }
    fn start_for(&self, id: &str, agent: &str) -> Command {
        let mut command = self.command();
        command
            .args(["start", "--agent", agent, "--id", id, "--format", "json"])
            .arg("--cwd")
            .arg(self.dir.path());
        command
    }
    fn starts(&self) -> usize {
        tmux_calls(&self.log)
            .iter()
            .filter(|args| args.first().is_some_and(|a| a == "new-session"))
            .count()
    }
    fn install_slow_liveness_probes(&self) -> PathBuf {
        let real_tmux = self.dir.path().join("tmux-real");
        fs::rename(&self.tmux, &real_tmux).unwrap();
        let counter = self.dir.path().join("slow-probe-counts");
        fs::create_dir(&counter).unwrap();
        let started = self.dir.path().join("slow-probe-started");
        let script = format!(
            "#!/bin/sh\n\
             counter={}\n\
             started={}\n\
             real_tmux={}\n\
             if [ \"$1\" = has-session ]; then\n\
               if mkdir \"$counter/one\" 2>/dev/null; then\n\
                 : > \"$started\"\n\
                 sleep 1.3\n\
               elif mkdir \"$counter/two\" 2>/dev/null; then\n\
                 sleep 1.3\n\
               fi\n\
             fi\n\
             exec \"$real_tmux\" \"$@\"\n",
            shell_words::quote(counter.to_str().unwrap()),
            shell_words::quote(started.to_str().unwrap()),
            shell_words::quote(real_tmux.to_str().unwrap()),
        );
        fs::write(&self.tmux, script).unwrap();
        let mut permissions = fs::metadata(&self.tmux).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&self.tmux, permissions).unwrap();
        started
    }
    fn capacity(&self) -> Value {
        let output = self
            .command()
            .args(["diagnose", "--format", "json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["admission"].clone()
    }
    fn spawn_serve(&self) -> (Daemon, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let root = self.dir.path();
        let tmux = TmuxGroups::new(root, &self.tmux);
        let mut command = crate::serve_fixture::command(
            root,
            nils_test_support::bin::resolve("agent-session"),
            &root.join("state"),
            &tmux.bin,
            |command| {
                self.configure_runtime(command);
                command
                    .args(["--bind", &addr.to_string(), "--token", "fixture-token"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
            },
        );
        (Daemon::spawn(&mut command, tmux), addr)
    }
    fn serve(&self) -> (Daemon, String) {
        let (daemon, addr) = self.spawn_serve();
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(250))
            .build()
            .unwrap();
        let health = format!("http://{addr}/healthz");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !client
            .get(&health)
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            assert!(!daemon.exited().unwrap(), "daemon exited");
            assert!(Instant::now() < deadline, "daemon did not answer /healthz");
            thread::sleep(Duration::from_millis(20));
        }
        (daemon, format!("http://{addr}/sessions"))
    }
}
#[test]
fn daemon_teardown_drains_separately_grouped_tmux_probe() {
    let f = Fixture::new(Some(1));
    let output = f.start("running").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    // Hold a session lock across bind so boot recovery cannot complete
    // synchronously and the startup temp sweep cannot take this probe.
    let record_lock =
        fs::File::open(f.dir.path().join("state/session-locks/running.lock")).unwrap();
    record_lock.lock().unwrap();
    let (mut daemon, url) = f.serve();
    assert_eq!(
        f.dir
            .path()
            .join("state/coordination/daemon-endpoint.json")
            .is_file(),
        true,
        "serve returned before boot recovery finished"
    );
    let real = f.dir.path().join("tmux-real");
    fs::rename(&f.tmux, &real).unwrap();
    let started = f.dir.path().join("probe-started");
    let release = f.dir.path().join("probe-release");
    let completed = f.dir.path().join("probe-completed");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = has-session ] && mkdir {} 2>/dev/null; then\n  touch {}\n  while [ ! -e {} ]; do sleep 0.01; done\n  touch {}\nfi\nexec {} \"$@\"\n",
        shell_words::quote(&f.dir.path().join("probe-once").to_string_lossy()),
        shell_words::quote(&started.to_string_lossy()),
        shell_words::quote(&release.to_string_lossy()),
        shell_words::quote(&completed.to_string_lossy()),
        shell_words::quote(&real.to_string_lossy()),
    );
    fs::write(&f.tmux, script).unwrap();
    fs::set_permissions(&f.tmux, fs::Permissions::from_mode(0o755)).unwrap();
    // Attach still owns a separately grouped live status probe long enough
    // to cross the historical teardown deadline.
    let request = thread::spawn(move || {
        reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap()
            .get(format!("{url}/running/attach"))
            .bearer_auth("fixture-token")
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .send()
            .unwrap()
            .status()
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(
            Instant::now() < deadline,
            "HTTP liveness probe did not start"
        );
        thread::sleep(Duration::from_millis(10));
    }
    drop(record_lock);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    daemon.stop_sent = Some(started_tx);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let completed_at_drop = completed.clone();
    let teardown = thread::spawn(move || {
        drop(daemon);
        done_tx.send(completed_at_drop.exists()).unwrap();
    });
    // Wait until the guard actually signals shutdown before holding the probe.
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("shutdown was not signaled");
    // Hold the actual probe beyond the old five-second teardown deadline.
    let early = done_rx.recv_timeout(Duration::from_secs(6)).ok();
    fs::write(&release, "release").unwrap();
    let completed_before_drop = early.unwrap_or_else(|| {
        done_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("shutdown did not finish")
    });
    teardown.join().unwrap();
    assert!(
        completed_before_drop,
        "daemon returned before the probe completed"
    );
    assert_eq!(
        request.join().unwrap(),
        reqwest::StatusCode::SWITCHING_PROTOCOLS
    );
}
fn envelope(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}
fn refused(value: &Value) {
    refused_at(value, 1, 1);
}
fn refused_at(value: &Value, active: usize, max: usize) {
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["error"]["code"], "session-capacity-exceeded");
    assert_eq!(value["error"]["details"]["max_active_sessions"], max);
    assert_eq!(value["error"]["details"]["active_sessions"], active);
    assert_eq!(value["error"]["details"]["retryable"], true);
    assert_eq!(
        value["error"]["details"]["next_action"],
        "wait-for-capacity"
    );
    assert_eq!(
        value["error"]["details"]["recovery"],
        json!({"kind":"wait", "condition":"active_sessions_below_limit","safe_to_retry":true})
    );
}
#[test]
fn admission_simultaneous_cli_creates_are_atomic() {
    let f = Arc::new(Fixture::new(Some(1)));
    let barrier = Arc::new(Barrier::new(2));
    let workers = ["first", "second"].map(|id| {
        let f = f.clone();
        let barrier = barrier.clone();
        thread::spawn(move || {
            barrier.wait();
            (id, f.start(id).output().unwrap())
        })
    });
    let outputs = workers.map(|worker| worker.join().unwrap());
    assert_eq!(
        outputs.iter().filter(|(_, o)| o.status.success()).count(),
        1,
        "{outputs:?}"
    );
    let (id, output) = outputs.iter().find(|(_, o)| !o.status.success()).unwrap();
    refused(&envelope(output));
    assert!(!f.dir.path().join("state/sessions").join(id).exists());
    assert_eq!(f.starts(), 1);
}

#[test]
#[cfg(debug_assertions)]
fn admission_counts_a_creator_before_its_first_record_write() {
    let f = Fixture::new(Some(1));
    let barrier = f.dir.path().join("barrier");
    fs::create_dir(&barrier).unwrap();
    let first = f
        .start("first")
        .env(
            "NILS_AGENT_SESSION_TEST_STATE_ANCESTOR_BARRIER_STAGE",
            "session-dir-created",
        )
        .env(
            "NILS_AGENT_SESSION_TEST_STATE_ANCESTOR_BARRIER_DIR",
            &barrier,
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !barrier.join("ready").exists() {
        assert!(
            Instant::now() < deadline,
            "creator did not reach its directory barrier"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let second = f.start("second").output();
    fs::write(barrier.join("release"), []).unwrap();
    let output = first.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let second = second.unwrap();
    assert!(!second.status.success());
    refused(&envelope(&second));
    assert!(!f.dir.path().join("state/sessions/second").exists());
    assert_eq!(f.starts(), 1);
}

#[test]
fn admission_competing_create_survives_aggregate_slow_liveness_probes() {
    let f = Fixture::new(Some(4));
    for id in ["first", "second"] {
        let output = f.start(id).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    let probe_started = f.install_slow_liveness_probes();
    let mut first = f.start("third");
    first.stdout(Stdio::piped()).stderr(Stdio::piped());
    let first = first.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !probe_started.exists() {
        assert!(
            Instant::now() < deadline,
            "slow liveness probe did not start"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let competing = f.start("fourth").output().unwrap();
    let first = first.wait_with_output().unwrap();
    assert!(first.status.success(), "{first:?}");
    assert!(competing.status.success(), "{competing:?}");
    assert_eq!(f.starts(), 4);
}

#[test]
fn admission_cli_and_http_share_capacity_across_daemon_restart() {
    let f = Arc::new(Fixture::new(Some(1)));
    let (daemon, url) = f.serve();
    let barrier = Arc::new(Barrier::new(2));
    let cli = {
        let f = f.clone();
        let b = barrier.clone();
        thread::spawn(move || {
            b.wait();
            f.start("cli").output().unwrap()
        })
    };
    barrier.wait();
    let response = reqwest::blocking::Client::new()
        .post(&url)
        .bearer_auth("fixture-token")
        .json(&json!({"agent":"codex", "id":"http", "cwd":f.dir.path()}))
        .send()
        .unwrap();
    let status = response.status();
    if !status.is_success() {
        assert_eq!(status.as_u16(), 409);
    }
    let http: Value = response.json().unwrap();
    let cli = cli.join().unwrap();
    assert_eq!(
        usize::from(cli.status.success()) + usize::from(status.is_success()),
        1,
        "CLI={cli:?} HTTP={http}"
    );
    let loser = if cli.status.success() {
        refused(&http);
        "http"
    } else {
        refused(&envelope(&cli));
        "cli"
    };
    assert!(!f.dir.path().join("state/sessions").join(loser).exists());
    assert_eq!(f.starts(), 1);
    drop(daemon);
    let (_restarted, url) = f.serve();
    let again: Value = reqwest::blocking::Client::new()
        .post(url)
        .bearer_auth("fixture-token")
        .json(&json!({"agent":"codex", "id":"after-restart", "cwd":f.dir.path()}))
        .send()
        .unwrap()
        .json()
        .unwrap();
    refused(&again);
    assert_eq!(f.starts(), 1);
}
#[test]
fn admission_unlimited_and_read_only_occupancy() {
    let f = Fixture::new(None);
    let before = fs::read_dir(f.dir.path().join("state")).unwrap().count();
    assert_eq!(
        f.capacity(),
        json!({"max_active_sessions":null,"active_sessions":0,"unknown_sessions":0})
    );
    assert_eq!(
        fs::read_dir(f.dir.path().join("state")).unwrap().count(),
        before
    );
    for id in ["first", "second"] {
        let output = f.start(id).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(
        f.capacity(),
        json!({"max_active_sessions":null,"active_sessions":2,"unknown_sessions":0})
    );
}
#[test]
fn admission_many_stopped_records_do_not_exhaust_probe_budget() {
    let f = Fixture::new(Some(1));
    for id in ["old-one", "old-two", "old-three", "old-four", "old-five"] {
        let dir = write_resumable_session_record_with_agent_bin(
            &f.dir.path().join("state"),
            id,
            "codex",
            &format!("hs-codex-{id}"),
            f.dir.path(),
            &[],
            Some(&f.provider),
        );
        let path = dir.join("session.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record
            .as_object_mut()
            .unwrap()
            .remove("tmux_runtime_never_launched");
        fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    }
    let real = f.dir.path().join("tmux-real");
    fs::rename(&f.tmux, &real).unwrap();
    fs::write(
        &f.tmux,
        format!(
            r#"#!/bin/sh
if [ "$1" = has-session ]; then
  case "$3" in
    *old-*) sleep 0.4; echo "can't find session: stopped" >&2; exit 1 ;;
  esac
fi
if [ "$1" = list-sessions ]; then
  sleep 0.4
  exit 0
fi
exec {} "$@"
"#,
            shell_words::quote(&real.to_string_lossy())
        ),
    )
    .unwrap();
    fs::set_permissions(&f.tmux, fs::Permissions::from_mode(0o700)).unwrap();
    let output = f.start("replacement").output().unwrap();
    assert!(
        output.status.success(),
        "stopped records must not occupy capacity: {output:?}"
    );
}

#[test]
fn admission_failed_listing_counts_unknown_records() {
    let f = Fixture::new(Some(1));
    let dir = write_resumable_session_record_with_agent_bin(
        &f.dir.path().join("state"),
        "old",
        "codex",
        "hs-codex-old",
        f.dir.path(),
        &[],
        Some(&f.provider),
    );
    let path = dir.join("session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record
        .as_object_mut()
        .unwrap()
        .remove("tmux_runtime_never_launched");
    fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    let output = f
        .start("replacement")
        .env("AGENT_SESSION_FAKE_TMUX_FAIL", "list-sessions")
        .output()
        .unwrap();
    let error = envelope(&output);
    assert_eq!(error["error"]["code"], "session-capacity-exceeded");
    assert_eq!(error["error"]["details"]["active_sessions"], 1);
    assert_eq!(error["error"]["details"]["unknown_sessions"], 1);

    let diagnosed = f
        .command()
        .env("AGENT_SESSION_FAKE_TMUX_FAIL", "list-sessions")
        .args(["diagnose", "--format", "json"])
        .output()
        .unwrap();
    assert!(diagnosed.status.success(), "{diagnosed:?}");
    let admission =
        &serde_json::from_slice::<Value>(&diagnosed.stdout).unwrap()["data"]["admission"];
    assert_eq!(admission["active_sessions"], 1);
    assert_eq!(
        admission["unknown_sessions"], 1,
        "diagnose must report the slots counted only because liveness is unknown"
    );

    let ambiguous = f.dir.path().join("ambiguous-tmux");
    fs::write(
        &ambiguous,
        "#!/bin/sh\necho \"can't find session: ambiguous\" >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&ambiguous, fs::Permissions::from_mode(0o700)).unwrap();
    let output = f
        .start("ambiguous")
        .env("AGENT_SESSION_TMUX_BIN", &ambiguous)
        .output()
        .unwrap();
    assert_eq!(envelope(&output)["error"]["details"]["unknown_sessions"], 1);

    let stalled = f.dir.path().join("stalled-tmux");
    fs::write(
        &stalled,
        "#!/bin/sh\nif [ \"$1\" = list-sessions ]; then sleep 10; fi\nexit 42\n",
    )
    .unwrap();
    fs::set_permissions(&stalled, fs::Permissions::from_mode(0o700)).unwrap();
    let output = f
        .start("timeout")
        .env("AGENT_SESSION_TMUX_BIN", &stalled)
        .output()
        .unwrap();
    let error = envelope(&output);
    assert_eq!(error["error"]["code"], "session-capacity-exceeded");
    assert_eq!(error["error"]["details"]["unknown_sessions"], 1);
}

#[test]
fn admission_stopped_record_releases_capacity_when_tmux_rewrites_the_separator() {
    // tmux rewrites a literal tab in expanded `-F` output to `_` for a client
    // that is not in UTF-8 mode, which is every caller without `TMUX` set: the
    // daemon and anything a service manager starts. One unparsable line made
    // the whole listing unknown, so a record whose session is long gone kept
    // occupying a slot and the same host refused a create only from outside
    // tmux. The fake expands the requested format and then rewrites tabs, so it
    // reproduces the fault for any separator and needs no real tmux.
    let f = Fixture::new(Some(3));
    let running = f.start("running").output().unwrap();
    assert!(running.status.success(), "{running:?}");
    let record = write_resumable_session_record_with_agent_bin(
        &f.dir.path().join("state"),
        "stopped",
        "codex",
        "hs-codex-stopped",
        f.dir.path(),
        &[],
        Some(&f.provider),
    );
    let path = record.join("session.json");
    let mut stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    stored
        .as_object_mut()
        .unwrap()
        .remove("tmux_runtime_never_launched");
    fs::write(path, serde_json::to_vec(&stored).unwrap()).unwrap();

    let real = f.dir.path().join("tmux-real");
    fs::rename(&f.tmux, &real).unwrap();
    let rewriting = f.dir.path().join("tmux-rewriting");
    fs::write(
        &rewriting,
        format!(
            r#"#!/bin/sh
if [ "$1" != list-sessions ]; then
  exec {} "$@"
fi
format=''
previous=''
for arg in "$@"; do
  if [ "$previous" = -F ]; then format="$arg"; fi
  previous="$arg"
done
if [ -f "$AGENT_SESSION_FAKE_TMUX_LOG.identities" ]; then
  while IFS="$(printf '\t')" read -r name session_id pane_id pane_pid; do
    printf '%s\n' "$format" |
      sed -e "s|#{{session_id}}|$session_id|" -e "s|#{{session_name}}|$name|" |
      tr '\t' '_'
  done < "$AGENT_SESSION_FAKE_TMUX_LOG.identities"
fi
exit 0
"#,
            shell_words::quote(&real.to_string_lossy())
        ),
    )
    .unwrap();
    fs::set_permissions(&rewriting, fs::Permissions::from_mode(0o700)).unwrap();

    let output = f
        .command()
        .env("AGENT_SESSION_TMUX_BIN", &rewriting)
        .args(["diagnose", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let admission = &serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["admission"];
    assert_eq!(
        admission["active_sessions"], 1,
        "only the running session may occupy a slot when the listing separator is rewritten"
    );
}

#[test]
fn admission_stopped_sessions_release_capacity() {
    let f = Fixture::new(Some(1));
    let first = f.start("first").output().unwrap();
    assert!(first.status.success(), "{first:?}");
    let stopped = Command::new(&f.tmux)
        .args(["kill-session", "-t", "=hs-codex-first"])
        .env("AGENT_SESSION_FAKE_TMUX_LOG", &f.log)
        .output()
        .unwrap();
    assert!(stopped.status.success());
    assert_eq!(f.capacity()["active_sessions"], 0);
    let second = f.start("second").output().unwrap();
    assert!(second.status.success(), "{second:?}");
    assert_eq!(f.capacity()["active_sessions"], 1);
}
#[test]
fn admission_failed_and_cancelled_creates_release_capacity() {
    failed_and_cancelled(false);
}

#[test]
fn replacement_failed_and_cancelled_creates_release_the_grant() {
    failed_and_cancelled(true);
}

fn failed_and_cancelled(replacing: bool) {
    let f = Fixture::new(Some(1));
    let start = |id: &str| {
        let mut command = f.start(id);
        if replacing {
            command.args(["--replaces", "old"]);
        }
        command
    };
    if replacing {
        assert!(f.start("old").output().unwrap().status.success());
    }
    let failed = start("failed")
        .env("AGENT_SESSION_FAKE_TMUX_FAIL", "new-session")
        .env("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1")
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let barrier = f.dir.path().join("barrier");
    fs::create_dir(&barrier).unwrap();
    let wrapper = f.dir.path().join("paused-tmux");
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};
    fs::write(
        &wrapper,
        format!(
            r#"#!/bin/sh
if [ "$1" = new-session ]; then
  : > "$ADMISSION_BARRIER/ready"
  attempts=0
  while [ -d "$ADMISSION_BARRIER" ] && [ "$attempts" -lt 1000 ]; do
    attempts=$((attempts + 1))
    sleep 0.01
  done
  exit 42
fi
exec {} "$@"
"#,
            shell_words::quote(&f.tmux.to_string_lossy())
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    // A dedicated process group bounds the paused subprocess and is reaped
    // on every assertion path, including a failure before cancellation.
    struct PausedCreate(Child);
    impl Drop for PausedCreate {
        fn drop(&mut self) {
            // SAFETY: the unreaped child owns the process group created below.
            unsafe {
                libc::kill(-(self.0.id() as i32), libc::SIGKILL);
            }
            let _ = self.0.wait();
        }
    }
    let mut command = start("cancelled");
    command
        .env("AGENT_SESSION_TMUX_BIN", &wrapper)
        .env("ADMISSION_BARRIER", &barrier)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut cancelled = PausedCreate(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !barrier.join("ready").exists() {
        assert!(cancelled.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        f.dir
            .path()
            .join("state/sessions/cancelled/session.json")
            .is_file()
    );
    let attempts = f.starts();
    let blocked = start("blocked").output().unwrap();
    refused_at(&envelope(&blocked), 1 + usize::from(replacing), 1);
    assert_eq!(f.starts(), attempts, "refusal must precede runtime launch");
    assert!(!f.dir.path().join("state/sessions/blocked").exists());
    drop(cancelled);
    assert_eq!(f.capacity()["active_sessions"], usize::from(replacing));
    let output = start("replacement").output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn admission_stopped_resume_is_refused_without_changing_incarnation() {
    let f = Fixture::new(Some(1));
    let active = f.start("active").output().unwrap();
    assert!(active.status.success(), "{active:?}");
    write_resumable_session_record_with_agent_bin(
        &f.dir.path().join("state"),
        "stopped",
        "claude",
        "hs-claude-stopped",
        f.dir.path(),
        &["--resume", "resume-session-id"],
        Some(&f.provider),
    );
    fs::write(f.log.with_extension("log.killed"), "hs-claude-stopped\n").unwrap();
    // Model a stopped, never-launched recoverable runtime. A successful resume
    // replaces that stopped tmux identity, as in the shared resume fixtures.
    let tmux = f.dir.path().join("resume-tmux");
    fs::write(
        &tmux,
        format!(
            r#"#!/bin/sh
if [ "$1" = new-session ]; then : > "$AGENT_SESSION_FAKE_TMUX_LOG.killed"; fi
exec {} "$@"
"#,
            shell_words::quote(&f.tmux.to_string_lossy())
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
    let record = f.dir.path().join("state/sessions/stopped/session.json");
    let before = fs::read(&record).unwrap();
    let resumed = f
        .command()
        .env("AGENT_SESSION_TMUX_BIN", &tmux)
        .args(["resume", "stopped", "--format", "json"])
        .output()
        .unwrap();
    assert!(!resumed.status.success(), "resume exceeded capacity");
    refused(&envelope(&resumed));
    assert_eq!(fs::read(record).unwrap(), before);
    assert_eq!(f.starts(), 1);
    let already_active = f
        .command()
        .args(["resume", "active", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        already_active.status.success(),
        "already-running resume must not reserve another slot"
    );
    assert_eq!(f.starts(), 1);
}

#[test]
fn admission_zero_and_invalid_settings_do_not_launch() {
    let f = Fixture::new(Some(0));
    let output = f.start("zero").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let value = envelope(&output);
    assert_eq!(value["error"]["code"], "session-capacity-exceeded");
    assert_eq!(
        value["error"]["details"],
        json!({"max_active_sessions":0,"active_sessions":0,"unknown_sessions":0,"retryable":true,"next_action":"wait-for-capacity","recovery":{"kind":"wait","condition":"active_sessions_below_limit","safe_to_retry":true}})
    );
    fs::write(
        f.dir.path().join("state/admission.json"),
        r#"{"max_active_sessions":-1}"#,
    )
    .unwrap();
    let invalid = f.start("invalid").output().unwrap();
    assert_eq!(invalid.status.code(), Some(65));
    assert_eq!(
        envelope(&invalid)["error"]["code"],
        "session-admission-config-invalid"
    );
    assert_eq!(envelope(&invalid)["error"]["details"]["retryable"], false);
    assert_eq!(
        envelope(&invalid)["error"]["details"]["next_action"],
        "repair-admission-config"
    );
    assert_eq!(f.starts(), 0);
    assert!(!f.dir.path().join("state/sessions/zero").exists());
    assert!(!f.dir.path().join("state/sessions/invalid").exists());
}

#[test]
fn admission_corrupt_occupancy_refuses_without_exposing_local_paths() {
    let f = Fixture::new(Some(1));
    let record_dir = f.dir.path().join("state/sessions/diagnostic-path-sentinel");
    fs::create_dir_all(&record_dir).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&record_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(record_dir.join("session.json"), "{").unwrap();
    let diagnose = f
        .command()
        .args(["diagnose", "--format", "json"])
        .output()
        .unwrap();
    let start = f.start("refused").output().unwrap();
    for output in [diagnose, start] {
        for stream in [&output.stdout, &output.stderr] {
            let rendered = String::from_utf8_lossy(stream);
            assert!(
                !rendered.contains("diagnostic-path-sentinel"),
                "diagnostics must not expose the local record path"
            );
            assert!(
                !rendered.contains(f.dir.path().to_str().unwrap()),
                "diagnostics must not expose the local state root"
            );
        }
        assert_eq!(output.status.code(), Some(1));
        let error = envelope(&output)["error"].clone();
        assert_eq!(error["code"], "session-admission-state-unavailable");
        assert_eq!(error["details"]["retryable"], true);
        assert_eq!(error["details"]["next_action"], "retry-admission");
    }
    assert_eq!(f.starts(), 0);
    assert!(!f.dir.path().join("state/sessions/refused").exists());
}

#[test]
fn review_probe_restart_helper_survival() {
    let f = Fixture::new(Some(1));
    let output = f.start("seed").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let real = f.dir.path().join("tmux-real-review");
    fs::rename(&f.tmux, &real).unwrap();
    let marker = f.dir.path().join("review-helper-pid");
    let release = f.dir.path().join("review-helper-release");
    let completed = f.dir.path().join("review-helper-completed");
    fs::write(&f.tmux, format!(
        "#!/bin/sh\nif [ \"$1\" = has-session ]; then echo $$ > {}; while [ ! -f {} ]; do sleep 0.01; done; echo completed > {}; fi\nexec {} \"$@\"\n",
        shell_words::quote(marker.to_str().unwrap()),
        shell_words::quote(release.to_str().unwrap()),
        shell_words::quote(completed.to_str().unwrap()),
        shell_words::quote(real.to_str().unwrap()),
    )).unwrap();
    fs::set_permissions(&f.tmux, fs::Permissions::from_mode(0o755)).unwrap();
    // Startup can run liveness probes both before and after the listener binds.
    let (daemon, _) = f.spawn_serve();
    let deadline = Instant::now() + Duration::from_secs(5);
    let pid: libc::pid_t = loop {
        if let Some(pid) = fs::read_to_string(&marker)
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
        {
            break pid;
        }
        assert!(
            Instant::now() < deadline,
            "real restart helper did not start"
        );
        thread::sleep(Duration::from_millis(2));
    };
    // SAFETY: the marker was written by this fixture's tmux helper.
    let group = unsafe { libc::getpgid(pid) };
    assert!(group > 0, "startup helper exited before shutdown");
    let daemon_pid = daemon.id();
    assert_ne!(group, daemon_pid);
    let lease = daemon.helper_lease(group, pid);
    drop(daemon);
    let stopped = lease.try_lock().is_ok();
    fs::write(release, []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    while !completed.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    let survived = completed.exists();
    if !stopped {
        // SAFETY: stop the still-live test-owned helper group on regression.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    }
    assert_eq!(
        survived, false,
        "real restart helper {pid} in group {group} survived daemon {daemon_pid} teardown and wrote after drop"
    );
    assert!(
        stopped,
        "startup helper still held its writer lease after drop"
    );
}
