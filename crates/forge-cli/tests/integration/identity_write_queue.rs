//! Replay and observation of queued writes: a job is sent once, after its reset time, as
//! the principal it was queued under.
use super::identity_read_fallback::{Fixture, error_json, queue_files, text};
use nils_test_support::bin::resolve;
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

const COMMENT: &[&str] = &["issue", "comment", "1", "--body", "hello"];
const FUTURE_RESET: &str = "4102444800";
const RUN: &[&str] = &["identity", "queue", "run"];

fn queue(f: &Fixture, reset: Option<&str>) -> String {
    let env: Vec<(&str, &str)> = reset.map(|r| ("FIXTURE_RESET", r)).into_iter().collect();
    let out = f.run("primary", COMMENT, &env);
    error_json(&out)["error"]["details"]["job_id"]
        .as_str()
        .unwrap_or_else(|| panic!("not queued: {}", text(&out)))
        .to_string()
}

fn results(out: &std::process::Output) -> Vec<String> {
    error_json(out)["data"]["results"]
        .as_array()
        .unwrap_or_else(|| panic!("no results: {}", text(out)))
        .iter()
        .map(|r| r["result"].as_str().unwrap().to_string())
        .collect()
}

fn outcomes(f: &Fixture, outcome: &str) -> Vec<serde_json::Value> {
    f.audit()
        .into_iter()
        .filter(|r| r["outcome"] == outcome)
        .collect()
}

#[test]
fn a_job_is_not_sent_before_its_reset_time() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, Some(FUTURE_RESET));
    let out = f.run("", RUN, &[]);
    assert_eq!(results(&out), ["not_due"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary"]);
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "pending");
    assert_eq!(shown["data"]["jobs"][0]["not_before"], 4_102_444_800_i64);
}

#[test]
fn a_due_job_is_sent_once_with_its_original_arguments_as_its_own_principal() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    // The replaying process asserts another principal; the job keeps its own.
    let out = f.run("", RUN, &[("FORGE_IDENTITY_PRINCIPAL", "reader")]);
    assert_eq!(results(&out), ["succeeded"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary", "primary"]);
    let argvs = f.argvs();
    assert_eq!(argvs.len(), 2);
    assert_eq!(argvs[0], argvs[1]);

    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "succeeded");
    let replayed = outcomes(&f, "write_replayed");
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0]["job_id"], id.as_str());
    assert_eq!(replayed[0]["principal"], "worker");
    assert_eq!(replayed[0]["result"], "succeeded");
    assert!(queue_files(&f, "pending").is_empty());

    // A second run finds nothing to send.
    let again = f.run("", RUN, &[]);
    assert!(results(&again).is_empty(), "{}", text(&again));
    assert_eq!(f.calls(), ["primary", "primary"]);
}

#[test]
fn two_concurrent_replayers_send_a_job_exactly_once() {
    let f = Fixture::new(false, "widget");
    queue(&f, None);
    let spawn = || {
        f.command("", RUN, &[("FIXTURE_SLOW", "1")])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (a, b) = (spawn(), spawn());
    let mut all: Vec<String> = [a, b]
        .into_iter()
        .flat_map(|child| results(&child.wait_with_output().unwrap()))
        .collect();
    all.sort();
    assert_eq!(all, ["claimed_elsewhere", "succeeded"]);
    // The original call and exactly one replay.
    assert_eq!(f.calls(), ["primary", "primary"]);
}

#[test]
fn a_replay_that_is_limited_again_returns_to_pending_with_an_attempt_counted() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    let out = f.run("primary", RUN, &[]);
    assert_eq!(results(&out), ["rate_limited_again"], "{}", text(&out));
    assert_eq!(queue_files(&f, "pending").len(), 1);
    assert!(queue_files(&f, "running").is_empty());
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "pending");
    assert_eq!(shown["data"]["jobs"][0]["attempts"], 1);
    // It was not queued a second time, and was tried once.
    assert_eq!(f.calls(), ["primary", "primary"]);
    assert_eq!(
        outcomes(&f, "write_replayed")[0]["result"],
        "rate_limited_again"
    );
}

