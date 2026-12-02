use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use nils_test_support::fixture::Fixture;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

struct Scenario {
    fixture: Fixture,
    tmux: PathBuf,
    agent: PathBuf,
}

impl Scenario {
    fn new() -> Self {
        let fixture = Fixture::new();
        let tmux = fixture.temp_dir().join("tmux");
        let agent = fixture.temp_dir().join("agy");
        executable(
            &tmux,
            "#!/bin/sh\ncase \"$1\" in\n attach-session) exit 0;;\n *) echo 'no server running on fixture socket' >&2; exit 1;;\nesac\n",
        );
        executable(
            &agent,
            "#!/bin/sh\n[ \"$1\" = --version ] && { echo 'agy 1.5.23'; exit 0; }\nprintf ran > provider-ran\nexit 98\n",
        );
        Self {
            fixture,
            tmux,
            agent,
        }
    }

    fn command(&self, args: &[&str]) -> Output {
        self.fixture
            .command(nils_test_support::bin::resolve("agent-session"))
            .env("PATH", "/usr/bin:/bin")
            .env("AGENT_HOME", self.fixture.temp_dir().join("agent-home"))
            .env("AGENT_SESSION_TMUX_BIN", &self.tmux)
            .current_dir(self.fixture.temp_dir())
            .arg("--state-dir")
            .arg(self.fixture.temp_dir().join("state"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn record(&self, socket: Option<&Path>) -> PathBuf {
        let path = self
            .fixture
            .temp_dir()
            .join("state/sessions/fixture/session.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut runtime = json!({
            "kind": "tmux",
            "tmux_session": "hs-agy-fixture",
            "launch_id": "fixture-launch",
            "generation": 1,
            "started_at": "2026-01-01T00:00:00Z"
        });
        if let Some(socket) = socket {
            runtime["agy_acp_socket"] = json!(socket);
        }
        fs::write(
            &path,
            serde_json::to_vec(&json!({
                "schema_version": "agent-session.session.v1",
                "id": "fixture",
                "agent": "agy",
                "mode": "interactive",
                "cwd": self.fixture.temp_dir(),
                "tmux_session": "hs-agy-fixture",
                "created_at": "2026-01-01T00:00:00Z",
                "updated_at": "2026-01-01T00:00:00Z",
                "runtime": runtime
            }))
            .unwrap(),
        )
        .unwrap();
        path
    }
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn error_code(output: &Output) -> Value {
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["error"]["code"].clone()
}

#[test]
fn missing_policy_refuses_before_invoking_the_provider() {
    let f = Scenario::new();
    let output = f.command(&[
        "start",
        "--agent",
        "agy",
        "--agent-bin",
        f.agent.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(error_code(&output), "agy-restricted-policy-unverified");
    assert!(!f.fixture.temp_dir().join("provider-ran").exists());
}

#[test]
fn attach_refuses_an_untrusted_control_socket() {
    let f = Scenario::new();
    let fixture = &f.fixture;
    let runtime = fixture.runtime_dir().join("agent-session");
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = fixture.runtime_dir().join("agent-session/ag-fixture.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o666)).unwrap();
    f.record(Some(&socket));
    let output = f.command(&["attach", "fixture"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "error: agy bridge peer could not be verified"
    );
    assert!(!output.status.success());
}

#[test]
fn attach_refuses_a_missing_runtime_binding() {
    let f = Scenario::new();
    f.record(None);
    let output = f.command(&["attach", "fixture"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "error: agy bridge does not match the managed runtime"
    );
    assert!(!output.status.success());
}

#[test]
fn delete_cannot_abandon_an_unproved_agy_runtime() {
    let f = Scenario::new();
    let record = f.record(None);
    let output = f.command(&["delete", "fixture", "--leave-processes", "--format", "json"]);
    assert_eq!(error_code(&output), "agy-teardown-unproved");
    assert!(record.is_file());
}

fn assert_inherited_config_refused(path: &str, contents: &str) {
    let f = Scenario::new();
    let root = f.fixture.temp_dir();
    let config = root.join(path);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, contents).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    executable(
        &f.agent,
        "#!/bin/sh\nprintf invoked > provider-ran\nprintf 'agy 1.5.22\\n'\n",
    );
    let output = f.command(&[
        "start",
        "--agent",
        "agy",
        "--agent-bin",
        f.agent.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(
        error_code(&output),
        "agy-restricted-config-unverified",
        "inherited configuration at {path} must be refused"
    );
    assert!(
        !root.join("provider-ran").exists(),
        "the version probe must also be withheld"
    );
    let envelope = String::from_utf8_lossy(&output.stdout);
    assert!(!envelope.contains("synthetic-config-canary"));
    assert!(!envelope.contains(root.to_str().unwrap()));
}

#[test]
fn restricted_launch_refuses_workspace_and_home_extensions() {
    for path in [
        ".agents/settings.json",
        "_agent/hooks.json",
        ".gemini/config.json",
        "home/.gemini/config/hooks.json",
        "home/.gemini/config/mcp_config.json",
        "home/.gemini/config/plugins/example/plugin.json",
        "home/.gemini/config/plugins.json",
    ] {
        assert_inherited_config_refused(path, "{}");
    }
}

#[test]
fn restricted_launch_refuses_preapprovals_and_unverified_settings() {
    for settings in [
        r#"{"permissions":{"allow":["write_file(synthetic-config-canary)"]}}"#,
        r#"{"toolPermission":"always-proceed"}"#,
        r#"{"toolPermission":"proceed-in-sandbox"}"#,
        r#"{"agentMode":"accept-edits"}"#,
        r#"{"agentMode":"auto"}"#,
        r#"{"toolPermission":null}"#,
        r#"{"hooks":{}}"#,
        r#"{"mcpServers":{}}"#,
        r#"{"plugins":{}}"#,
        r#"{"unknown":"synthetic-config-canary"}"#,
        r#"{"permissions": {"allow": [], "allow": []}}"#,
        r#"{"permissions": {"allow": 1}}"#,
        r#"{"permissions": "#,
    ] {
        assert_inherited_config_refused("home/.gemini/antigravity-cli/settings.json", settings);
    }
}

#[test]
fn restricted_launch_withholds_input_resume_and_provider_overrides() {
    let f = Scenario::new();
    for (extra, code) in [
        (["--prompt", "fixture prompt"], "agy-send-unsupported"),
        (
            ["--resume", "f9bff36a-8b35-4a34-8be3-706623580c78"],
            "agy-resume-unsupported",
        ),
        (
            ["--agent-arg", "--add-dir"],
            "agy-launch-overrides-unsupported",
        ),
    ] {
        let mut args = vec![
            "start",
            "--agent",
            "agy",
            "--agent-bin",
            f.agent.to_str().unwrap(),
            "--format",
            "json",
        ];
        args.extend(extra);
        assert_eq!(error_code(&f.command(&args)), code);
    }
    assert!(!f.fixture.temp_dir().join("provider-ran").exists());
}

#[test]
fn restricted_launch_refuses_nonrepository_ancestor_configuration() {
    let f = Scenario::new();
    let root = f.fixture.temp_dir();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::create_dir(root.join(".agents")).unwrap();
    executable(
        &f.agent,
        "#!/bin/sh\nprintf invoked > \"$HOME/provider-ran\"\nprintf 'agy 1.5.22\\n'\n",
    );
    let output = f.command(&[
        "start",
        "--agent",
        "agy",
        "--agent-bin",
        f.agent.to_str().unwrap(),
        "--cwd",
        nested.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(error_code(&output), "agy-restricted-config-unverified");
    assert!(!root.join("home/provider-ran").exists());
}
