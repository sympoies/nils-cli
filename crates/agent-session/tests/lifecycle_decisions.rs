use nils_common::lifecycle::*;
use nils_test_support::cmd::{CmdOptions, CmdOutput, run_resolved};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value as Json, json};

fn identity(id: &str) -> Identity {
    Identity {
        machine: "node".into(),
        session_id: id.into(),
        created_at: 10,
        incarnation: "run".into(),
    }
}

fn item(id: &str) -> Json {
    let target = identity(id);
    json!({
        "correlation_id": id,
        "input": {
            "actor": identity("caller"), "as_of": 100,
            "intent": {
                "request_id": "request", "action": "Close", "mode": "Manual",
                "target": target, "reason_code": "finished"
            },
            "policy": {"revision": 1, "max_age_seconds": 20},
            "facts": {"action": "Close", "target": target, "samples": []}
        }
    })
}

fn inspect(bytes: &[u8]) -> CmdOutput {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    for program in ["tmux", "git", "forge-cli", "gh", "codex", "claude"] {
        nils_test_support::fs::write_executable_in_dir(
            root.path(),
            program,
            "#!/bin/sh\necho invoked > \"$HOME/invoked\"\nexit 1\n",
        );
    }
    let options = CmdOptions::new()
        .without_ambient_managed_session_env()
        .with_cwd(root.path())
        .with_env("PATH", root.path().to_str().unwrap())
        .with_env("XDG_CONFIG_HOME", root.path().to_str().unwrap())
        .with_env("XDG_STATE_HOME", root.path().to_str().unwrap())
        .with_env("HOME", root.path().to_str().unwrap())
        .with_env("AGENT_SESSION_STATE_DIR", state.to_str().unwrap())
        .with_stdin_bytes(bytes);
    let run = || {
        run_resolved(
            "agent-session",
            &["lifecycle-decide", "--batch-stdin", "--format", "json"],
            &options,
        )
    };
    let out = run();
    assert!(!state.exists());
    std::fs::create_dir(&state).unwrap();
    let registry = state.join("registry.json");
    std::fs::write(&registry, b"fixture").unwrap();
    let again = run();
    assert_eq!(out.stdout, again.stdout);
    assert_eq!(std::fs::read_dir(&state).unwrap().count(), 1);
    assert_eq!(std::fs::read(&registry).unwrap(), b"fixture");
    assert!(!root.path().join("invoked").exists());
    assert!(!out.stdout_text().contains("canary"));
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    out
}

fn batch(items: &[Json]) -> Json {
    let request = json!({"schema_version": "agent-session.lifecycle-decide.v1", "items": items});
    let out = inspect(&serde_json::to_vec(&request).unwrap());
    let body = out.stdout_json();
    assert_eq!(
        body["ok"], true,
        "expected a successful lifecycle decision envelope"
    );
    assert_eq!(out.code, 0);
    assert_eq!(
        body["schema_version"],
        "cli.agent-session.lifecycle-decide.v1"
    );
    body["data"]["results"].clone()
}

#[test]
fn missing_mandatory_evidence_requires_refresh() {
    let rows = batch(&[item("empty")]);
    assert_eq!(rows[0]["correlation_id"], "empty");
    assert_eq!(rows[0]["decision"]["outcome"], "EvidenceNeeded");
    assert_eq!(rows[0]["decision"]["next"], "RefreshEvidence");
}

