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
    // The decision to send is recorded before the request, the outcome after it.
    let replayed = outcomes(&f, "write_replayed");
    let sequence: Vec<_> = replayed
        .iter()
        .map(|r| r["result"].as_str().unwrap())
        .collect();
    assert_eq!(sequence, ["sending", "succeeded"]);
    assert_eq!(replayed[1]["job_id"], id.as_str());
    assert_eq!(replayed[1]["principal"], "worker");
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
    all.retain(|result| result != "claimed_elsewhere");
    assert_eq!(all, ["succeeded"]);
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
        outcomes(&f, "write_replayed")[1]["result"],
        "rate_limited_again"
    );
}

#[test]
fn a_job_that_keeps_being_limited_fails_after_three_attempts() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.extend(results(&f.run("primary", RUN, &[])));
    }
    assert_eq!(seen, ["rate_limited_again", "rate_limited_again", "failed"]);
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "failed");
    assert_eq!(
        shown["data"]["jobs"][0]["error_kind"],
        "backend_rate_limited"
    );
    assert!(queue_files(&f, "pending").is_empty());
}

#[test]
fn a_replay_refused_before_sending_stays_pending_and_can_run_later() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    // The credential is not available to this replay, so nothing can be sent.
    let out = f.run("", RUN, &[("FIXTURE_PRIMARY_CREDENTIAL", "")]);
    assert_eq!(results(&out), ["skipped"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary"]);
    assert_eq!(queue_files(&f, "pending").len(), 1);
    assert_eq!(outcomes(&f, "write_replay_skipped").len(), 1);
    // Once it can be authorized, the same job is sent.
    let again = f.run("", RUN, &[]);
    assert_eq!(results(&again), ["succeeded"], "{}", text(&again));
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "succeeded");
}

