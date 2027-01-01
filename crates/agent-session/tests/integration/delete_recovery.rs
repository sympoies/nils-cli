use super::*;
use crate::coordination::{load_coordination_registry, write_private_json};
use pretty_assertions::{assert_eq, assert_ne};
use std::os::unix::fs::PermissionsExt;

const CANARY: &str = "credential-canary-delete";
const DIRECTORY: &str = "deleted-codex-resume";

fn bound() -> (Fixture, Provider) {
    let mut f = Fixture::new();
    let provider = Provider::start(&mut f);
    let launch = incarnation(&f).to_owned();
    let root = f._tmp.path().join("provider");
    fs::create_dir_all(root.join("sessions")).unwrap();
    let meta = json!({"type":"session_meta","payload":{"id":THREAD,"cwd":f._tmp.path(),
        "source":"cli","timestamp":"2026-01-01T00:00:00Z"}});
    fs::write(
        root.join("sessions/history.jsonl"),
        format!("{meta}\n{CANARY}\n"),
    )
    .unwrap();
    f.record["runtime"]["agent_profile_provider_config_dir"] = json!(root);
    f.record["provider_resume"]["resume_args"] =
        json!(["resume", THREAD, "--cd", f._tmp.path(), "--no-alt-screen"]);
    f.record["codex_account_binding"] = json!({"schema_version":"agent-session.codex-account-binding.v1",
        "selected_account":"original","revision":4,"state":"bound","applied_runtime_id":launch,
        "updated_at":"2026-01-01T00:00:00Z"});
    f.record["agent_args"] = json!(["--model", CANARY]);
    f.record["prompt_file"] = json!(CANARY);
    f.record["capability"] = json!(CANARY);
    let pid = f.pane.0.id();
    let bytes = format!(
        r#"{{"launch_id":"{launch}","session_id":"$91","pane_id":"%91","pane_pid":{pid},"process_group_id":{pid}}}"#
    );
    let identity: Value = serde_json::from_str(&bytes).unwrap();
    f.record["delete_tmux_identity"] = identity.clone();
    let prior = crate::cli::spawn_test_process_group().pid();
    f.record["delete_tmux_prior_identities"] = json!([{"launch_id":launch,"session_id":"$91","pane_id":"%91",
        "pane_pid":prior,"process_group_id":prior}]);
    write_record(&f);
    fs::create_dir_all(f.state.join("coordination")).unwrap();
    for dir in [&f.state, &f.state.join("coordination")] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    write_private_json(
        &f.state.join("coordination/registry.json"),
        &json!({
            "schema_version":"agent-session.coordination-registry.v1",
            "brokers":{(ID):{"session_id":ID,"incarnation":launch,"generation":1,
                "state":"ready","capability_digest":"synthetic-digest","runtime_identity":identity,
                "runtime_identity_digest":agent_session::coordination::digest_bytes(bytes.as_bytes()),
                "heartbeat_at":"2026-01-01T00:00:00Z","heartbeat_epoch":1}}
        }),
    );
    (f, provider)
}

fn stopped() -> (Fixture, Provider) {
    let (mut f, provider) = bound();
    f.pane.0.kill().unwrap();
    f.pane.0.wait().unwrap();
    fs::write(&f.name_status, "stopped").unwrap();
    fs::write(&f.killed, "").unwrap();
    (f, provider)
}

fn clean(output: &nils_test_support::cmd::CmdOutput) -> Value {
    assert!(!output.stdout_text().contains(CANARY));
    assert!(!output.stderr_text().contains(CANARY));
    output.stdout_json()
}

fn published(f: &Fixture, output: &nils_test_support::cmd::CmdOutput) -> Value {
    let response = clean(output);
    let journal = f.state.join("lifecycle").join(ID).join("current.jsonl");
    assert!(!fs::read_to_string(journal).unwrap().contains(CANARY));
    assert_eq!(
        response["data"]["recovery"]["status"], "published",
        "{response}"
    );
    assert!(!f.session.exists());
    let registry = load_coordination_registry(&f.state);
    assert!(!registry.to_string().contains(CANARY));
    assert_eq!(registry["brokers"][ID]["state"], "stopped");
    assert_eq!(registry["brokers"][ID]["capability_digest"], "");
    let key = agent_session::coordination::digest_bytes(format!("codex:{THREAD}").as_bytes());
    let entry = &registry["deleted_codex"][key];
    let name = format!("{}.json", entry["receipt_id"].as_str().unwrap());
    let bytes = fs::read(f.state.join(DIRECTORY).join(name)).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(CANARY));
    assert_eq!(
        entry["digest"],
        agent_session::coordination::digest_bytes(&bytes)
    );
    let receipt: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(receipt["revision"], 4);
    assert_eq!(receipt["current"], f.record["delete_tmux_identity"]);
    assert!(
        receipt["prior"]
            .as_array()
            .unwrap()
            .contains(&f.record["delete_tmux_prior_identities"][0])
    );
    let history = fs::read(f._tmp.path().join("provider/sessions/history.jsonl")).unwrap();
    assert_eq!(
        receipt["rollout_sha256"],
        agent_session::coordination::digest_bytes(&history)
    );
    receipt
}

