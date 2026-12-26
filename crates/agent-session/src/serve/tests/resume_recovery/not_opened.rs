//! Boot recovery and the maintenance resume actions open the bound
//! conversation. They must not hide that the provider showed another one.
use super::*;
use pretty_assertions::assert_eq;

const ID: &str = "switched";
const BOUND: &str = "resume-session-id";
const OTHER: &str = "11111111-1111-4111-8111-111111111111";
const PRIOR_BOOT: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

/// What the provider showed before the session stopped.
#[derive(Clone, Copy, Debug)]
enum Shown {
    Bound,
    Other,
    OtherOfLiveOwner,
    Digest,
}

impl Shown {
    const ALL: [Self; 4] = [
        Self::Bound,
        Self::Other,
        Self::OtherOfLiveOwner,
        Self::Digest,
    ];

    fn expected(self) -> Value {
        match self {
            Self::Bound => Value::Null,
            Self::Other => json!({
                "reason": "conversation-rebind-required",
                "observed_provider_session_id": OTHER,
                "open_command": format!("/resume {OTHER}"),
            }),
            Self::OtherOfLiveOwner => json!({
                "reason": "conversation-live-elsewhere",
                "observed_provider_session_id": OTHER,
                "owner_session_id": "owner",
                "open_command": "agent-session attach owner",
            }),
            Self::Digest => json!({"reason": "conversation-identity-hidden"}),
        }
    }
}

struct Fixture {
    tmp: tempfile::TempDir,
    state: Arc<ServeState>,
    tmux: PathBuf,
}