#[test]
fn a_request_that_ran_is_never_sent_again_even_when_its_audit_could_not_be_finished() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    let audit = f.home.path().join("state/forge-cli/identity-audit.jsonl");
    // The shim makes the audit file read-only while the request runs, so the record of its
    // execution cannot be written: the request happened, and the job must not be retried.
    let out = f.run("", RUN, &[("FIXTURE_LOCK_AUDIT", audit.to_str().unwrap())]);
    fs::set_permissions(&audit, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(results(&out), ["failed"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary", "primary"]);
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "failed");
    assert_eq!(
        shown["data"]["jobs"][0]["error_kind"],
        "identity_audit_failed_after_execution"
    );
    assert!(results(&f.run("", RUN, &[])).is_empty());
    assert_eq!(f.calls(), ["primary", "primary"]);
}

#[test]
fn a_permanent_refusal_fails_the_job_instead_of_leaving_it_pending() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    // The policy no longer lets the principal write.
    let policy = f.home.path().join("forge-cli/identity.toml");
    let text_ = fs::read_to_string(&policy).unwrap();
    fs::write(
        &policy,
        text_.replacen(
            "operations = [\"api_read\", \"api_write\", \"git_read\", \"git_push\", \"commit\"]",
            "operations = [\"api_read\"]",
            1,
        ),
    )
    .unwrap();
    let out = f.run("", RUN, &[]);
    assert_eq!(results(&out), ["failed"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary"]);
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "failed");
    assert_eq!(
        shown["data"]["jobs"][0]["error_kind"],
        "identity_operation_denied"
    );
    let again = f.run("", &["identity", "queue", "run", "--id", &id], &[]);
    assert!(again.status.success(), "failed job should be known");
    let result = &error_json(&again)["data"]["results"][0];
    assert_eq!(result["result"], "failed");
    assert_eq!(result["error_kind"], "identity_operation_denied");
    assert_eq!(f.calls(), ["primary"]);
    assert!(queue_files(&f, "pending").is_empty());
}

#[test]
fn a_replay_whose_send_cannot_be_recorded_is_skipped_before_the_request() {
    let f = Fixture::new(false, "widget");
    queue(&f, None);
    let audit = f.home.path().join("state/forge-cli/identity-audit.jsonl");
    fs::set_permissions(&audit, fs::Permissions::from_mode(0o400)).unwrap();
    let out = f.run("", RUN, &[]);
    fs::set_permissions(&audit, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(results(&out), ["skipped"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary"]);
    assert_eq!(queue_files(&f, "pending").len(), 1);
    assert_eq!(results(&f.run("", RUN, &[])), ["succeeded"]);
}

#[test]
fn a_job_that_is_both_pending_and_running_is_unknown_and_not_sent() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    let root = f.home.path().join("state/forge-cli/write-queue");
    // A claim that linked the job into `running` but never removed it from `pending`.
    fs::hard_link(
        root.join(format!("pending/{id}.json")),
        root.join(format!("running/{id}.json")),
    )
    .unwrap();
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(shown["data"]["jobs"][0]["state"], "unknown");
    assert_eq!(results(&f.run("", RUN, &[])), ["claimed_elsewhere"]);
    assert_eq!(f.calls(), ["primary"]);
}

#[test]
fn a_job_whose_content_no_longer_matches_its_id_is_failed_and_not_sent() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    let path = f
        .home
        .path()
        .join(format!("state/forge-cli/write-queue/pending/{id}.json"));
    let tampered = fs::read_to_string(&path)
        .unwrap()
        .replace("hello", "goodbye");
    fs::write(&path, tampered).unwrap();
    let out = f.run("", RUN, &[]);
    assert_eq!(results(&out), ["failed"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary"]);
    let shown = error_json(&f.run("", &["identity", "queue", "show", &id], &[]));
    assert_eq!(
        shown["data"]["jobs"][0]["error_kind"],
        "write_queue_job_invalid"
    );
}

#[test]
fn replay_works_when_the_policy_only_applies_to_an_asserted_principal() {
    let f = Fixture::new(false, "widget");
    queue(&f, None);
    let policy = f.home.path().join("forge-cli/identity.toml");
    let text_ = fs::read_to_string(&policy).unwrap();
    fs::write(
        &policy,
        text_.replacen(
            "version = 1\n",
            "version = 1\nactivation = \"asserted-only\"\n",
            1,
        ),
    )
    .unwrap();
    let out = f
        .command("", RUN, &[])
        .env_remove("FORGE_IDENTITY_PRINCIPAL")
        .output()
        .unwrap();
    assert_eq!(results(&out), ["succeeded"], "{}", text(&out));
    assert_eq!(f.calls(), ["primary", "primary"]);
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
    let argv = [
        "api",
        "repos/sandbox/widget/issues/1/comments",
        "-f",
        "body=x",
    ];
    let path = pending_job(home.path(), "contributor", &argv);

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

#[test]
fn explicit_replay_reports_completed_jobs_and_rejects_unknown_ids() {
    let f = Fixture::new(false, "widget");
    let id = queue(&f, None);
    let run = |id: &str| f.run("", &["identity", "queue", "run", "--id", id], &[]);
    assert_eq!(results(&run(&id)), ["succeeded"]);
    let again = run(&id);
    assert!(again.status.success(), "finished job should be known");
    assert_eq!(results(&again), ["succeeded"]);
    let out = run(&"0".repeat(32));
    assert_eq!(error_json(&out)["error"]["code"], "write_queue_job_unknown");
    assert!(!out.status.success());
    assert_eq!(f.calls(), ["primary", "primary"]);
}

#[test]
fn dequeue_throttle_never_persists_a_job_or_switches_identity() {
    for gate in ["on", "off"] {
        let f = Fixture::new(true, "widget");
        let gh = f.home.path().join("gh");
        let script = fs::read_to_string(&gh).unwrap().replace(
            "test -z \"$FIXTURE_SLOW\"",
            r#"case "$*" in
  *ForgeQueueObservation*)
    echo '{"data":{"repository":{"pullRequest":{"number":7,"state":"OPEN","id":"PR","headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","autoMergeRequest":null,"isInMergeQueue":true,"mergeQueueEntry":{"id":"ENTRY","position":1,"pullRequest":{"id":"PR","headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}}}}}'
    exit 0;;
esac
test -z "$FIXTURE_SLOW""#);
        fs::write(gh, script).unwrap();
        let out = f.run(
            "primary",
            &[
                "pr",
                "dequeue",
                "7",
                "--expected-head",
                &"a".repeat(40),
                "--reason",
                "yield for release",
            ],
            &[("FORGE_CLI_RATE_LIMIT_GATE", gate)],
        );
        assert_eq!(
            error_json(&out)["error"]["code"],
            "dequeue_unknown",
            "{}",
            text(&out)
        );
        assert_eq!(f.calls(), ["primary", "primary", "primary"]);
        assert_eq!(
            f.argvs()
                .iter()
                .filter(|a| a.contains("dequeuePullRequest"))
                .count(),
            1
        );
        assert!(queue_files(&f, "pending").is_empty());
        assert!(outcomes(&f, "write_queued").is_empty());
        if gate == "off" {
            let authorized = outcomes(&f, "authorized");
            assert_eq!(
                authorized
                    .iter()
                    .map(|v| v["operation"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["api_read", "api_write", "api_read"]
            );
        }
    }
}

fn pending_job(home: &std::path::Path, principal: &str, argv: &[&str]) -> std::path::PathBuf {
    // The id is the digest of the job content, as the store derives it.
    let id = {
        use sha2::{Digest, Sha256};
        let content = serde_json::json!({
            "schema": "forge-cli.write-queue.job.v1", "principal": principal,
            "host": "github.com", "repo": "sandbox/widget", "program": "gh", "argv": argv,
        });
        let digest = Sha256::digest(content.to_string().as_bytes());
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()[..32]
            .to_string()
    };
    let id = id.as_str();
    let root = home.join("state/forge-cli/write-queue");
    for dir in ["pending", "payloads", "running", "done"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::set_permissions(root.join(dir), fs::Permissions::from_mode(0o700)).unwrap();
    }
    for dir in [root.clone(), home.join("state/forge-cli")] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let job = serde_json::json!({
        "schema_version": "forge-cli.write-queue.job.v1", "id": id, "principal": principal,
        "host": "github.com", "repo": "sandbox/widget", "operation": "api_write",
        "command": null, "caller_site": null, "program": "gh",
        "argv": argv,
        "payloads": [], "not_before": 0, "created_at": 0, "attempts": 0
    });
    let path = root.join(format!("pending/{id}.json"));
    fs::write(&path, job.to_string()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    path
}

#[test]
fn replay_refuses_raw_protection_writes_and_opaque_graphql() {
    for argv in [
        &["api", "-X", "PUT", "repos/sandbox/widget/rulesets/7"][..],
        &[
            "api",
            "repos/sandbox/widget/branches/main/protection",
            "-X",
            "PUT",
        ],
        &["api", "graphql", "--input", "plan"],
        &[
            "api",
            "graphql",
            "-f",
            "query=mutation M { edit: updateBranchProtectionRule(input:$input){clientMutationId} }",
        ],
        &[
            "api",
            "graphql",
            "-f",
            "query=mutation M { updateRepositoryRuleset(input:$input){clientMutationId} }",
        ],
        &["api", "graphql", "-f", "query=unknown"],
    ] {
        let f = Fixture::new(true, "widget");
        pending_job(f.home.path(), "worker", argv);
        let out = f.run("", RUN, &[]);
        let result = &error_json(&out)["data"]["results"][0];
        assert_eq!(
            result["error_kind"], "identity_operation_denied",
            "{argv:?}"
        );
        assert_eq!(result["result"], "failed");
        assert!(f.calls().is_empty());
    }
}
