//! Session mode contract (`docs/specs/serve-session-modes-v1.md`): the host
//! capability, create admission, the host default and the per-session
//! projection, through HTTP and the CLI.
#[path = "session_mode/claude_settings.rs"]
mod claude_settings;

use super::cli::{fake_agent, fake_tmux, tmux_calls};
use super::daemon_teardown::{Daemon, TmuxGroups};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TOKEN: &str = "fixture-token";
const CONVERSATION: &str = "00000000-0000-4000-8000-000000000011";
/// An agy that passes the capability probe.
const AGY: &str = "[ \"$1\" = acp ] && { echo '  --stdio  x' >&2; exit 0; }\necho 'agy 1.5.32'";

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    tmux: PathBuf,
    log: PathBuf,
    provider: PathBuf,
    agy: PathBuf,
}

struct Serve {
    _daemon: Daemon,
    base: String,
}

impl Fixture {
    fn new() -> Self {
        Self::with_agy(AGY)
    }

    fn with_agy(agy_body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (tmux, log) = fake_tmux(&root);
        let provider = fake_agent(&root, "provider");
        let agy = root.join("agy");
        fs::write(&agy, format!("#!/bin/sh\n{agy_body}\n")).unwrap();
        fs::set_permissions(&agy, fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["bin", "state", "home", "tmp", "work", "home/.claude-work"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        crate::install_launch_tools(&root.join("bin"));
        Self {
            _dir: dir,
            root,
            tmux,
            log,
            provider,
            agy,
        }
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn configure(&self, command: &mut Command) {
        command
            .current_dir(&self.root)
            .args(["--host", "example-host"])
            .env("AGENT_SESSION_MACHINE", "example-host")
            .env("AGENT_SESSION_CLAUDE_BIN", &self.provider)
            .env("AGENT_SESSION_CODEX_BIN", &self.provider)
            .env("AGENT_SESSION_AGY_BIN", &self.agy)
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &self.log)
            .env("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "25")
            .env("AGENT_SESSION_FAKE_TMUX_ABSENT_AFTER_KILL", "1")
            .env("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1")
            .stdin(Stdio::null());
    }

    /// The CLI with only fixture environment, so a launch is reproducible.
    fn cli(&self, args: &[&str]) -> (i32, Value) {
        let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
        command
            .env_clear()
            .env("PATH", self.root.join("bin"))
            .env("HOME", self.root.join("home"))
            .env("AGENT_HOME", self.root.join("agent-home"))
            .env("TMPDIR", self.root.join("tmp"))
            .env("XDG_RUNTIME_DIR", &self.root)
            .env("AGENT_SESSION_TMUX_BIN", &self.tmux)
            .arg("--state-dir")
            .arg(self.state());
        self.configure(&mut command);
        let output = command.args(args).output().unwrap();
        (
            output.status.code().unwrap(),
            serde_json::from_slice(&output.stdout).unwrap_or(Value::Null),
        )
    }

    fn start(&self, extra: &[&str]) -> (i32, Value) {
        let work = self.root.join("work");
        let mut args = vec!["start", "--format", "json", "--cwd", work.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.cli(&args)
    }

    fn serve(&self) -> Serve {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let tmux = TmuxGroups::new(&self.root, &self.tmux);
        let profiles = json!([{"id":"work","label":"Work","agent":"claude",
            "agent_bin":self.provider,"provider_config_dir":self.root.join("home/.claude-work")}]);
        let mut command = crate::serve_fixture::command(
            &self.root,
            nils_test_support::bin::resolve("agent-session"),
            &self.state(),
            &tmux.bin,
            |command| {
                self.configure(command);
                command
                    .env("AGENT_SESSION_LAUNCH_PROFILES", profiles.to_string())
                    .args(["--bind", &addr.to_string(), "--token", TOKEN])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
            },
        );
        let daemon = Daemon::spawn(&mut command, tmux);
        let base = format!("http://{addr}");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !client()
            .get(format!("{base}/healthz"))
            .send()
            .is_ok_and(|response| response.status().is_success())
        {
            assert!(!daemon.exited().unwrap(), "daemon exited");
            assert!(Instant::now() < deadline, "daemon did not answer /healthz");
            thread::sleep(Duration::from_millis(20));
        }
        Serve {
            _daemon: daemon,
            base,
        }
    }

    fn set_claude_default(&self, mode: &str) {
        fs::write(
            self.state().join("session-modes.json"),
            json!({"claude_default": mode}).to_string(),
        )
        .unwrap();
    }

    fn launches(&self) -> usize {
        tmux_calls(&self.log)
            .iter()
            .filter(|args| args.first().is_some_and(|a| a == "new-session"))
            .count()
    }

    /// Everything a create could leave behind: records, locks and journals.
    fn durable_paths(&self) -> BTreeSet<PathBuf> {
        fn walk(dir: &Path, out: &mut BTreeSet<PathBuf>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                out.insert(entry.path());
                if entry.path().is_dir() {
                    walk(&entry.path(), out);
                }
            }
        }
        let mut out = BTreeSet::new();
        for name in ["sessions", "session-locks", "lifecycle"] {
            walk(&self.state().join(name), &mut out);
        }
        out
    }

    fn write_record(&self, id: &str, agent: &str, mode: &str) {
        let dir = self.state().join("sessions").join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.json"),
            json!({"schema_version":"agent-session.session.v1","id":id,"agent":agent,"mode":mode,
                "cwd":self.root.join("work"),"tmux_session":format!("hs-{agent}-{id}"),
                "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z",
                "runtime":{"kind":"tmux","tmux_session":format!("hs-{agent}-{id}"),
                    "launch_id":format!("{id}-launch"),"generation":1,
                    "started_at":"2026-01-01T00:00:00Z"}})
            .to_string(),
        )
        .unwrap();
    }

    fn write_claude_history(&self) {
        let dir = self.root.join("home/.claude/projects/project");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{CONVERSATION}.jsonl")),
            format!(
                "{}\n",
                json!({"sessionId":CONVERSATION,"cwd":self.root.join("work"),"type":"user",
                    "message":{"role":"user","content":"synthetic"}})
            ),
        )
        .unwrap();
    }
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

impl Serve {
    fn get(&self, route: &str) -> Value {
        client()
            .get(format!("{}{route}", self.base))
            .bearer_auth(TOKEN)
            .send()
            .unwrap()
            .json()
            .unwrap()
    }

    fn create(&self, body: Value) -> (u16, Value) {
        let response = client()
            .post(format!("{}/sessions", self.base))
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
            .unwrap();
        (response.status().as_u16(), response.json().unwrap())
    }

    fn session_modes(&self) -> Value {
        self.get("/sessions")["data"]["capabilities"]["session_modes"].clone()
    }
}

fn claude_modes(default: Value) -> Value {
    json!({"default":default,"modes":[
        {"id":"terminal","supported":true},
        {"id":"structured","supported":false,"reason_code":"structured-not-available"}]})
}

fn agy_modes() -> Value {
    json!({"default":"structured","modes":[
        {"id":"terminal","supported":false,"reason_code":"terminal-not-supported"},
        {"id":"structured","supported":true}]})
}

#[test]
fn session_modes_lists_claude_and_agy_and_omits_codex() {
    let fixture = Fixture::new();
    let serve = fixture.serve();
    let data = serve.get("/sessions")["data"].clone();
    assert_eq!(
        data["capabilities"]["session_modes"],
        json!({"claude":claude_modes(json!("terminal")),"agy":agy_modes()})
    );
    assert_eq!(
        data["agent_profiles"][0]["session_modes"],
        json!({"default":"terminal","modes":[
            {"id":"terminal","supported":true},
            {"id":"structured","supported":false,"reason_code":"profile-not-supported"}]})
    );
    drop(serve);

    for (agy, reason) in [
        ("exit 3", "provider-cli-missing"),
        ("echo 'agy 1.5.31'", "provider-cli-unsupported-version"),
        ("echo 'agy 1.5.32'", "provider-cli-check-failed"),
    ] {
        let fixture = Fixture::with_agy(agy);
        assert_eq!(
            fixture.serve().session_modes()["agy"],
            json!({"default":null,"modes":[
                {"id":"terminal","supported":false,"reason_code":"terminal-not-supported"},
                {"id":"structured","supported":false,"reason_code":reason}]}),
            "{reason}"
        );
    }
}

#[test]
fn a_refused_session_mode_leaves_no_record_lock_journal_or_tmux_session() {
    let fixture = Fixture::new();
    fixture.write_claude_history();
    let serve = fixture.serve();
    let work = fixture.root.join("work");
    let before = fixture.durable_paths();
    let unsupported = |reason: &str| (422, "session-mode-unsupported", json!(reason));
    for (body, (status, code, reason)) in [
        (
            json!({"agent":"agy","cwd":work,"session_mode":"terminal"}),
            unsupported("terminal-not-supported"),
        ),
        (
            json!({"agent":"claude","cwd":work,"session_mode":"structured"}),
            unsupported("structured-not-available"),
        ),
        (
            json!({"agent":"claude","cwd":work,"agent_profile":"work","session_mode":"structured"}),
            unsupported("profile-not-supported"),
        ),
        (
            json!({"agent":"claude","provider_resume_id":CONVERSATION,"session_mode":"structured"}),
            (422, "session-mode-resume-unsupported", Value::Null),
        ),
        (
            json!({"agent":"codex","cwd":work,"session_mode":"terminal"}),
            (400, "session-mode-not-selectable", Value::Null),
        ),
        (
            json!({"agent":"claude","cwd":work,"session_mode":"tui"}),
            (400, "invalid-session-mode", Value::Null),
        ),
    ] {
        let (actual, response) = serve.create(body.clone());
        assert_eq!(response["error"]["code"], code, "{body}: {response}");
        assert_eq!(actual, status, "{body}: {response}");
        assert_eq!(
            response["error"]["details"]["reason_code"], reason,
            "{body}"
        );
    }
    for (agent, mode, code) in [
        ("agy", "terminal", "session-mode-unsupported"),
        ("claude", "structured", "session-mode-unsupported"),
        ("codex", "terminal", "session-mode-not-selectable"),
        ("claude", "tui", "invalid-session-mode"),
    ] {
        let (_, response) = fixture.start(&["--agent", agent, "--session-mode", mode]);
        assert_eq!(
            response["error"]["code"], code,
            "{agent} {mode}: {response}"
        );
    }
    assert_eq!(fixture.durable_paths(), before);
    assert_eq!(fixture.launches(), 0);
}

#[test]
fn records_report_session_mode_and_derive_it_when_none_is_stored() {
    let fixture = Fixture::new();
    for (id, agent, mode) in [
        ("unstored-claude", "claude", "interactive"),
        ("unstored-agy", "agy", "interactive"),
        ("unstored-codex", "codex", "interactive"),
        ("unstored-run", "claude", "run"),
    ] {
        fixture.write_record(id, agent, mode);
    }
    let serve = fixture.serve();
    let listed = serve.get("/sessions")["data"]["sessions"].clone();
    let (code, cli) = fixture.cli(&["list", "--format", "json"]);
    assert_eq!(code, 0, "{cli}");
    let controls = json!({"images":false,"model_change":false,"account_switch":false,
        "interrupt":true,"permission_answers":false,"resume":true,"restart":false,"clear":false});
    let project = |row: &Value| {
        json!({"mode":row["mode"],"session_mode":row["session_mode"],"terminal":row["terminal"],
            "terminal_input":row["terminal_input"],"session_controls":row["session_controls"]})
    };
    for (id, expected) in [
        (
            "unstored-claude",
            json!({"mode":"interactive","session_mode":"terminal","terminal":null,
                "terminal_input":null,"session_controls":null}),
        ),
        (
            "unstored-agy",
            json!({"mode":"interactive","session_mode":"structured","terminal":"none",
                "terminal_input":"read_only","session_controls":controls}),
        ),
        (
            "unstored-codex",
            json!({"mode":"interactive","session_mode":null,"terminal":null,
                "terminal_input":null,"session_controls":null}),
        ),
        (
            "unstored-run",
            json!({"mode":"run","session_mode":null,"terminal":null,
                "terminal_input":null,"session_controls":null}),
        ),
    ] {
        let find = |rows: &Value| {
            rows.as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .cloned()
                .unwrap_or_else(|| panic!("missing {id}: {rows}"))
        };
        assert_eq!(project(&find(&listed)), expected, "list route {id}");
        assert_eq!(project(&find(&cli["data"])), expected, "list command {id}");
    }
}

#[test]
fn the_host_default_switches_both_ways_and_imports_and_profiles_stay_on_terminal() {
    let fixture = Fixture::new();
    fixture.write_claude_history();
    let serve = fixture.serve();
    let work = fixture.root.join("work");
    let created = |body: Value| {
        let (status, response) = serve.create(body.clone());
        assert_eq!(status, 200, "{body}: {response}");
        assert_eq!(
            response["data"]["session"]["session_mode"], "terminal",
            "{body}: {response}"
        );
        response["data"]["session"]["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let existing = created(json!({"agent":"claude","cwd":work}));
    let record: Value = serde_json::from_slice(
        &fs::read(
            fixture
                .state()
                .join("sessions")
                .join(&existing)
                .join("session.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(record["session_mode"], "terminal", "written at creation");
    assert_eq!(record["mode"], "interactive");

    fixture.set_claude_default("structured");
    assert_eq!(serve.session_modes()["claude"], claude_modes(Value::Null));
    let before = fixture.durable_paths();
    let (status, response) = serve.create(json!({"agent":"claude","cwd":work}));
    assert_eq!(status, 422, "{response}");
    assert_eq!(
        response["error"]["details"]["reason_code"],
        "structured-not-available"
    );
    let (_, response) = fixture.start(&["--agent", "claude"]);
    assert_eq!(
        response["error"]["code"], "session-mode-unsupported",
        "{response}"
    );
    assert_eq!(fixture.durable_paths(), before, "refused defaults");
    let rows = serve.get("/sessions")["data"]["sessions"].clone();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == existing.as_str())
        .unwrap_or_else(|| panic!("missing {existing}: {rows}"));
    assert_eq!(row["session_mode"], "terminal");
    created(json!({"agent":"claude","provider_resume_id":CONVERSATION}));
    created(json!({"agent":"claude","cwd":work,"agent_profile":"work"}));
    created(json!({"agent":"claude","cwd":work,"session_mode":"terminal"}));

    fixture.set_claude_default("terminal");
    assert_eq!(
        serve.session_modes()["claude"],
        claude_modes(json!("terminal"))
    );
    created(json!({"agent":"claude","cwd":work}));
    let (code, response) = fixture.start(&["--agent", "claude"]);
    assert_eq!(code, 0, "{response}");
    assert_eq!(response["data"]["session_mode"], "terminal");

    fs::write(fixture.state().join("session-modes.json"), "{").unwrap();
    assert_eq!(serve.session_modes()["claude"], claude_modes(Value::Null));
    let (status, response) = serve.create(json!({"agent":"claude","cwd":work}));
    assert_eq!(status, 422, "{response}");
    assert_eq!(response["error"]["code"], "session-mode-config-invalid");
    created(json!({"agent":"claude","cwd":work,"session_mode":"terminal"}));
    // Creates that do not use the setting are not affected by a broken one.
    created(json!({"agent":"claude","cwd":work,"agent_profile":"work"}));
}

/// The environment pairs and provider arguments of the Claude launch, with
/// fixture-specific values named. The pane wrapper script is not part of it.
fn claude_launch(fixture: &Fixture, id: &str) -> Vec<String> {
    let record: Value = serde_json::from_slice(
        &fs::read(
            fixture
                .state()
                .join("sessions")
                .join(id)
                .join("session.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let launch = record["runtime"]["launch_id"].as_str().unwrap();
    let conversation = record["provider_resume"]["session_id"].as_str().unwrap();
    let argv = tmux_calls(&fixture.log)
        .into_iter()
        .find(|args| args.first().is_some_and(|a| a == "new-session"))
        .expect("launch");
    let command = argv.iter().position(|a| a == "--").unwrap();
    let provider = argv
        .iter()
        .position(|a| a == "agent-session-interactive")
        .unwrap();
    let environment = argv[..command]
        .windows(2)
        .filter(|pair| pair[0] == "-e")
        .map(|pair| pair[1].clone());
    environment
        .chain(argv[provider..].iter().cloned())
        .map(|value| {
            if value.starts_with("TMPDIR=") {
                return "TMPDIR=<tmp>".to_string();
            }
            value
                .replace(
                    nils_test_support::bin::resolve("agent-session")
                        .to_str()
                        .unwrap(),
                    "<agent-session>",
                )
                .replace(fixture.root.to_str().unwrap(), "<root>")
                .replace(&super::cli::sha256_hex(launch), "<launch-digest>")
                .replace(launch, "<launch>")
                .replace(conversation, "<conversation>")
        })
        .collect()
}

#[test]
fn create_without_session_mode_keeps_the_claude_launch_unchanged() {
    let fixture = Fixture::new();
    let (code, response) = fixture.start(&["--agent", "claude", "--id", "golden"]);
    assert_eq!(code, 0, "{response}");
    assert_eq!(claude_launch(&fixture, "golden"), GOLDEN_CLAUDE_LAUNCH);
}

/// Default managed Claude launch with agent view disabled and inbound messages refused.
const GOLDEN_CLAUDE_LAUNCH: &[&str] = &[
    "AGENT_SESSION_PRIVATE_PROVIDER_ENV=",
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS=",
    "ANTHROPIC_BASE_URL=",
    "ANTHROPIC_API_KEY=",
    "ANTHROPIC_AUTH_TOKEN=",
    "CLAUDE_CODE_DISABLE_AGENT_VIEW=1",
    "TMPDIR=<tmp>",
    "AGENT_SESSION_TOKEN",
    "AGENT_SESSION_RELAY_URL",
    "AGENT_SESSION_RELAY_TOKEN",
    "AGENT_SESSION_RELAY_INGRESS_TOKEN",
    "AGENT_SESSION_CONSOLE_ATTESTED_CREATE_TOKEN",
    "AGENT_CONSOLE_COORDINATION_RELAYS",
    "AGENT_SESSION_ID=golden",
    "AGENT_SESSION_STATE_DIR=<root>/state",
    "AGENT_SESSION_RUNTIME_ID=<launch>",
    "AGENT_SESSION_COORDINATION_MODE=advisory",
    "AGENT_SESSION_CAPABILITY_FILE=<root>/state/sessions/golden/coordination/capability-<launch-digest>",
    "AGENT_SESSION_CHECKPOINT_FILE=<root>/state/sessions/golden/coordination/main-agent-checkpoint-<launch-digest>.json",
    "AGENT_SESSION_ATTENTION_AUTHORITY=hook",
    "CLAUDE_CONFIG_DIR=",
    "CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1",
    "PATH=<root>/bin",
    "CODEX_AUTH_PROFILE_NAMES=",
    "AGENT_RUNTIME_TRUSTED_CLI_ROOT=",
    "AGENT_SESSION_BIN=<agent-session>",
    "agent-session-interactive",
    "<root>/provider",
    "--session-id",
    "<conversation>",
    "--settings",
    r#"{"crossSessionInbound":"refuse"}"#,
];
