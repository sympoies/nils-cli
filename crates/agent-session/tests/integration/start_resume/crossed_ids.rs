//! A stale record lock for a vanished ID must not participate in creation.
use super::*;
use pretty_assertions::assert_eq;
use std::process::Stdio;
use std::time::Instant;

const OTHER: &str = "second-source";
const SECOND: &str = "00000000-0000-4000-8000-000000000008";

// Reusing a record ID also exercises the broker's independent replacement
// gate. Provision on this boot with the host's actual process namespace.
fn provision(f: &Fixture, record: &mut Value) {
    let identity = &mut record["delete_tmux_identity"];
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let ns = fs::metadata("/proc/self/ns/pid").unwrap();
        identity["pid_namespace"] = json!({"device":ns.dev(),"inode":ns.ino(),"boot_id":fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap().trim()});
    }
    #[cfg(target_os = "macos")]
    {
        let boot = std::process::Command::new("/usr/sbin/sysctl")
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
    let id = record["id"].as_str().unwrap();
    let dir = f.state.join("sessions").join(id);
    fs::write(dir.join("session.json"), record.to_string()).unwrap();
    let context = agent_session::CliContext {
        state_dir: f.state.clone(),
        host: None,
    };
    let persisted = agent_session::load_session_record(&context, id).unwrap();
    agent_session::coordination::provision(&context, &persisted).unwrap();
}

fn delete_second(f: &Fixture) {
    let dir = f._tmp.path();
    let session = f.state.join("sessions").join(OTHER);
    fs::create_dir_all(&session).unwrap();
    let mut record = f.record.clone();
    record["id"] = json!(OTHER);
    record["tmux_session"] = json!("hs-codex-second-source");
    record["provider_resume"]["session_id"] = json!(SECOND);
    record["provider_resume"]["resume_args"] =
        json!(["resume", SECOND, "--cd", dir, "--no-alt-screen"]);
    record["runtime"] = json!({"kind":"tmux","tmux_session":record["tmux_session"],
        "generation":1,"started_at":"2026-01-01T00:00:00Z","launch_id":"second-launch",
        "agent_profile_provider_config_dir":dir.join("provider")});
    record["codex_account_binding"]["applied_runtime_id"] = json!("second-launch");
    let pid = crate::cli::spawn_test_process_group().pid();
    let raw = format!(
        r#"{{"launch_id":"second-launch","session_id":"$92","pane_id":"%92","pane_pid":{pid},"process_group_id":{pid}}}"#
    );
    record["delete_tmux_identity"] = serde_json::from_str(&raw).unwrap();
    record
        .as_object_mut()
        .unwrap()
        .remove("delete_tmux_prior_identities");
    provision(f, &mut record);
    fs::write(
        rollout(f).with_file_name("second.jsonl"),
        fs::read_to_string(rollout(f))
            .unwrap()
            .replace(THREAD, SECOND),
    )
    .unwrap();
    let out = run(
        dir,
        &[
            "--state-dir",
            f.state.to_str().unwrap(),
            "delete",
            OTHER,
            "--if-stopped",
            "--expected-incarnation",
            "second-launch",
            "--tmux-bin",
            f.tmux.to_str().unwrap(),
            "--format",
            "json",
        ],
        &[
            (
                "AGENT_SESSION_FAKE_TMUX_LOG",
                dir.join("tmux.log").to_str().unwrap(),
            ),
            ("AGENT_SESSION_FAKE_TMUX_ABSENT", "1"),
        ],
    );
    let result = clean(&out);
    assert_eq!(
        result["data"]["recovery"]["status"], "published",
        "{result}"
    );
}

#[test]
fn capped_starts_can_exchange_deleted_source_ids_without_waiting_on_each_other() {
    let (mut f, _provider) = stopped();
    let mut record = f.record.clone();
    provision(&f, &mut record);
    f.record = record;
    let result = f.delete_if_stopped(incarnation(&f));
    published(&f, &result);
    install_tools(f._tmp.path(), &f._tmp.path().join("provider-bin"));
    crate::cli::fake_tmux(f._tmp.path());
    delete_second(&f);
    let dir = f._tmp.path();
    fs::write(
        f.state.join("admission.json"),
        json!({"max_active_sessions":2}).to_string(),
    )
    .unwrap();
    // Hold capacity until both claims commit so the two creates must overlap.
    let cap = fs::File::create(f.state.join("coordination/session-admission.lock")).unwrap();
    cap.lock().unwrap();
    let (_runtime, socket) = nils_test_support::short_socket_path("crossed.sock");
    let spawn = |thread: &str, id: &str| {
        let (mut command, home) =
            nils_test_support::hermetic::command(nils_test_support::bin::resolve("agent-session"));
        let child = command
            .arg("--state-dir")
            .arg(&f.state)
            .args([
                "start", "--agent", "codex", "--resume", thread, "--id", id, "--format", "json",
            ])
            .env("HOME", dir)
            .env("AGENT_HOME", dir.join("agent-home"))
            .env("CODEX_HOME", dir.join("provider"))
            .env("XDG_RUNTIME_DIR", socket.parent().unwrap())
            .env(
                "AGENT_SESSION_CODEX_ACCOUNT_BROKER",
                json!([dir.join("broker")]).to_string(),
            )
            .env("AGENT_SESSION_CODEX_BIN", dir.join("provider-bin"))
            .env("AGENT_SESSION_TMUX_BIN", &f.tmux)
            .env("AGENT_SESSION_FAKE_TMUX_LOG", dir.join("tmux.log"))
            .env("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        (child, home)
    };
    let mut starts = [spawn(THREAD, OTHER), spawn(SECOND, ID)];
    let deadline = Instant::now() + Duration::from_secs(20);
    while !load_coordination_registry(&f.state)["deleted_codex"].is_null()
        && starts
            .iter_mut()
            .all(|(c, _)| c.try_wait().unwrap().is_none())
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(5));
    }
    let both_claimed = load_coordination_registry(&f.state)["deleted_codex"].is_null();
    drop(cap);
    while starts
        .iter_mut()
        .any(|(c, _)| c.try_wait().unwrap().is_none())
    {
        if Instant::now() >= deadline {
            for (child, _) in &mut starts {
                let _ = child.kill();
                let _ = child.wait();
            }
            panic!("crossed replacement IDs blocked creation");
        }
        thread::sleep(Duration::from_millis(10));
    }
    for ((child, _home), thread) in starts.into_iter().zip([THREAD, SECOND]) {
        let out = child.wait_with_output().unwrap();
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        let id = result["data"]["session"]["id"].as_str().unwrap();
        let created: Value = serde_json::from_slice(
            &fs::read(f.state.join("sessions").join(id).join("session.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(created["provider_resume"]["session_id"], thread);
    }
    assert!(both_claimed);
    assert_eq!(launches(&f), 2);
    assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
}
