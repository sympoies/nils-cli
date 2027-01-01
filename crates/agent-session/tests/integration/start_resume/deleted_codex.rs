use super::*;
use crate::coordination::rewrite_registry;
use crate::start_resume::codex::{install_tools, run_at};
use crate::start_resume::deleted_source::snapshot as tree;
use pretty_assertions::{assert_eq, assert_ne};
use std::path::PathBuf;

fn deleted(idle: bool) -> Fixture {
    let (mut f, _provider) = if idle { bound() } else { stopped() };
    let result = if idle {
        retire(&mut f)
    } else {
        f.delete_if_stopped(incarnation(&f))
    };
    published(&f, &result);
    let dir = f._tmp.path();
    install_tools(dir, &dir.join("provider-bin"));
    crate::cli::fake_tmux(dir);
    let list = run(
        dir,
        &[
            "--state-dir",
            f.state.to_str().unwrap(),
            "list",
            "--format",
            "json",
        ],
        &[],
    );
    assert_eq!(list.code, 0);
    assert!(!clean(&list)["data"].to_string().contains(ID));
    f
}

fn resume(f: &Fixture, args: &[&str], env: &[(&str, &str)]) -> Value {
    let dir = f._tmp.path();
    let history = dir.join("provider");
    let snapshot = || (tree(&f.state), tree(&history));
    let before = args.contains(&"--check-resume").then(snapshot);
    let out = run_at(dir, &history, &dir.join("provider-bin"), args, env);
    if let Some(before) = before {
        assert_eq!(snapshot(), before);
        let calls = fs::read_to_string(dir.join("broker-calls")).unwrap_or_default();
        assert!(calls.lines().all(|line| line == "list --format json"));
    }
    clean(&out)
}

fn journey(idle: bool) {
    let f = deleted(idle);
    let plan = resume(
        &f,
        &["--check-resume", "--prompt-file", "missing-prompt"],
        &[],
    );
    assert_eq!(
        plan,
        json!({"schema_version":"cli.agent-session.resume-preflight.v1","ok":true,
        "data":{"agent":"codex","provider_session_id":THREAD,"machine":"test-machine","account":"original"}})
    );
    let start = resume(&f, &["--account", "original", "--id", "replacement"], &[]);
    assert_eq!(start["ok"], true, "{start}");
    let record: Value = serde_json::from_slice(
        &fs::read(f.state.join("sessions/replacement/session.json")).unwrap(),
    )
    .unwrap();
    assert_ne!(record["id"], ID);
    assert_eq!(record["provider_resume"]["session_id"], THREAD);
    assert_eq!(
        record["codex_account_binding"]["selected_account"],
        "original"
    );
    assert_eq!(record["cwd"], json!(f._tmp.path()));
    assert_eq!(launches(&f), 1);
    assert!(
        !fs::read_to_string(f.state.join("lifecycle/replacement/current.jsonl"))
            .unwrap()
            .contains(CANARY)
    );
    assert!(
        receipt(&f).exists(),
        "only maintenance may unlink a receipt"
    );
    assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
}

#[test]
fn stopped_deletion_admits_one_local_launch() {
    journey(false);
}

#[test]
fn idle_deletion_admits_one_local_launch() {
    journey(true);
}

fn launches(f: &Fixture) -> usize {
    crate::cli::tmux_calls(&f._tmp.path().join("tmux.log"))
        .iter()
        .filter(|args| args.first().is_some_and(|s| s == "new-session"))
        .count()
}

fn receipt(f: &Fixture) -> PathBuf {
    fs::read_dir(f.state.join(DIRECTORY))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
}

fn rollout(f: &Fixture) -> PathBuf {
    f._tmp.path().join("provider/sessions/history.jsonl")
}

fn refused(f: &Fixture, args: &[&str], env: &[(&str, &str)], code: &str) {
    for check in [true, false] {
        let mut options = args.to_vec();
        if check {
            options.extend(["--check-resume", "--prompt-file", "missing-prompt"]);
        }
        let result = resume(f, &options, env);
        assert_eq!(result["error"]["code"], code, "{result}");
        assert_eq!(
            result["error"]["details"],
            json!({"session_created":false,"safe_to_retry":false})
        );
    }
    assert_eq!(launches(f), 0);
}

const UNKNOWN: &str = "resume-source-unknown";