impl Fixture {
    fn new(shown: Shown) -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let cwd = tmp.path().join("repo");
        fs::create_dir_all(&cwd).unwrap();
        // No session exists until the relaunch; then every probe finds one.
        let tmux = startup_fixtures::live_resume_tmux(tmp.path(), &tmp.path().join("tmux.log"));
        let agent = fake_agent(tmp.path(), "claude");
        let fixture = Self {
            state: state(tmp.path(), Some(TOKEN), tmux.clone()),
            tmp,
            tmux,
        };
        for (id, conversation) in [(ID, BOUND), ("owner", OTHER)] {
            if id == "owner" && !matches!(shown, Shown::OtherOfLiveOwner) {
                continue;
            }
            seed_resumable_session(
                fixture.tmp.path(),
                id,
                "claude",
                &format!("hs-claude-{id}"),
                &cwd,
                &["--resume", conversation],
            );
            fixture.edit(id, |record| {
                record["agent_bin"] = json!(agent);
                record["provider_resume"]["session_id"] = json!(conversation);
            });
        }
        let record = load_session_record(&fixture.state.context, ID).unwrap();
        let observed = if matches!(shown, Shown::Bound) {
            BOUND
        } else {
            OTHER
        };
        crate::conversation::retain_observation(&fixture.state.context, &record, observed).unwrap();
        if matches!(shown, Shown::Digest) {
            let path = fixture.path(ID, "provider-conversation.json");
            let mut live: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            live["session_id"] = json!(
                crate::activity::projected_provider_identifier(
                    live["runtime_id"].as_str().unwrap(),
                    crate::cli::AgentKind::Claude,
                    "session",
                    OTHER,
                )
                .unwrap()
            );
            fs::write(&path, live.to_string()).unwrap();
        }
        fixture
    }

    fn path(&self, id: &str, file: &str) -> PathBuf {
        self.tmp.path().join("sessions").join(id).join(file)
    }

    fn edit(&self, id: &str, edit: impl FnOnce(&mut Value)) {
        let path = self.path(id, "session.json");
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        edit(&mut record);
        fs::write(&path, record.to_string()).unwrap();
    }

    async fn maintain(&self, action: &str) -> Value {
        let (status, preview) = call(
            router(self.state.clone()),
            get_auth(
                &format!("/sessions/{ID}/maintenance?operation=resume"),
                Some(TOKEN),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body={preview}");
        let preview = &preview["data"]["maintenance"];
        let (status, body) = call(
            router(self.state.clone()),
            post_json(
                &format!("/sessions/{ID}/maintenance/actions"),
                Some(TOKEN),
                json!({
                    "operation": "resume",
                    "action": action,
                    "expected_session_incarnation": preview["session_incarnation"],
                    "expected_session_generation": preview["session_generation"],
                    "expected_preview_digest": preview["preview_digest"],
                    "confirmed": true,
                }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "body={body}, preview={preview}");
        body["data"]["maintenance_result"].clone()
    }

    /// The session runs the bound conversation, and a later view still names
    /// the conversation that was not opened.
    fn assert_view(&self, shown: Shown) -> crate::SessionView {
        let record = load_session_record(&self.state.context, ID).unwrap();
        assert_eq!(record.runtime.as_ref().unwrap().generation, 2, "{shown:?}");
        assert_eq!(
            record.provider_resume.as_ref().unwrap().session_id,
            BOUND,
            "{shown:?}"
        );
        let log = fs::read_to_string(self.tmp.path().join("tmux.log")).unwrap();
        assert!(log.contains(&format!("--resume {BOUND}")), "{log}");
        let view = crate::session_view(&self.state.context, &record, None, Some(&self.tmux));
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["status"], "running", "{shown:?}");
        assert_eq!(
            json["conversation_not_opened"],
            shown.expected(),
            "{shown:?}"
        );
        assert_eq!(json["conversation_switch"], Value::Null, "{shown:?}");
        view
    }

    fn assert_attaches_to_owner(&self, command: &str) {
        use clap::Parser;
        let cli = crate::cli::Cli::try_parse_from(shell_words::split(command).unwrap()).unwrap();
        let crate::cli::Command::Attach(mut args) = cli.command else {
            panic!("{command}");
        };
        args.tmux_bin = Some(self.tmux.clone());
        assert_eq!(
            crate::terminal_attach::run_attach(&self.state.context, args),
            0
        );
        let log = fs::read_to_string(self.tmp.path().join("tmux.log")).unwrap();
        assert!(
            log.ends_with("attach-session -t hs-claude-owner\n"),
            "{log}"
        );
    }
}

#[test]
fn boot_recovery_names_the_conversation_that_it_did_not_open() {
    let lock = GlobalStateLock::new();
    let _enabled = EnvGuard::remove(&lock, "AGENT_SESSION_BOOT_RECOVERY");
    let _included = EnvGuard::remove(&lock, "AGENT_SESSION_BOOT_RECOVERY_EXCLUDE");
    for shown in Shown::ALL {
        let fixture = Fixture::new(shown);
        fixture.edit(ID, |record| {
            record
                .as_object_mut()
                .unwrap()
                .remove("tmux_runtime_never_launched");
            record["delete_tmux_identity"] = json!({
                "launch_id": record["runtime"]["launch_id"], "session_id": "$7", "pane_id": "%7",
                "pane_pid": 2_000_000_000, "process_group_id": 2_000_000_000,
                "macos_boot_id": PRIOR_BOOT,
                "pid_namespace": {"device": 1, "inode": 1, "boot_id": PRIOR_BOOT},
            });
            record["boot_recovery"] = json!({
                "shutdown_boot_id": PRIOR_BOOT,
                "marked_at_epoch": jiff::Timestamp::now().as_second(),
            });
        });

        let pending = crate::runtime_environment::boot_recovery::recover(
            &fixture.state.context,
            &fixture.tmux,
            Some(vec![ID.into()]),
        )
        .unwrap();

        assert_eq!(pending, Vec::<String>::new());
        let view = fixture.assert_view(shown);
        let mut receipt = json!({"state": "resumed"});
        if !shown.expected().is_null() {
            receipt["conversation_not_opened"] = shown.expected();
        }
        assert_eq!(
            serde_json::to_value(&view).unwrap()["boot_recovery"],
            receipt,
            "{shown:?}"
        );
        let line = crate::lifecycle::recovery::list_line(&view);
        let hint = match shown {
            Shown::Bound => {
                assert!(!line.contains("not opened"), "{line}");
                continue;
            }
            Shown::Other => format!("type `/resume {OTHER}` in this session"),
            Shown::OtherOfLiveOwner => "run `agent-session attach owner`".into(),
            Shown::Digest => "identity unknown".into(),
        };
        assert!(
            line.contains("not opened") && line.contains(&hint),
            "{line}"
        );
        if matches!(shown, Shown::OtherOfLiveOwner) {
            fixture.assert_attaches_to_owner(shown.expected()["open_command"].as_str().unwrap());
        }
    }
}

#[tokio::test]
async fn a_maintenance_retry_names_the_conversation_that_it_did_not_open() {
    for shown in Shown::ALL {
        let fixture = Fixture::new(shown);

        let result = fixture.maintain("retry_resume").await;

        assert_eq!(result["outcome"], "resumed", "{shown:?}");
        assert_eq!(
            result.get("conversation_not_opened").cloned(),
            Some(shown.expected()).filter(|expected| !expected.is_null()),
            "{shown:?}"
        );
        fixture.assert_view(shown);
    }
}

/// The action needs a runtime that is alone in its own scope, so this test
/// needs a systemd user manager.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_maintenance_termination_names_the_conversation_that_it_did_not_open() {
    let reachable = std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists());
    let Some(systemd_run) = crate::binary_on_path("systemd-run").filter(|_| reachable) else {
        assert!(
            std::env::var("AGENT_SESSION_TEST_REQUIRE_CGROUP").as_deref() != Ok("1"),
            "a systemd user manager is required but unavailable"
        );
        eprintln!("SKIP: a systemd user manager is unavailable");
        return;
    };
    for shown in Shown::ALL {
        let fixture = Fixture::new(shown);
        // Without a pane, the shared fixture still answers an identity probe.
        let tmux = executable(
            &fixture.tmp.path().join("scoped-tmux"),
            &format!(
                "#!/bin/sh\nif [ \"$1\" = display-message ] && [ ! -s {pane} ]; then echo \"can't find session: fixture\" >&2; exit 1; fi\nexec {tmux} \"$@\"\n",
                pane = shell_words::quote(&crate::display_path(
                    &fixture.tmp.path().join(".pane-identity")
                )),
                tmux = shell_words::quote(&crate::display_path(&fixture.tmux)),
            ),
        );
        let fixture = Fixture {
            state: state(fixture.tmp.path(), Some(TOKEN), tmux.clone()),
            tmux,
            ..fixture
        };
        let unit = format!("tmux-spawn-{}", uuid::Uuid::new_v4());
        let mut command = std::process::Command::new(&systemd_run);
        command
            .args(["--user", "--scope", "--quiet", "--collect", "--unit"])
            .args([unit.as_str(), "--", "sleep", "60"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // SAFETY: setsid is async-signal-safe. A tmux pane leads its own session.
        unsafe {
            command.pre_exec(|| match libc::setsid() {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        let mut pane = command.spawn().unwrap();
        let pid = pane.id() as libc::pid_t;
        let deadline = Instant::now() + Duration::from_secs(10);
        let control_group = loop {
            match crate::linux_process_control_group(pid) {
                Ok(Some(group)) if group.path.ends_with(&format!("{unit}.scope")) => break group,
                other => assert!(Instant::now() < deadline, "no scope: {other:?}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // The scope is empty only after its last process is reaped.
        let reaper = std::thread::spawn(move || pane.wait().unwrap());
        fixture.edit(ID, |record| {
            record
                .as_object_mut()
                .unwrap()
                .remove("tmux_runtime_never_launched");
            record["delete_tmux_identity"] = json!({
                "launch_id": record["runtime"]["launch_id"], "session_id": "$91", "pane_id": "%91",
                "pane_pid": pid, "process_group_id": pid, "process_session_id": pid,
                "process_session_members":
                    crate::process_session_members(Some(pid), pid).unwrap(),
                "control_group": control_group,
                // Proves the stop after the user manager removes the scope.
                "cgroup_mount": crate::capture_linux_cgroup_mount_identity(),
                "pid_namespace": crate::linux_process_pid_namespace(pid).unwrap(),
            });
        });

        let result = fixture.maintain("terminate_runtime_then_resume").await;

        assert!(!reaper.join().unwrap().success(), "{shown:?}");
        assert_eq!(result["outcome"], "resumed", "{shown:?}");
        assert_eq!(
            result.get("conversation_not_opened").cloned(),
            Some(shown.expected()).filter(|expected| !expected.is_null()),
            "{shown:?}"
        );
        fixture.assert_view(shown);
    }
}