#[test]
fn a_job_left_running_by_a_crash_is_unknown_and_never_replayed() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    let state = f.home.path().join("state/forge-cli/write-queue");
    fs::rename(
        state.join(format!("pending/{id}.json")),
        state.join(format!("running/{id}.json")),
    )
    .unwrap();
    let out = f.run("", RUN, &[]);
    assert!(results(&out).is_empty(), "{}", text(&out));
    assert_eq!(f.calls(), ["primary"]);
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "unknown");
}

const SESSION_POLICY: &str =
    include_str!("../../../nils-common/tests/fixtures/identity/policy.toml");

#[test]
fn a_session_bound_to_another_principal_skips_the_job() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join("forge-cli")).unwrap();
    let policy = format!(
        "require_session_binding = true\n{SESSION_POLICY}\n[[launch_rules]]\nid='ordinary'\ninitiator='operator'\nprincipal='contributor'\n[[launch_rules]]\nid='review'\ninitiator='operator'\nrole='reviewer'\nprincipal='coordinator'\n"
    );
    fs::write(home.path().join("forge-cli/identity.toml"), policy).unwrap();
    let broker = home.path().join("agent-session");
    fs::write(&broker, "#!/bin/sh\nprintf '%s' \"$FIXTURE_PROJECTION\"\n").unwrap();
    fs::set_permissions(&broker, fs::Permissions::from_mode(0o700)).unwrap();
    let gh = home.path().join("gh");
    fs::write(
        &gh,
        "#!/bin/sh\necho sent >> \"$FIXTURE_CALL_LOG\"\nexit 99\n",
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();

    // A job queued by `contributor`, written as the store would.
    let id = "0123456789abcdef0123456789abcdef";
    let root = home.path().join("state/forge-cli/write-queue");
    for dir in ["pending", "payloads", "running", "done"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::set_permissions(root.join(dir), fs::Permissions::from_mode(0o700)).unwrap();
    }
    for dir in [root.clone(), home.path().join("state/forge-cli")] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let job = serde_json::json!({
        "schema_version": "forge-cli.write-queue.job.v1", "id": id, "principal": "contributor",
        "host": "github.com", "repo": "sandbox/widget", "operation": "api_write",
        "command": null, "caller_site": null, "program": "gh",
        "argv": ["api", "repos/sandbox/widget/issues/1/comments", "-f", "body=x"],
        "payload_files": 0, "not_before": 0, "created_at": 0, "attempts": 0
    });
    let path = root.join(format!("pending/{id}.json"));
    fs::write(&path, job.to_string()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    let out = Command::new(resolve("forge-cli"))
        .current_dir(home.path())
        .args(["--format", "json", "identity", "queue", "run"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("FORGE_IDENTITY_AGENT_SESSION_BIN", &broker)
        .env("FORGE_CLI_GH_BIN", &gh)
        .env("FIXTURE_CALL_LOG", home.path().join("calls"))
        .env("AGENT_SESSION_ID", "review-session")
        .env("AGENT_SESSION_RUNTIME_ID", "generation-a")
        .env_remove("FORGE_IDENTITY_PRINCIPAL")
        .env_remove("FORGE_IDENTITY_SESSION")
        .env(
            "FIXTURE_PROJECTION",
            serde_json::json!({"schema_version":"cli.agent-session.broker-identity.v1","ok":true,"data":{
                "schema_version":"agent-session.forge-binding.v1","session_id":"review-session",
                "session_incarnation":"generation-a","session_created_at":"2026-10-01T00:00:00Z",
                "root":{"machine":"launch-source","session_id":"root-session","session_created_at":"2026-10-01T00:00:00Z"},
                "parent":null,"initiator":"operator","role":"reviewer"
            }})
            .to_string(),
        )
        .output()
        .unwrap();
    let envelope = error_json(&out);
    assert_eq!(
        envelope["data"]["results"][0]["result"],
        "skipped",
        "{}",
        text(&out)
    );
    assert_eq!(
        envelope["data"]["results"][0]["error_kind"],
        "identity_session_principal_mismatch"
    );
    assert!(path.exists(), "the skipped job stays pending");
    assert!(!home.path().join("calls").exists(), "nothing was sent");
    let audit =
        fs::read_to_string(home.path().join("state/forge-cli/identity-audit.jsonl")).unwrap();
    assert!(audit.contains("write_replay_skipped"), "{audit}");
}