#[test]
fn each_receipt_binding_requires_the_independent_digest() {
    let f = deleted(false);
    let path = receipt(&f);
    let raw = fs::read_to_string(&path).unwrap();
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    for (key, other) in [
        ("account", json!("different")),
        ("revision", json!(5)),
        ("generation", json!(2)),
        ("incarnation", json!("other")),
        ("boot_digest", json!("0".repeat(64))),
        ("provider_root", json!(f._tmp.path())),
        ("cwd", json!(f.state)),
        ("conversation_id", json!(uuid::Uuid::new_v4().to_string())),
        ("rollout_sha256", json!("1".repeat(64))),
    ] {
        let changed = raw.replacen(
            &format!("\"{key}\":{}", parsed[key]),
            &format!("\"{key}\":{other}"),
            1,
        );
        assert_ne!(changed, raw);
        fs::write(&path, changed).unwrap();
        refused(&f, &["--account", "original"], &[], UNKNOWN);
    }
    fs::write(&path, &raw).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    refused(&f, &[], &[], UNKNOWN);
    fs::remove_file(path).unwrap();
    refused(&f, &[], &[], UNKNOWN);
}

#[test]
fn broker_and_registry_are_required_even_with_an_explicit_account() {
    let f = deleted(false);
    let original = load_coordination_registry(&f.state);
    for case in [
        "missing",
        "active",
        "incarnation",
        "generation",
        "expired",
        "effects",
        "entry",
    ] {
        rewrite_registry(&f.state, |r| {
            *r = original.clone();
            match case {
                "missing" => r["brokers"] = json!({}),
                "active" => r["brokers"][ID]["state"] = json!("ready"),
                "incarnation" => r["brokers"][ID]["incarnation"] = json!("other"),
                "generation" => r["brokers"][ID]["generation"] = json!(2),
                "expired" => {
                    r["deleted_codex"]
                        .as_object_mut()
                        .unwrap()
                        .values_mut()
                        .next()
                        .unwrap()["expires_at_epoch"] = json!(1)
                }
                "effects" => {
                    r["operations"] = json!([{"schema_version":"agent-session.operation-lease.v1","lease_id":"fixture","session_id":ID,"session_incarnation":incarnation(&f),"claim_id":"fixture","claim_revision":1,"operation":"edit","targets":[],"state":"abandoned","revision":1,"started_at":"2030-01-01T00:00:00Z","expires_at":"2030-01-01T00:30:00Z","expires_at_epoch":1,"execution_token_digest":"fixture"}])
                }
                _ => r["deleted_codex"] = json!({}),
            }
        });
        refused(&f, &["--account", "original"], &[], UNKNOWN);
    }
}

#[test]
fn rollout_requires_a_complete_unique_stable_match() {
    let f = deleted(false);
    let file = rollout(&f);
    let other = file.with_file_name("other.jsonl");
    fs::copy(&file, &other).unwrap();
    refused(&f, &[], &[], UNKNOWN);
    fs::rename(&other, file.with_extension("other")).unwrap();
    refused(
        &f,
        &[],
        &[("AGENT_SESSION_CODEX_RESUME_SCAN_MAX_ENTRIES", "1")],
        UNKNOWN,
    );
    fs::remove_file(file.with_extension("other")).unwrap();
    fs::hard_link(&file, file.with_extension("extra")).unwrap();
    refused(&f, &[], &[], UNKNOWN);
    fs::remove_file(file.with_extension("extra")).unwrap();
    let changed = fs::read_to_string(&file)
        .unwrap()
        .replace(CANARY, &"x".repeat(CANARY.len()));
    fs::write(&file, changed).unwrap();
    refused(&f, &[], &[], UNKNOWN);
    fs::remove_file(file).unwrap();
    refused(&f, &[], &[], "resume-history-missing");
}

