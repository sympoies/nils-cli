//! Exercise both admissions with a real, reaped process group and isolated fake tmux.
use super::*;
use pretty_assertions::assert_eq;

fn fixture(agent: &str, gap: &str) -> Fixture {
    let pane = crate::cli::spawn_test_process_group();
    let f = fixture_with_pid(agent, gap, pane.pid());
    drop(pane);
    f
}

fn fixture_with_pid(agent: &str, gap: &str, pid: u32) -> Fixture {
    let f = if agent == "codex" {
        codex::fixture()
    } else {
        let f = Fixture::new();
        crate::cli::fake_agent(f.tmp.path(), "provider");
        f
    };
    crate::cli::fake_tmux(f.tmp.path());
    // Wire order of TmuxRuntimeIdentity for the private broker digest.
    let bytes = format!(
        r#"{{"launch_id":"source-runtime","session_id":"$7","pane_id":"%7","pane_pid":{pid},"process_group_id":{pid}}}"#
    );
    let identity: Value = serde_json::from_str(&bytes).unwrap();
    let mut record: Value =
        serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
    record
        .as_object_mut()
        .unwrap()
        .remove("tmux_runtime_never_launched");
    record["delete_tmux_identity"] = identity.clone();
    match gap {
        "identity-missing" => {
            record
                .as_object_mut()
                .unwrap()
                .remove("delete_tmux_identity");
        }
        "identity-unreadable" => record["delete_tmux_identity"] = json!("malformed"),
        "broker-active" => {}
        "pending" | "freeze-pending" => {
            record["delete_tmux_termination_state"] =
                json!({"launch_id":"source-runtime","state":gap})
        }
        _ => unreachable!(),
    }
    fs::write(f.record_path("source"), record.to_string()).unwrap();
    let state = if gap == "broker-active" {
        "ready"
    } else {
        "stopped"
    };
    crate::coordination::write_private_json(
        &f.state.join("coordination/registry.json"),
        &json!({
            "schema_version":"agent-session.coordination-registry.v1",
            "brokers":{"source":{
                "session_id":"source","incarnation":"source-runtime","generation":1,
                "state":state,"capability_digest":"","runtime_identity":identity,
                "runtime_identity_digest":agent_session::coordination::digest_bytes(bytes.as_bytes()),
                "heartbeat_at":"2026-01-01T00:00:00Z","heartbeat_epoch":1
            }}
        }),
    );
    f
}

fn accepts(gap: &str) {
    for agent in ["claude", "codex"] {
        let f = fixture(agent, gap);
        let run = |args: &[&str]| {
            if agent == "codex" {
                codex::run(&f, args)
            } else {
                f.run(args)
            }
        };
        let before = deleted_source::snapshot(&f.state);
        let checked = run(&["--check-resume"]);
        assert_eq!(checked.code, 0, "{agent} {gap}: {}", checked.stdout_text());
        let plan = checked.stdout_json();
        assert_eq!(plan["data"]["stop_gaps"], json!([gap]));
        assert_eq!(plan["data"]["provider_session_id"], CONVERSATION);
        assert_eq!(plan["data"]["account"], "original");
        assert_eq!(deleted_source::snapshot(&f.state), before);
        let started = run(&["--id", "replacement"]);
        assert_eq!(started.code, 0, "{agent} {gap}: {}", started.stdout_text());
        assert_eq!(started.stdout_json()["data"]["stop_gaps"], json!([gap]));
        let record: Value =
            serde_json::from_slice(&fs::read(f.record_path("replacement")).unwrap()).unwrap();
        assert_eq!(record["provider_resume"]["session_id"], CONVERSATION);
        assert_eq!(
            record[format!("{agent}_account_binding")]["selected_account"],
            "original"
        );
        assert_eq!(record["cwd"], json!(f.tmp.path()));
        assert_eq!(
            fs::canonicalize(record["cwd"].as_str().unwrap()).unwrap(),
            f.tmp.path().canonicalize().unwrap()
        );
    }
}

#[test]
fn active_source_with_verified_runtime_exit() {
    accepts("broker-active");
}

#[test]
fn interrupted_termination_with_verified_runtime_exit() {
    accepts("pending");
    accepts("freeze-pending");
}

#[test]
fn lost_record_identity_with_verified_broker_runtime_exit() {
    accepts("identity-missing");
    accepts("identity-unreadable");
}