fn close_case(id: &str, offline: bool, observed_at: i64, revision: u64) -> (Json, Json) {
    use Field::*;
    use Obligation::*;
    let actor = identity("caller");
    let target = identity(id);
    let intent = Intent {
        request_id: "request".into(),
        action: Action::Close,
        mode: Mode::Manual,
        target: target.clone(),
        reason_code: "finished".into(),
    };
    let fields = [
        Unread,
        Working,
        Uncommitted,
        Unpushed,
        OpenPullRequests,
        Outstanding(Child),
        Outstanding(Work),
        Outstanding(Review),
        Outstanding(Delivery),
        Outstanding(Job),
        Outstanding(Ownership),
    ];
    let policy = Policy {
        actor: actor.clone(),
        intent: intent.clone(),
        revision: Revision(1),
        max_age_seconds: 20,
        exceptions: vec![],
        steps: vec![Stage {
            step: Step::Freeze,
            checks: fields.map(|field| (field, Rule::Equals(0))).into(),
        }],
    };
    let mut request = item(id);
    let mut samples = std::collections::BTreeMap::new();
    for field in fields {
        let remote = field == OpenPullRequests;
        let missing = offline && remote;
        let sample = Sample {
            value: (!missing).then_some(0),
            missing: missing.then_some(Missing::Offline),
            observed_at,
            source: if remote { "remote" } else { "native" }.into(),
            revision: Revision(if field == Unread { revision } else { 2 }),
            retry_at: missing.then_some(120),
        };
        request["input"]["facts"]["samples"].as_array_mut().unwrap().push(json!({
            "identity": target, "field": field, "unit": field.unit(), "value": sample.value,
            "missing": sample.missing, "observed_at": sample.observed_at, "source": sample.source,
            "revision": sample.revision, "retry_at": sample.retry_at,
        }));
        samples.insert((target.clone(), field), sample);
    }
    let facts = Facts {
        action: Action::Close,
        target,
        samples,
    };
    let expected = decide(&intent, &actor, &facts, &policy, &Prior::default(), 100);
    (request, json!(expected))
}

