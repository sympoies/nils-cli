use pretty_assertions::assert_eq;
use serde_json::json;

use super::coordination::{capability, data, init_checkout, run_with_env, seed_brokers_at};

#[test]
fn gitlab_advice_distinguishes_groups_and_keeps_shortened_claims_visible_on_one_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let left = tmp.path().join("left");
    let right = tmp.path().join("right");
    init_checkout(&left, "https://forge.example.test/alpha/sub/widget.git");
    init_checkout(&right, "git@forge.example.test:beta/sub/widget.git");
    seed_brokers_at(
        &state,
        &[
            (
                "first",
                "first-launch",
                "first-fixture-capability-material-0001",
                &left,
                Some("advisory"),
            ),
            (
                "second",
                "second-launch",
                "second-fixture-capability-material-0001",
                &left,
                Some("advisory"),
            ),
            (
                "other",
                "other-launch",
                "other-fixture-capability-material-0001",
                &right,
                Some("advisory"),
            ),
        ],
    );
    let call = |id: &str, args: &[&str]| {
        let mut argv = vec!["work-context"];
        argv.extend_from_slice(args);
        argv.extend(["--format", "json"]);
        let output = run_with_env(
            tmp.path(),
            &argv,
            &[
                ("AGENT_SESSION_ID", id),
                ("AGENT_SESSION_CAPABILITY_FILE", &capability(&state, id)),
                ("AGENT_SESSION_STATE_DIR", state.to_str().unwrap()),
            ],
        );
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        data(&output)
    };
    let old = call(
        "first",
        &["set", "--repository", "sub/widget", "--path", "src/"],
    );
    let kept = call("first", &["set", "--if-absent"]);
    assert_eq!(kept["context"]["repositories"], json!(["sub/widget"]));
    let advice = call("second", &["advise"]);
    assert_eq!(advice["reasons"][0]["code"], "same-worktree");
    assert_eq!(advice["peers"][0]["session_id"], "first");
    assert_eq!(advice["peers"].as_array().unwrap().len(), 1);
    let full = call("first", &["set", "--path", "src/", "--issue", "7"]);
    assert_eq!(full["context"]["worktrees"], old["context"]["worktrees"]);
    assert_eq!(full["context"]["repositories"], json!(["alpha/sub/widget"]));
    assert_eq!(
        full["context"]["scopes"][0]["repository"],
        "alpha/sub/widget"
    );
    assert_eq!(
        full["context"]["provider_refs"][0]["repository"],
        "alpha/sub/widget"
    );
    assert_eq!(
        call("other", &["status"])["presence"]["repository"],
        "beta/sub/widget"
    );
    assert_eq!(call("other", &["advise"])["peers"], json!([]));
}

#[test]
fn gitlab_admission_requires_redeclaring_the_full_checkout_scope() {
    use super::coordination::{
        run, seed_activity_state, seed_live_runtime_identity, write_private_json,
    };
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let checkout = tmp.path().join("checkout");
    init_checkout(&checkout, "https://forge.example.test/alpha/sub/widget.git");
    seed_brokers_at(
        &state,
        &[(
            "author",
            "launch",
            "author-fixture-capability-material-0001",
            &checkout,
            Some("enforce"),
        )],
    );
    seed_activity_state(
        &state,
        "author",
        "launch",
        "working",
        json!({
            "provider_turn_id": "fixture-turn", "started_at": "2030-01-01T00:00:01Z"
        }),
        serde_json::Value::Null,
    );
    let _runtime = seed_live_runtime_identity(&state, "author", "launch", 181);
    let cap = capability(&state, "author");
    let env = [
        ("AGENT_SESSION_ID", "author"),
        ("AGENT_SESSION_CAPABILITY_FILE", cap.as_str()),
        ("AGENT_SESSION_STATE_DIR", state.to_str().unwrap()),
    ];
    let set = |repo: &str| {
        let output = run_with_env(
            &checkout,
            &[
                "work-context",
                "set",
                "--repository",
                repo,
                "--path",
                "src/",
                "--format",
                "json",
            ],
            &env,
        );
        assert_eq!(output.code, 0, "{}", output.stdout_text());
        data(&output)["context"].clone()
    };
    let targets = tmp.path().join("targets.json");
    let token = tmp.path().join("fixture-token");
    write_private_json(&token, &json!("fixture-operation"));
    let admit = |claim: &serde_json::Value, repo: &str, key: &str| {
        write_private_json(
            &targets,
            &json!({
                "schema_version": "agent-session.operation-targets.v1",
                "targets": [{"kind": "path-exact", "repository": repo, "value": "src/lib.rs"}]
            }),
        );
        run(
            &checkout,
            &[
                "--state-dir",
                state.to_str().unwrap(),
                "work-context",
                "admit",
                "--session",
                "author",
                "--claim",
                claim["claim_id"].as_str().unwrap(),
                "--if-revision",
                &claim["revision"].to_string(),
                "--targets-file",
                targets.to_str().unwrap(),
                "--operation",
                "edit",
                "--execution-token-file",
                token.to_str().unwrap(),
                "--capability-file",
                &cap,
                "--idempotency-key",
                key,
                "--format",
                "json",
            ],
        )
    };
    let short = set("sub/widget");
    let denied = admit(&short, "sub/widget", "short-target");
    assert_eq!(
        denied.stdout_json()["error"]["code"],
        "uncovered-mutation-scope"
    );
    let denied = admit(&short, "alpha/sub/widget", "short-claim");
    assert_eq!(
        denied.stdout_json()["error"]["code"],
        "uncovered-mutation-scope"
    );
    let full = set("alpha/sub/widget");
    let allowed = admit(&full, "alpha/sub/widget", "complete-path");
    assert_eq!(allowed.code, 0, "{}", allowed.stdout_text());
}