fn stop_replacement(f: &Fixture, record: &Value) {
    let log = f.tmp.path().join("tmux.log");
    let target = record["delete_tmux_identity"]["session_id"]
        .as_str()
        .unwrap();
    let killed = std::process::Command::new(&f.tmux)
        .args(["kill-session", "-t", target])
        .env("AGENT_SESSION_FAKE_TMUX_LOG", &log)
        .status()
        .unwrap();
    assert!(killed.success());
    // No panes remain. The next new-session sets this marker again.
    fs::remove_file(log.with_extension("log.launched")).unwrap();

    // Fake tmux does not run the exiting wrapper's authenticated broker stop.
    let launch = record["runtime"]["launch_id"].as_str().unwrap();
    let capability = f.state.join(format!(
        "sessions/replacement/coordination/capability-{}",
        crate::cli::sha256_hex(launch)
    ));
    let stopped = crate::cli::run(
        f.tmp.path(),
        &[
            "--state-dir",
            f.state.to_str().unwrap(),
            "broker",
            "stop",
            "--session",
            "replacement",
            "--capability-file",
            capability.to_str().unwrap(),
            "--format",
            "json",
        ],
        &[],
    );
    assert_eq!(stopped.code, 0, "{}", stopped.stdout_text());
}

#[test]
fn resume_replacement_by_id_with_retained_stop_gaps() {
    let mut failures = Vec::new();
    for agent in ["claude", "codex"] {
        for gap in [
            "broker-active",
            "pending",
            "freeze-pending",
            "identity-missing",
            "identity-unreadable",
        ] {
            let f = fixture(agent, gap);
            let source = fs::read(f.record_path("source")).unwrap();
            let args = &["--id", "replacement"];
            let started = if agent == "codex" {
                codex::run(&f, args)
            } else {
                f.run(args)
            };
            assert_eq!(started.code, 0, "{agent} {gap}: {}", started.stdout_text());
            let replacement = || -> Value {
                serde_json::from_slice(&fs::read(f.record_path("replacement")).unwrap()).unwrap()
            };
            let before = replacement();
            stop_replacement(&f, &before);
            let (_runtime, socket) = nils_test_support::short_socket_path("resume.sock");
            let broker = json!([f.broker]).to_string();
            let resume = || {
                crate::cli::run(
                    f.tmp.path(),
                    &[
                        "--state-dir",
                        f.state.to_str().unwrap(),
                        "--host",
                        "test-machine",
                        "resume",
                        "replacement",
                        "--tmux-bin",
                        f.tmux.to_str().unwrap(),
                        "--format",
                        "json",
                    ],
                    &[
                        ("HOME", f.tmp.path().to_str().unwrap()),
                        ("CODEX_HOME", f.root.to_str().unwrap()),
                        (
                            "XDG_RUNTIME_DIR",
                            socket.parent().unwrap().to_str().unwrap(),
                        ),
                        ("AGENT_SESSION_CODEX_ACCOUNT_BROKER", &broker),
                        ("AGENT_SESSION_CLAUDE_ACCOUNT_BROKER", &broker),
                        (
                            "AGENT_SESSION_FAKE_TMUX_LOG",
                            f.tmp.path().join("tmux.log").to_str().unwrap(),
                        ),
                        ("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1"),
                    ],
                )
            };
            let resumed = if agent == "codex" {
                crate::resumed_thread::with_provider(&f.state, "replacement", 2, resume)
            } else {
                resume()
            };
            if resumed.code != 0 {
                failures.push(format!("{agent} {gap}: {}", resumed.stdout_text()));
                continue;
            }
            let after = replacement();
            assert_eq!(after["id"], "replacement");
            assert_eq!(after["provider_resume"], before["provider_resume"]);
            assert_eq!(after["runtime"]["generation"], 2);
            assert_eq!(fs::read(f.record_path("source")).unwrap(), source);
        }
    }
    assert_eq!(failures, Vec::<String>::new());
}

fn update_source(f: &Fixture, edit: impl FnOnce(&mut Value)) {
    let path = f.record_path("source");
    let mut record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    edit(&mut record);
    fs::write(path, record.to_string()).unwrap();
}

fn refuses(f: &Fixture, code: &str, extra: &[&str]) {
    let before = deleted_source::snapshot(&f.state);
    for args in [&["--check-resume"][..], &["--id", "blocked"]] {
        let out = f.run(&[args, extra].concat());
        let error = &out.stdout_json()["error"];
        assert_eq!(error["code"], code, "{}", out.stdout_text());
        assert_eq!(error["details"]["session_created"], false);
        assert_eq!(error["details"]["safe_to_retry"], false);
        assert_eq!(deleted_source::snapshot(&f.state), before);
    }
}

