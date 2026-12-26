use super::*;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use std::{fs, process::Command, time::Duration};

fn record(config_dir: Option<&str>) -> SessionRecord {
    let mut runtime = json!({
        "kind":"tmux", "tmux_session":"config-dir-fixture", "generation":1,
        "started_at":"2030-01-01T00:00:00Z", "launch_id":"first-runtime"
    });
    if let Some(dir) = config_dir {
        runtime[crate::AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY] = json!(dir);
    }
    serde_json::from_value(json!({
        "schema_version":crate::SESSION_DOCUMENT_VERSION, "id":"config-dir-fixture", "agent":"claude",
        "mode":"interactive", "cwd":"/workspace/project", "tmux_session":"config-dir-fixture",
        "created_at":"2030-01-01T00:00:00Z", "updated_at":"2030-01-01T00:00:00Z",
        "runtime":runtime
    }))
    .unwrap()
}

/// The Claude idle probe reads the registry of the record's config dir, or the
/// default registry without one. The pane must resolve the same directory even
/// when the tmux server's global environment carries another one.
#[test]
fn claude_pane_config_dir_comes_only_from_the_session_record() {
    let lock = GlobalStateLock::new();
    let _clear: Vec<_> = provider_facts::CLAUDE_KEYS
        .iter()
        .map(|key| EnvGuard::remove(&lock, key))
        .collect();
    let Some(tmux) = crate::binary_on_path("tmux") else {
        eprintln!("tmux unavailable; skipping pane environment fixture");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    struct Server {
        tmux: std::path::PathBuf,
        socket: std::path::PathBuf,
        _socket_dir: nils_test_support::tempdir::ScopedTempDir,
    }
    impl Drop for Server {
        fn drop(&mut self) {
            let mut command = Command::new(&self.tmux);
            command.arg("-S").arg(&self.socket).arg("kill-server");
            let _ = output(command, Duration::from_secs(5));
        }
    }
    let (socket_dir, socket) = nils_test_support::short_socket_path("tmux.sock");
    let server = Server {
        tmux: tmux.clone(),
        socket,
        _socket_dir: socket_dir,
    };
    // The server keeps the starting client's CLAUDE_CONFIG_DIR as global env.
    assert!(
        Command::new(&tmux)
            .args(["-f", "/dev/null", "-S"])
            .arg(&server.socket)
            .args(["new-session", "-d", "-s", "seed"])
            .arg(&tmux)
            .arg("-S")
            .arg(&server.socket)
            .args(["wait-for", "seed-hold"])
            .env("CLAUDE_CONFIG_DIR", "/server/other-account")
            .output()
            .unwrap()
            .status
            .success()
    );
    for (case, config_dir, expected) in [
        ("none", None, "unset"),
        (
            "record",
            Some("/accounts/session-root"),
            "/accounts/session-root",
        ),
    ] {
        let record = record(config_dir);
        fs::create_dir_all(tmp.path().join("sessions").join(&record.id)).unwrap();
        let gate = tmp.path().join("gate");
        let broker_gate = tmp.path().join("broker-gate");
        fs::write(&gate, "").unwrap();
        fs::write(&broker_gate, "").unwrap();
        let observed = tmp.path().join(format!("config-dir-{case}"));
        let ready = format!("config-dir-ready-{case}");
        let mut command = Command::new(&tmux);
        command
            .arg("-S")
            .arg(&server.socket)
            .args(["new-session", "-d", "-s"])
            .arg(format!("config-dir-{case}"));
        crate::add_runtime_tmux_environment(&mut command, tmp.path(), &record).unwrap();
        command
            .args(["sh", "-c", crate::HELD_LAUNCH_SCRIPT, "fixture"])
            .arg(&gate)
            .arg(&broker_gate)
            .arg(tmp.path().join("heartbeat"))
            .arg(tmp.path().join("capability"))
            .args(["first-runtime", "1", "/usr/bin/true"])
            .args([
                "sh",
                "-c",
                "printf %s \"${CLAUDE_CONFIG_DIR-unset}\" > \"$1\"; \"$2\" -S \"$3\" wait-for -S \"$4\"; exec sleep 10",
                "fixture",
            ])
            .arg(&observed)
            .arg(&tmux)
            .arg(&server.socket)
            .arg(&ready);
        assert!(
            output(command, Duration::from_secs(30))
                .unwrap()
                .status
                .success()
        );
        let mut wait = Command::new(&tmux);
        wait.arg("-S")
            .arg(&server.socket)
            .arg("wait-for")
            .arg(&ready);
        assert!(
            output(wait, Duration::from_secs(30))
                .unwrap()
                .status
                .success(),
            "case={case}"
        );
        assert_eq!(
            fs::read_to_string(&observed).unwrap(),
            expected,
            "case={case}"
        );
    }
}

fn launched_config_dir(
    agent: &str,
    runtime_extra: Value,
    record_extra: Value,
    variable: &str,
) -> Option<String> {
    let tmp = tempfile::tempdir().unwrap();
    let mut runtime = json!({
        "kind":"tmux", "tmux_session":"launch-dir-fixture", "generation":1,
        "started_at":"2030-01-01T00:00:00Z", "launch_id":"first-runtime"
    });
    // `RuntimeInfo::extra` is flattened, so those keys sit beside the runtime
    // fields instead of under an `extra` object.
    for (key, value) in runtime_extra.as_object().expect("runtime extra object") {
        runtime[key.as_str()] = value.clone();
    }
    let mut document = json!({
        "schema_version":crate::SESSION_DOCUMENT_VERSION, "id":"launch-dir-fixture", "agent":agent,
        "mode":"interactive", "cwd":"/workspace/project", "tmux_session":"launch-dir-fixture",
        "created_at":"2030-01-01T00:00:00Z", "updated_at":"2030-01-01T00:00:00Z",
        "runtime":runtime
    });
    for (key, value) in record_extra.as_object().expect("record extra object") {
        document[key.as_str()] = value.clone();
    }
    let record: SessionRecord = serde_json::from_value(document).unwrap();
    fs::create_dir_all(tmp.path().join("sessions").join(&record.id)).unwrap();
    let mut command = Command::new("tmux");
    crate::add_runtime_tmux_environment(&mut command, tmp.path(), &record).unwrap();
    command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .find(|arg| arg.starts_with(&format!("{variable}=")))
        .map(|arg| arg[format!("{variable}=").len()..].to_string())
}

/// A directory recorded on the record is what the pane runs in: a launch
/// profile keeps the root it declared and a Codex session keeps its recorded
/// root. Neither of these may move because an account binding exists.
#[test]
fn launch_config_dir_leaves_launch_profiles_and_codex_unchanged() {
    let lock = GlobalStateLock::new();
    let _clear: Vec<_> = provider_facts::CLAUDE_KEYS
        .iter()
        .map(|key| EnvGuard::remove(&lock, key))
        .collect();
    assert_eq!(
        launched_config_dir(
            "claude",
            json!({
                "agent_profile":"fixture-profile",
                "agent_profile_provider_config_dir":"/accounts/fixture-profile",
            }),
            json!({}),
            "CLAUDE_CONFIG_DIR",
        )
        .as_deref(),
        Some("/accounts/fixture-profile")
    );
    assert_eq!(
        launched_config_dir(
            "codex",
            json!({"agent_profile_provider_config_dir":"/accounts/fixture-codex"}),
            json!({}),
            "CODEX_HOME",
        )
        .as_deref(),
        Some("/accounts/fixture-codex")
    );
}

/// Creation refuses a launch profile beside a Claude account, but an account
/// switch has no such check, so a profile can meet a binding after the fact.
/// A profile that recorded no provider directory must still reach the bound
/// account's directory: with no directory at all, the relaunched provider runs
/// on the host login instead of on the account the record names.
#[test]
fn launch_config_dir_lets_a_directory_less_profile_follow_its_binding() {
    let lock = GlobalStateLock::new();
    let _clear: Vec<_> = provider_facts::CLAUDE_KEYS
        .iter()
        .map(|key| EnvGuard::remove(&lock, key))
        .collect();
    assert_eq!(
        launched_config_dir(
            "claude",
            json!({"agent_profile":"fixture-profile"}),
            json!({"claude_account_binding": {
                "schema_version": "agent-session.claude-account-binding.v1",
                "selected_account": "beta",
                "selection_source": "explicit",
                "revision": 1,
                "state": "bound",
                "applied_runtime_id": "first-runtime",
                "config_dir": "/accounts/beta",
                "unanswered_input": [],
                "updated_at": "2030-01-01T00:00:00Z",
            }}),
            "CLAUDE_CONFIG_DIR",
        )
        .as_deref(),
        Some("/accounts/beta")
    );
}