#[test]
fn idle_teardown_preserves_verified_boundaries() {
    let (mut f, _provider) = bound();
    let output = retire(&mut f);
    published(&f, &output);
    assert_eq!(f.pane.0.wait().unwrap().signal(), Some(libc::SIGINT));
}

#[test]
fn idle_stage_failure_retains_stopped_record_for_retry() {
    let (mut f, _provider) = bound();
    let blocked = f.state.join(DIRECTORY);
    fs::write(&blocked, CANARY).unwrap();
    let result = clean(&retire(&mut f));
    assert_eq!(
        result["error"]["code"], "delete-recovery-stage-failed",
        "{result}"
    );
    assert_eq!(result["error"]["details"]["retryable"], true);
    assert_eq!(result["error"]["details"]["runtime_stopped"], true);
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--if-stopped")
    );
    assert_eq!(snapshot(&f)["status"], "stopped");
    fs::remove_file(blocked).unwrap();
    published(&f, &f.delete_if_stopped(incarnation(&f)));
}

#[test]
fn before_rename_failure_leaves_only_a_stage_and_retry_uses_fresh_evidence() {
    let (f, _provider) = stopped();
    let blocked = f.state.join("session-delete-tombstones");
    fs::write(&blocked, "").unwrap();
    let result = clean(&f.delete_if_stopped(incarnation(&f)));
    assert_eq!(result["error"]["code"], "session-delete-failed", "{result}");
    assert!(f.session.exists());
    assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
    let path = fs::read_dir(f.state.join(DIRECTORY))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(blocked).unwrap();
    let receipt = published(&f, &f.delete_if_stopped(incarnation(&f)));
    assert_ne!(
        receipt["receipt_id"],
        path.file_stem().unwrap().to_str().unwrap()
    );
}