#[test]
fn stale_stop_never_overrides_a_writer_or_unknown_probe() {
    let pane = crate::cli::spawn_test_process_group();
    let f = fixture_with_pid("claude", "identity-missing", pane.pid());
    refuses(&f, "resume-source-unknown", &[]);
    assert!(pane.is_running());
    drop(pane);

    let f = fixture("claude", "identity-missing");
    executable(&f.tmux, "#!/bin/sh\nexit 0\n");
    refuses(&f, "resume-source-live", &[]);
    executable(&f.tmux, "#!/bin/sh\nexit 2\n");
    refuses(&f, "resume-source-unknown", &[]);

    let f = fixture("claude", "broker-active");
    let path = f.state.join("sessions/source/coordination/heartbeat");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        format!("source-runtime:{}", jiff::Timestamp::now().as_second()),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    refuses(&f, "resume-source-live", &[]);

    let f = fixture("claude", "pending");
    let pane = crate::cli::spawn_test_process_group();
    update_source(&f, |record| {
        let mut prior = record["delete_tmux_identity"].clone();
        prior["pane_pid"] = json!(pane.pid());
        prior["process_group_id"] = json!(pane.pid());
        record["delete_tmux_prior_identities"] = json!([prior]);
    });
    refuses(&f, "resume-source-unknown", &[]);
    assert!(pane.is_running());
    drop(pane);
    let out = f.run(&["--check-resume"]);
    assert_eq!(out.code, 0, "{}", out.stdout_text());
}

#[test]
fn lost_identity_requires_exact_private_authority_and_no_pending_effects() {
    for field in [
        "session_id",
        "incarnation",
        "generation",
        "runtime_identity_digest",
        "runtime_identity",
        "operation",
    ] {
        let f = fixture("claude", "identity-missing");
        crate::coordination::rewrite_registry(&f.state, |registry| {
            if field == "operation" {
                registry["operations"] = json!([{
                    "schema_version":"agent-session.operation-lease.v1", "lease_id":"busy",
                    "session_id":"source","session_incarnation":"source-runtime",
                    "claim_id":"claim","claim_revision":1,"operation":"write","targets":[],
                    "state":"active","revision":1,"started_at":"2026-01-01T00:00:00Z",
                    "expires_at":"2026-01-01T00:01:00Z","expires_at_epoch":1,"execution_token_digest":""
                }]);
            } else {
                registry["brokers"]["source"][field] = match field {
                    "generation" => json!(2),
                    "runtime_identity" => Value::Null,
                    _ => json!("different"),
                };
            }
        });
        refuses(&f, "resume-source-unknown", &[]);
    }
    let f = fixture("claude", "pending");
    update_source(&f, |record| {
        record["delete_tmux_identity"]["pane_id"] = json!("%8")
    });
    refuses(&f, "resume-source-unknown", &[]);
}

#[test]
fn stale_stop_preserves_account_cwd_and_quarantine_fences() {
    let f = fixture("claude", "identity-unreadable");
    refuses(&f, "resume-account-mismatch", &["--account", "other"]);
    update_source(&f, |record| record["cwd"] = json!(f.root));
    refuses(&f, "resume-source-unknown", &[]);
    update_source(&f, |record| record["cwd"] = json!(f.tmp.path()));
    super::quarantine(&f);
    refuses(&f, "resume-source-unknown", &[]);
}

#[test]
fn final_admission_rechecks_stale_runtime_after_materialization() {
    let f = fixture("claude", "broker-active");
    assert_eq!(f.run(&["--check-resume"]).code, 0);
    let script = fs::read_to_string(&f.broker).unwrap().replace(
        "materialize)",
        &format!(
            "materialize) printf '#!/bin/sh\\nexit 0\\n' > {};",
            shell_words::quote(f.tmux.to_str().unwrap())
        ),
    );
    executable(&f.broker, &script);
    let out = f.run(&["--id", "blocked"]);
    assert_eq!(
        out.stdout_json()["error"]["code"],
        "resume-source-live",
        "{}",
        out.stdout_text()
    );
    assert!(!f.record_path("blocked").exists());
}

#[test]
fn missing_history_names_only_the_authorized_search_and_unreadable_is_unknown() {
    for (agent, path, location) in [
        (
            "claude",
            format!("projects/project/{CONVERSATION}.jsonl"),
            "projects/*/<id>.jsonl",
        ),
        (
            "codex",
            format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl"),
            "sessions/**/*.jsonl",
        ),
    ] {
        let f = fixture(agent, "pending");
        let file = f.root.join(path);
        fs::remove_file(&file).unwrap();
        for args in [&["--check-resume"][..], &["--id", "blocked"]] {
            let run = || {
                if agent == "codex" {
                    codex::run(&f, args)
                } else {
                    f.run(args)
                }
            };
            let out = run();
            let error = &out.stdout_json()["error"];
            assert_eq!(error["code"], "resume-history-missing");
            assert_eq!(
                error["details"],
                json!({"session_created":false,"safe_to_retry":false})
            );
            assert_eq!(
                error["hint"],
                format!("Searched {location} under the selected provider configuration directory")
            );
            assert!(!out.stdout_text().contains(f.root.to_str().unwrap()));
            fs::write(&file, "invalid").unwrap();
            assert_eq!(
                run().stdout_json()["error"]["code"],
                "resume-source-unknown"
            );
            fs::remove_file(&file).unwrap();
            assert!(!f.record_path("blocked").exists());
        }
    }
}
