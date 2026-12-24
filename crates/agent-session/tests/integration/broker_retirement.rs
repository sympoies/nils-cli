use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::Command;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::cli::{fake_agent, fake_tmux, run, write_resumable_session_record_with_agent_bin};

#[test]
fn operator_retirement_then_resume_preserves_the_provider_conversation() {
    // Capability recovery stamps the registry; its heartbeat file may be gone.
    let epoch = jiff::Timestamp::now().as_second() - 1200;
    retire_then_resume(|registry, _| registry["heartbeat_epoch"] = json!(epoch));
}

#[test]
fn operator_retirement_recovers_a_normally_started_session() {
    retire_then_resume(|registry, heartbeat| {
        // The registration of a normal start; its beats reach only the file.
        assert_eq!(registry["state"], "ready");
        assert_eq!(registry["heartbeat_epoch"], 0);
        let epoch = jiff::Timestamp::now().as_second() - 1200;
        fs::create_dir_all(heartbeat.parent().unwrap()).unwrap();
        fs::write(heartbeat, format!("prior-runtime:{epoch}\n")).unwrap();
        fs::set_permissions(heartbeat, fs::Permissions::from_mode(0o600)).unwrap();
    });
}

/// Retire and resume a stopped runtime whose broker the launch path registered.
/// `age` receives that broker row and the session's heartbeat path.
fn retire_then_resume(age: impl FnOnce(&mut Value, &Path)) {
    let tmp = tempfile::tempdir().unwrap();
    let state_dir = tmp.path().join("state");
    let cwd = tmp.path().join("repo");
    fs::create_dir(&cwd).unwrap();
    let (tmux, tmux_log) = fake_tmux(tmp.path());
    let agent = fake_agent(tmp.path(), "claude");
    let session = write_resumable_session_record_with_agent_bin(
        &state_dir,
        "recoverable",
        "claude",
        "hs-claude-recoverable",
        &cwd,
        &["--resume", "resume-session-id"],
        Some(&agent),
    );
    let path = session.join("session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["runtime"]["launch_id"] = json!("prior-runtime");
    record
        .as_object_mut()
        .unwrap()
        .remove("tmux_runtime_never_launched");
    let mut identity = json!({"launch_id":"prior-runtime","session_id":"$7","pane_id":"%7","pane_pid":i32::MAX,"process_group_id":i32::MAX});
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let ns = fs::metadata("/proc/self/ns/pid").unwrap();
        identity["pid_namespace"] = json!({"device":ns.dev(),"inode":ns.ino(),"boot_id":fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap().trim()});
    }
    #[cfg(target_os = "macos")]
    {
        let boot = Command::new("/usr/sbin/sysctl")
            .args(["-n", "kern.bootsessionuuid"])
            .output()
            .unwrap();
        assert!(boot.status.success());
        identity["macos_boot_id"] = json!(
            String::from_utf8(boot.stdout)
                .unwrap()
                .trim()
                .to_ascii_lowercase()
        );
    }
    record["delete_tmux_identity"] = identity.clone();
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let context = agent_session::CliContext {
        state_dir: state_dir.clone(),
        host: None,
    };
    let persisted = agent_session::load_session_record(&context, "recoverable").unwrap();
    agent_session::coordination::provision(&context, &persisted).unwrap();
    let registry_path = state_dir.join("coordination/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&registry_path).unwrap()).unwrap();
    age(
        &mut registry["brokers"]["recoverable"],
        &nils_common::coordination_projection::heartbeat_path(&state_dir, "recoverable"),
    );
    fs::write(&registry_path, serde_json::to_vec(&registry).unwrap()).unwrap();
    let state_arg = state_dir.to_str().unwrap();
    let tmux_arg = tmux.to_str().unwrap();
    let envs = [
        ("AGENT_SESSION_FAKE_TMUX_LOG", tmux_log.to_str().unwrap()),
        ("AGENT_SESSION_FAKE_TMUX_HAS_SESSION", "0"),
    ];
    let retire = |mode: &str| {
        run(
            tmp.path(),
            &[
                "--state-dir",
                state_arg,
                "broker",
                "retire-stopped",
                "--session",
                "recoverable",
                "--incarnation",
                "prior-runtime",
                "--generation",
                "1",
                "--idempotency-key",
                "resume-retirement",
                "--tmux-bin",
                tmux_arg,
                mode,
                "--format",
                "json",
            ],
            &envs,
        )
    };
    let preview = retire("--dry-run");
    assert_eq!(preview.code, 0, "{}", preview.stdout_text());
    let preview = preview.stdout_json()["data"].clone();
    let failed: Vec<_> = preview["proofs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|proof| proof["passed"] != true)
        .map(|proof| proof["step"].clone())
        .collect();
    assert_eq!(failed, Vec::<Value>::new());
    assert_eq!(preview["eligible"], true);
    let retired = retire("--apply");
    assert_eq!(retired.code, 0, "{}", retired.stdout_text());
    let resumed = run(
        tmp.path(),
        &[
            "--state-dir",
            state_arg,
            "resume",
            "recoverable",
            "--tmux-bin",
            tmux_arg,
            "--format",
            "json",
        ],
        &envs,
    );
    assert_eq!(resumed.code, 0, "{}", resumed.stdout_text());
    assert_eq!(resumed.stdout_json()["data"]["status"], "running");
    let after: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(after["runtime"]["generation"], 2);
    assert_eq!(
        after["provider_resume"]["session_id"],
        record["provider_resume"]["session_id"]
    );
}