#[test]
fn lost_response_cannot_reissue_or_admit_deleted_source() {
    let (f, _provider) = stopped();
    let first = published(&f, &f.delete_if_stopped(incarnation(&f)));
    assert_ne!(f.delete_if_stopped(incarnation(&f)).code, 0);
    for check in [true, false] {
        let mut args = vec![
            "--state-dir",
            f.state.to_str().unwrap(),
            "start",
            "--agent",
            "codex",
            "--resume",
            THREAD,
            "--format",
            "json",
        ];
        if check {
            args.push("--check-resume");
        }
        let out = run(
            f._tmp.path(),
            &args,
            &[(
                "CODEX_HOME",
                f._tmp.path().join("provider").to_str().unwrap(),
            )],
        );
        assert_eq!(clean(&out)["error"]["code"], "resume-source-unknown");
    }
    let registry = load_coordination_registry(&f.state);
    assert_eq!(
        registry["deleted_codex"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()["receipt_id"],
        first["receipt_id"]
    );
    assert_eq!(fs::read_dir(f.state.join(DIRECTORY)).unwrap().count(), 1);
}

#[test]
fn pending_transition_and_duplicate_history_do_not_issue_evidence() {
    for reason in ["account-transition", "history-unavailable"] {
        let (mut f, _provider) = stopped();
        if reason == "account-transition" {
            f.record["codex_account_next"] = json!({"schema_version":"agent-session.codex-account-next.v1",
                "account":"other","revision":5,"state":"queued","updated_at":"2026-01-01T00:00:00Z"});
            write_record(&f);
        } else {
            let dir = f._tmp.path().join("provider/sessions");
            fs::copy(dir.join("history.jsonl"), dir.join("duplicate.jsonl")).unwrap();
        }
        let result = clean(&f.delete_if_stopped(incarnation(&f)));
        assert_eq!(result["data"]["recovery"]["reason"], reason, "{result}");
        assert!(!f.session.exists());
        assert!(!f.state.join(DIRECTORY).exists());
    }
}

#[test]
fn unguarded_deletes_and_never_launched_sources_cannot_issue_evidence() {
    for mode in ["ordinary", "leave", "never-launched"] {
        let (mut f, _provider) = stopped();
        let output = match mode {
            "ordinary" => delete(&f, &[]),
            "leave" => f.delete(),
            _ => {
                f.record["tmux_runtime_never_launched"] = json!(incarnation(&f));
                write_record(&f);
                f.delete_if_stopped(incarnation(&f))
            }
        };
        let result = clean(&output);
        assert_eq!(output.code, 0, "{result}");
        if mode == "never-launched" {
            assert_eq!(result["data"]["recovery"]["reason"], "never-launched");
        } else {
            assert!(result["data"].get("recovery").is_none());
        }
        assert!(!f.state.join(DIRECTORY).exists());
        assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
    }
}

#[test]
fn stopped_stage_failure_refuses_removal_before_revocation() {
    let (f, _provider) = stopped();
    fs::write(f.state.join(DIRECTORY), CANARY).unwrap();
    let result = clean(&f.delete_if_stopped(incarnation(&f)));
    assert_eq!(
        result["error"]["code"], "delete-recovery-stage-failed",
        "{result}"
    );
    assert_eq!(result["error"]["details"]["retryable"], true);
    assert!(f.session.join("session.json").exists());
    let journal = f.state.join("lifecycle").join(ID).join("current.jsonl");
    assert!(!fs::read_to_string(journal).unwrap().contains(CANARY));
    assert_eq!(
        load_coordination_registry(&f.state)["brokers"][ID]["state"],
        "ready"
    );
}

#[test]
fn mismatched_broker_cannot_turn_storage_failure_into_a_refusal() {
    let (f, _provider) = stopped();
    crate::coordination::rewrite_registry(&f.state, |registry| {
        registry["brokers"][ID]["generation"] = json!(2);
    });
    fs::write(f.state.join(DIRECTORY), CANARY).unwrap();
    let result = clean(&f.delete_if_stopped(incarnation(&f)));
    assert_eq!(result["data"]["recovery"]["reason"], "broker-unverified");
    assert!(!f.session.exists());
    assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
}

fn move_excludes_recovery(idle: bool, incoming: bool) {
    let (mut f, _provider) = if idle { bound() } else { stopped() };
    let coordination = f.state.join("coordination");
    let mut binding = json!({
        "source_host":"source","destination_host":"destination",
        "source_session_id":ID,"source_incarnation":incarnation(&f),
        "provider":"codex","provider_session_id":THREAD,"account":"original"
    });
    let signed = json!({"payload":"fixture","signature":"fixture"});
    let digest = "0".repeat(64);
    let (side, entry, reason) = if incoming {
        binding["source_generation"] = json!(1);
        binding["account_binding_revision"] = json!(4);
        binding["source_checkout_sha256"] = json!(digest);
        binding["history"] = json!({"role":"codex_rollout","relative_path":"history.jsonl",
            "source_relative_path":"sessions/history.jsonl","bytes":1});
        (
            "destination",
            json!({"plan":binding,"outcome":"prepared","ticket":signed,
            "checkout":{"cwd":f._tmp.path(),"device":1,"inode":1}}),
            "move-destination-reserved",
        )
    } else {
        binding["move_id"] = json!(uuid::Uuid::new_v4().to_string());
        binding["nonce"] = json!(uuid::Uuid::new_v4().to_string());
        binding["destination_checkout_sha256"] = json!(digest);
        (
            "source",
            json!({"binding":binding,"proof":signed,"proof_sha256":digest,
            "recovered":false}),
            "move-source-fenced",
        )
    };
    let path = coordination.join(format!("resume-move-{side}.v1.json"));
    write_private_json(&path, &json!({"fixture":entry}));
    let before = fs::read(&path).unwrap();
    let output = if idle {
        retire(&mut f)
    } else {
        f.delete_if_stopped(incarnation(&f))
    };
    let result = clean(&output);
    assert_eq!(result["data"]["deleted"], true, "{result}");
    assert_eq!(
        result["data"]["recovery"],
        json!({"status":"unavailable","reason":reason})
    );
    assert!(!f.session.exists());
    assert!(!f.state.join(DIRECTORY).exists());
    assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
    assert_eq!(fs::read(path).unwrap(), before);
    if incoming {
        // Destination admission treats even an unlocked writer file as a prior writer.
        let key = agent_session::coordination::digest_bytes(format!("codex:{THREAD}").as_bytes());
        assert!(
            !coordination
                .join(format!("provider-resume-{key}.lock"))
                .exists()
        );
    }
}

#[test]
fn move_fence_preserves_stopped_deletion() {
    move_excludes_recovery(false, false);
}

#[test]
fn move_fence_preserves_idle_deletion() {
    move_excludes_recovery(true, false);
}

#[test]
fn move_reservation_preserves_stopped_deletion() {
    move_excludes_recovery(false, true);
}

#[test]
fn move_reservation_preserves_idle_deletion() {
    move_excludes_recovery(true, true);
}

#[test]
fn move_ledger_error_still_refuses_deletion() {
    let (f, _provider) = stopped();
    write_private_json(
        &f.state.join("coordination/resume-move-source.v1.json"),
        &json!(CANARY),
    );
    let result = clean(&f.delete_if_stopped(incarnation(&f)));
    assert_eq!(result["error"]["code"], "resume-move-state-unavailable");
    assert!(f.session.join("session.json").exists());
    assert!(!f.state.join(DIRECTORY).exists());
    assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
}

#[path = "start_resume/deleted_codex.rs"]
mod deleted_codex;