#[test]
fn account_cwd_and_probe_failures_never_admit() {
    let f = deleted(false);
    refused(&f, &["--account", "other"], &[], "resume-account-mismatch");
    refused(
        &f,
        &["--cwd", f.state.to_str().unwrap()],
        &[],
        "resume-unsupported",
    );
    refused(&f, &["--agent-arg=--oss"], &[], "resume-unsupported");
    refused(
        &f,
        &[],
        &[("AGENT_SESSION_FAKE_TMUX_FAIL", "has-session")],
        UNKNOWN,
    );
    refused(
        &f,
        &[],
        &[("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "0")],
        "resume-source-live",
    );
    let broker = f._tmp.path().join("broker");
    fs::write(
        &broker,
        fs::read_to_string(&broker)
            .unwrap()
            .replace("original", "other"),
    )
    .unwrap();
    refused(
        &f,
        &["--account", "original"],
        &[],
        "resume-account-mismatch",
    );
}

#[test]
fn live_prior_boundary_and_unreadable_source_scan_block_recovery() {
    let f = deleted(false);
    let invalid = f.state.join("sessions/unreadable");
    fs::create_dir_all(&invalid).unwrap();
    fs::write(invalid.join("session.json"), "invalid").unwrap();
    refused(&f, &[], &[], UNKNOWN);
    fs::remove_file(invalid.join("session.json")).unwrap();
    fs::remove_dir(invalid).unwrap();
    let pane = crate::cli::spawn_test_process_group();
    let path = receipt(&f);
    let prior = f.record["delete_tmux_prior_identities"][0]["pane_pid"].to_string();
    let raw = fs::read_to_string(&path).unwrap().replace(
        &format!("\"pane_pid\":{prior},\"process_group_id\":{prior}"),
        &format!(
            "\"pane_pid\":{},\"process_group_id\":{}",
            pane.pid(),
            pane.pid()
        ),
    );
    assert!(raw.contains(&format!("\"pane_pid\":{}", pane.pid())));
    fs::write(&path, &raw).unwrap();
    rewrite_registry(&f.state, |r| {
        r["deleted_codex"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap()["digest"] = json!(agent_session::coordination::digest_bytes(raw.as_bytes()))
    });
    refused(&f, &[], &[], UNKNOWN);
}

#[test]
fn final_admission_rejects_even_valid_replacement_evidence_and_late_sources() {
    for case in [
        "history",
        "receipt",
        "source",
        "empty-directory",
        "unrelated",
    ] {
        let f = deleted(false);
        let dir = f._tmp.path();
        let quote = |p: &Path| shell_words::quote(p.to_str().unwrap()).into_owned();
        let staged = dir.join("staged");
        let hook = match case {
            "history" => format!("echo changed >> {}", quote(&rollout(&f))),
            "empty-directory" => format!("mkdir {}", quote(&f.session)),
            "unrelated" => {
                let mut record = f.record.clone();
                record["provider_resume"]["session_id"] = json!(uuid::Uuid::new_v4().to_string());
                fs::write(&staged, record.to_string()).unwrap();
                format!(
                    "mkdir {} && cp {} {}",
                    quote(&f.session),
                    quote(&staged),
                    quote(&f.session.join("session.json"))
                )
            }
            "source" => {
                let mut record = f.record.clone();
                record["id"] = json!("late");
                record["tmux_runtime_never_launched"] = json!(incarnation(&f));
                let late = f.state.join("sessions/late");
                fs::create_dir_all(&late).unwrap();
                fs::write(f.state.join("session-locks/late.lock"), "").unwrap();
                fs::write(&staged, record.to_string()).unwrap();
                format!(
                    "cp {} {}",
                    quote(&staged),
                    quote(&late.join("session.json"))
                )
            }
            _ => {
                let path = receipt(&f);
                let id = uuid::Uuid::new_v4().to_string();
                let raw = fs::read_to_string(&path)
                    .unwrap()
                    .replace(path.file_stem().unwrap().to_str().unwrap(), &id);
                nils_common::fs::write_atomic(
                    &path.with_file_name(format!("{id}.json")),
                    raw.as_bytes(),
                    0o600,
                )
                .unwrap();
                let mut registry = load_coordination_registry(&f.state);
                let entry = registry["deleted_codex"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .next()
                    .unwrap();
                entry["receipt_id"] = json!(id);
                entry["digest"] = json!(agent_session::coordination::digest_bytes(raw.as_bytes()));
                write_private_json(&staged, &registry);
                format!(
                    "mv {} {}",
                    quote(&staged),
                    quote(&f.state.join("coordination/registry.json"))
                )
            }
        };
        crate::start_resume::codex::on_prepare(
            &dir.join("provider-bin"),
            &dir.join("counter"),
            &hook,
        );
        let result = resume(&f, &["--id", "raced"], &[]);
        assert_eq!(result["error"]["code"], UNKNOWN, "{case} {result}");
        assert!(
            fs::read_to_string(dir.join("counter"))
                .unwrap()
                .trim()
                .parse::<u32>()
                .unwrap()
                >= 3
        );
        assert_eq!(launches(&f), 0);
        assert!(!f.state.join("sessions/raced").exists());
        if case == "receipt" {
            assert_eq!(resume(&f, &["--check-resume"], &[])["ok"], true);
        }
    }
}

#[test]
fn simultaneous_starts_launch_exactly_once() {
    let f = deleted(false);
    let gate = std::sync::Barrier::new(2);
    let start = |id: &str| {
        gate.wait();
        resume(&f, &["--id", id], &[])
    };
    let pair = thread::scope(|scope| {
        let other = scope.spawn(|| start("first"));
        [start("second"), other.join().unwrap()]
    });
    assert_eq!(
        pair.iter().filter(|v| v["ok"] == true).count(),
        1,
        "{pair:?}"
    );
    assert_eq!(launches(&f), 1);
    assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
}

#[test]
fn conversation_timeout_preserves_authority() {
    let f = deleted(false);
    let key = agent_session::coordination::digest_bytes(format!("codex:{THREAD}").as_bytes());
    let guard = fs::File::open(
        f.state
            .join(format!("coordination/provider-resume-{key}.lock")),
    )
    .unwrap();
    guard.lock().unwrap();
    let result = resume(&f, &["--id", "blocked"], &[]);
    assert_eq!(result["error"]["code"], "resume-source-live");
    assert_eq!(launches(&f), 0);
    drop(guard);
    assert_eq!(resume(&f, &["--check-resume"], &[])["ok"], true);
}

#[test]
fn claim_remains_spent_on_prelaunch_failure_and_lost_launch_result() {
    for failure in ["before", "during", "after"] {
        let f = deleted(false);
        let (extra, env): (&[&str], &[(&str, &str)]) = match failure {
            "before" => (&["--prompt-file", "missing-file"], &[]),
            "during" => (&[], &[("AGENT_SESSION_FAKE_TMUX_FAIL", "new-session")]),
            _ => (
                &[],
                &[("AGENT_SESSION_FAKE_TMUX_FAIL_AFTER", "new-session")],
            ),
        };
        let result = resume(&f, extra, env);
        assert_eq!(result["ok"], false, "{failure} {result}");
        assert_eq!(
            launches(&f),
            usize::from(failure != "before"),
            "{failure} {result}"
        );
        if failure == "before" {
            assert_eq!(result["error"]["code"], "prompt-file-read-failed");
        }
        assert!(
            load_coordination_registry(&f.state)["deleted_codex"].is_null(),
            "{failure}"
        );
        let again = resume(&f, &["--id", "retry"], &[]);
        assert_eq!(again["ok"], false, "{again}");
        assert_eq!(launches(&f), usize::from(failure != "before"));
    }
}

#[test]
fn newer_deletion_without_recovery_retires_old_entry() {
    for leave in [false, true] {
        let f = deleted(false);
        let newer = f.state.join("sessions/newer");
        fs::create_dir_all(&newer).unwrap();
        let mut record = f.record.clone();
        record["id"] = json!("newer");
        record["runtime"]["kind"] = json!("tmux");
        record["runtime"]
            .as_object_mut()
            .unwrap()
            .retain(|k, _| !k.starts_with("codex_app_server"));
        record["runtime"]["launch_id"] = json!("newer-launch");
        record["tmux_runtime_never_launched"] = json!("newer-launch");
        record
            .as_object_mut()
            .unwrap()
            .remove("delete_tmux_identity");
        record
            .as_object_mut()
            .unwrap()
            .remove("delete_tmux_prior_identities");
        fs::write(newer.join("session.json"), record.to_string()).unwrap();
        let mut args = vec![
            "--state-dir",
            f.state.to_str().unwrap(),
            "delete",
            "newer",
            "--tmux-bin",
            f.tmux.to_str().unwrap(),
            "--format",
            "json",
        ];
        if leave {
            args.push("--leave-processes");
        }
        let out = run(
            f._tmp.path(),
            &args,
            &[
                (
                    "AGENT_SESSION_FAKE_TMUX_LOG",
                    f._tmp.path().join("tmux.log").to_str().unwrap(),
                ),
                ("AGENT_SESSION_FAKE_TMUX_ABSENT", "1"),
            ],
        );
        assert_eq!(out.code, 0, "{}", out.stdout_text());
        assert!(load_coordination_registry(&f.state)["deleted_codex"].is_null());
        refused(&f, &[], &[], UNKNOWN);
    }
}

#[test]
fn daemon_cannot_use_the_same_valid_local_receipt() {
    let f = deleted(false);
    assert_eq!(resume(&f, &["--check-resume"], &[])["ok"], true);
    let response = crate::start_resume::console::deleted_codex_check(f._tmp.path());
    assert_eq!(response["error"]["code"], UNKNOWN, "{response}");
    assert!(!response.to_string().contains(CANARY));
    assert_eq!(launches(&f), 0);
    assert_eq!(resume(&f, &["--check-resume"], &[])["ok"], true);
}

#[test]
fn provider_root_substitution_and_source_id_reuse_refuse() {
    let f = deleted(false);
    let dir = f._tmp.path();
    let root = dir.join("provider");
    let moved = dir.join("moved");
    fs::rename(&root, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &root).unwrap();
    refused(&f, &[], &[], UNKNOWN);
    fs::remove_file(&root).unwrap();
    fs::rename(moved, root).unwrap();
    let out = resume(&f, &["--id", ID], &[]);
    assert_eq!(out["error"]["code"], UNKNOWN);
    assert_eq!(launches(&f), 0);
    assert_eq!(resume(&f, &["--check-resume"], &[])["ok"], true);
    assert_eq!(resume(&f, &["--id", "replacement"], &[])["ok"], true);
    assert_eq!(launches(&f), 1);
}

#[path = "crossed_ids.rs"]
mod crossed_ids;