#[test]
fn independent_decisions_match_the_library_in_either_order() {
    let (healthy, a) = close_case("healthy", false, 95, 2);
    let (offline, b) = close_case("offline", true, 95, 2);
    assert_eq!(a["outcome"], "Eligible");
    assert_eq!(b["outcome"], "EvidenceNeeded");
    assert_eq!(b["next"], "RefreshEvidence");
    let remote = b["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["source"] == "remote")
        .unwrap();
    assert_eq!(remote["missing"], "Offline");
    assert!(remote["value"].is_null());
    for items in [
        vec![healthy.clone()],
        vec![offline.clone()],
        vec![healthy.clone(), offline.clone()],
        vec![offline, healthy],
    ] {
        let rows = batch(&items);
        assert_eq!(rows.as_array().unwrap().len(), items.len());
        for (i, input) in items.iter().enumerate() {
            assert_eq!(rows[i]["correlation_id"], input["correlation_id"]);
            let oracle = if input["correlation_id"] == "healthy" {
                &a
            } else {
                &b
            };
            assert_eq!(
                serde_json::to_vec(&rows[i]["decision"]).unwrap(),
                serde_json::to_vec(oracle).unwrap()
            );
        }
    }
}

#[test]
fn resampling_preserves_the_candidate_but_unread_revision_invalidates_it() {
    let (first, a) = close_case("target", false, 95, 2);
    let (fresh, b) = close_case("target", false, 96, 2);
    let (mut changed, c) = close_case("target", false, 96, 3);
    for (request, expected) in [(first, &a), (fresh, &b), (changed.clone(), &c)] {
        assert_eq!(&batch(&[request])[0]["decision"], expected);
    }
    assert_eq!(a["decision_id"], b["decision_id"]);
    assert_ne!(b["decision_id"], c["decision_id"]);
    assert_ne!(b["expected_versions"], c["expected_versions"]);
    changed["input"]["candidate"] = a["decision_id"].clone();
    let result = &batch(&[changed])[0]["decision"];
    assert_eq!(result["outcome"], "Changed");
    assert_eq!(result["next"], "Recompute");
}

#[test]
fn missing_or_mismatched_samples_cannot_authorize_close() {
    let (mut request, _) = close_case("target", false, 95, 2);
    let samples = &mut request["input"]["facts"]["samples"];
    samples[0]["identity"]["incarnation"] = json!("other");
    samples[1]["value"] = json!(1);
    let denial = &batch(&[request.clone()])[0]["decision"];
    assert_eq!(denial["outcome"], "Denied");
    assert_eq!(denial["reasons"][0]["code"], "Blocked");
    assert_eq!(denial["reasons"][1]["code"], "Missing");
    assert_eq!(denial["evidence"][0]["missing"], "Absent");
    request["input"]["facts"]["samples"][1]["value"] = json!(0);
    assert_eq!(
        batch(&[request.clone()])[0]["decision"]["outcome"],
        "EvidenceNeeded"
    );
    request["input"]["facts"]["samples"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    assert_eq!(
        batch(&[request])[0]["decision"]["outcome"],
        "EvidenceNeeded"
    );
}

#[test]
fn invalid_items_are_redacted_and_do_not_discard_valid_siblings() {
    let (good, expected) = close_case("good", false, 95, 2);
    let (mut bad, _) = close_case("bad", false, 95, 2);
    let sample = bad["input"]["facts"]["samples"][0].clone();
    for (pointer, value) in [
        ("/policy/revision", json!(99)),
        ("/policy/exceptions", json!(["canary"])),
        ("/receipt", json!({"confirmed":["Freeze"]})),
        ("/authorized", json!(true)),
        ("/intent/transcript", json!("canary")),
        ("/actor/credentials", json!("canary")),
        ("/as_of", Json::Null),
        ("/facts/samples/0/unit", json!("Tokens")),
        ("/facts/samples/0/source", json!("canary with spaces")),
        ("/facts/samples", json!([sample, sample])),
    ] {
        let mut invalid = bad.clone();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        invalid["input"].pointer_mut(parent).unwrap()[key] = value;
        let rows = batch(&[invalid, good.clone()]);
        assert_eq!(rows[0]["correlation_id"], "bad");
        assert!(rows[0]["error"]["code"].is_string());
        assert!(rows[0].get("decision").is_none());
        assert_eq!(rows[1]["decision"], expected);
    }
    bad["input"]["facts"]["action"] = json!("Reset");
    assert_eq!(batch(&[bad])[0]["decision"]["outcome"], "Denied");
}

#[test]
fn malformed_or_ambiguous_batches_are_usage_errors() {
    let dup = item("dup");
    for bytes in [
        b"{canary".to_vec(),
        vec![b' '; 1_048_577],
        serde_json::to_vec(
            &json!({"schema_version":"agent-session.lifecycle-decide.v1","items":[dup,dup]}),
        )
        .unwrap(),
    ] {
        let out = inspect(&bytes);
        assert_eq!(out.code, 64);
        assert_eq!(
            out.stdout_json()["error"]["code"],
            "invalid-lifecycle-batch"
        );
    }
}

#[test]
fn parse_errors_never_echo_unexpected_arguments() {
    let root = tempfile::tempdir().unwrap();
    let options = CmdOptions::new()
        .without_ambient_managed_session_env()
        .with_env("HOME", root.path().to_str().unwrap());
    let out = run_resolved(
        "agent-session",
        &[
            "lifecycle-decide",
            "--format",
            "json",
            "--batch-stdin",
            "canary",
        ],
        &options,
    );
    assert_eq!(out.code, 64);
    assert_eq!(
        out.stdout_json()["schema_version"],
        "cli.agent-session.lifecycle-decide.v1"
    );
    assert!(!out.stdout_text().contains("canary"));
    assert!(out.stderr.is_empty());
}

#[test]
fn published_send_fixture_replays_without_delivery() {
    let request = include_bytes!("../docs/specs/fixtures/lifecycle-decisions-v1.request.json");
    let response = include_bytes!("../docs/specs/fixtures/lifecycle-decisions-v1.response.json");
    assert_eq!(
        inspect(request).stdout_json(),
        serde_json::from_slice::<Json>(response).unwrap()
    );
}

#[test]
fn each_operation_requires_its_own_evidence_before_eligibility() {
    let cases = [
        (json!({"Start":{"work_id":"work"}}), "Reserve", "Slots"),
        (
            json!({"Transfer":{"work_id":"work","successor":identity("next")}}),
            "Reparent",
            "ParentRevision",
        ),
        (json!("Restart"), "Restart", "Working"),
        (
            json!({"Resume":{"conversation_id":"c"}}),
            "Resume",
            "ShortQuota",
        ),
        (
            json!({"SwitchAccount":{"binding_id":"b"}}),
            "SelectAccount",
            "WeeklyQuota",
        ),
        (json!("Reset"), "Reset", "Unread"),
        (json!("Compact"), "Compact", "ConversationAvailable"),
        (
            json!({"Wake":{"message_id":"m"}}),
            "Wake",
            "MessagePersisted",
        ),
        (json!({"Submit":{"event_id":"e"}}), "Submit", "InputLength"),
        (
            json!({"Assign":{"repository":"owner/repo","number":1,"head":"head","generation":2,"reviewer":identity("reviewer")}}),
            "Assign",
            "AssignmentGeneration",
        ),
    ];
    let items: Vec<_> = cases
        .iter()
        .map(|(action, step, _)| {
            let mut row = item(step);
            row["input"]["intent"]["action"] = action.clone();
            row["input"]["facts"]["action"] = action.clone();
            row
        })
        .collect();
    let results = batch(&items);
    for (i, (_, step, field)) in cases.iter().enumerate() {
        let d = &results[i]["decision"];
        assert_eq!(d["outcome"], "EvidenceNeeded");
        assert_eq!(d["step"], *step);
        assert!(
            d["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["field"] == *field)
        );
    }
}

#[test]
fn cutover_registry_work_is_valid_for_start_and_transfer() {
    let vectors = [
        (
            json!({"Transfer":{"work_id":"github:owner/repo#17","successor":identity("parent")}}),
            "Reparent",
            vec![
                Field::ParentRevision,
                Field::RouteRevision,
                Field::Outstanding(Obligation::Job),
            ],
        ),
        (
            json!({"Start":{"work_id":"github:owner/repo#17"}}),
            "Reserve",
            vec![Field::Slots, Field::Outstanding(Obligation::Work)],
        ),
    ];
    for (action, step, fields) in vectors {
        let mut request = item("worker");
        request["input"]["intent"]["action"] = action.clone();
        request["input"]["facts"]["action"] = action;
        request["input"]["facts"]["samples"] = Json::Array(
            fields
                .into_iter()
                .map(|field| {
                    json!({
                        "identity":identity("worker"),"field":field,"unit":field.unit(),
                        "value":i64::from(field == Field::Slots),"missing":null,"observed_at":100,
                        "source":"fixture","revision":4
                    })
                })
                .collect(),
        );
        let rows = batch(&[request]);
        assert_eq!(rows[0]["decision"]["outcome"], "Eligible", "{rows}");
        assert_eq!(rows[0]["decision"]["step"], step);
    }
}

#[test]
fn clear_parent_has_no_successor_and_requires_the_reparent_checks() {
    let mut request = item("worker");
    request["input"]["intent"]["action"] = json!("ClearParent");
    request["input"]["facts"]["action"] = json!("ClearParent");
    let rows = batch(&[request]);
    let decision = &rows[0]["decision"];
    assert_eq!(decision["outcome"], "EvidenceNeeded");
    assert_eq!(decision["step"], "Reparent");
    for field in [
        Field::ParentRevision,
        Field::RouteRevision,
        Field::Outstanding(Obligation::Job),
    ] {
        assert!(
            decision["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["field"] == json!(field))
        );
    }
}

#[test]
fn malformed_lifecycle_keys_are_not_echoed_by_the_argument_parser() {
    let root = tempfile::tempdir().unwrap();
    let options = CmdOptions::new()
        .without_ambient_managed_session_env()
        .with_env("AGENT_SESSION_STATE_DIR", root.path().to_str().unwrap());
    for mut args in [
        vec!["start", "--agent", "claude", "--operation-id"],
        vec!["run", "--agent", "claude", "--work-id"],
        vec![
            "lineage",
            "set-parent",
            "worker",
            "--clear",
            "--if-revision",
            "1",
            "--request-id",
        ],
    ] {
        args.extend(["--private-marker", "--format", "json"]);
        let result = run_resolved("agent-session", &args, &options);
        assert_eq!(result.code, 64);
        assert_eq!(result.stdout_json()["error"]["code"], "parse-error");
        assert!(!result.stdout_text().contains("private-marker"));
        assert!(!result.stderr_text().contains("private-marker"));
    }
}
