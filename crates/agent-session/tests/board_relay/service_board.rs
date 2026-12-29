use super::*;
use pretty_assertions::{assert_eq, assert_ne};

const SERVICE: &str = "board-service";
const GENERATION: &str = "generation-1";
const TOKEN: &str = "fixture-mailbox-service-credential-00000001";

fn admission(f: &Fixture, scope: &str) -> (PathBuf, PathBuf) {
    let credential = f.root.join("service-credential");
    private_file(&credential, TOKEN.as_bytes());
    let file = f.root.join("mailbox-services.json");
    private_file(&file, &serde_json::to_vec(&json!({
        "schema_version": "agent-session.mailbox-services.v2",
        "services": [{"service_id": SERVICE, "service_generation": GENERATION, "credential_file": credential, "scope": scope}],
        "retired": []
    })).unwrap());
    (file, credential)
}

fn board(f: &Fixture, credential: &Path, generation: &str) -> CmdOutput {
    f.run(
        "board",
        &[
            "--service",
            SERVICE,
            "--service-generation",
            generation,
            "--credential-file",
            credential.to_str().unwrap(),
            "--format",
            "json",
        ],
        false,
    )
}

#[test]
fn service_reads_federated_view_and_reports_unavailable_machine() {
    let f = Fixture::new();
    let a = Aggregator::start();
    let (file, credential) = admission(&f, "board-read-only");
    let _serve = f.serve(
        &["--board", "--mailbox-services-file", file.to_str().unwrap()],
        Some(&a),
    );
    let second = Fixture::new();
    let second_serve = second.serve_machine(&["--board"], None, "host-b");
    let (first_status, first_snapshot) = _serve.get("/board/v1", Some(OPERATOR));
    let (second_status, second_snapshot) = second_serve.get("/board/v1", Some(OPERATOR));
    assert_eq!((first_status, second_status), (200, 200));
    let mut records = first_snapshot["data"]["board"]["records"]
        .as_array()
        .unwrap()
        .clone();
    records.extend(
        second_snapshot["data"]["board"]["records"]
            .as_array()
            .unwrap()
            .clone(),
    );
    assert!(records.iter().any(|record| record["machine"] == MACHINE));
    assert!(records.iter().any(|record| record["machine"] == "host-b"));
    records[0]["lineage"] = child_lineage();
    for field in ["parent", "opener"] {
        records[0]["lineage"][field] = Value::Null;
    }
    let mut result = view();
    result["records"] = json!(records);
    result["machines"] = json!([
        {"machine":MACHINE,"available":true,"last_seen_at":"2030-01-01T00:00:00Z"},
        {"machine":"host-b","available":true,"last_seen_at":"2030-01-01T00:00:00Z"}
    ]);
    a.reply_json(200, &result);
    let output = board(&f, &credential, GENERATION);
    let body: Value = output.stdout_json();
    assert_eq!(output.code, 0, "{body}");
    assert_eq!(body["data"]["mode"], "federated");
    assert_eq!(
        body["data"]["board"]["records"].as_array().unwrap().len(),
        2
    );
    assert_eq!(body["data"]["board"]["machines"][1]["available"], true);
    assert_eq!(
        body["data"]["board"]["machines"].as_array().unwrap().len(),
        2
    );
    for field in ["parent", "opener"] {
        assert!(body["data"]["board"]["records"][0]["lineage"][field].is_null());
    }
    result["machines"][1]["available"] = json!(false);
    result["records"] = json!([record(MACHINE, "first", None, false)]);
    a.reply_json(200, &result);
    let partial = board(&f, &credential, GENERATION).stdout_json();
    assert_eq!(partial["data"]["board"]["machines"][1]["available"], false);
    // Mailbox access also includes the board for the same generation.
    admission(&f, "mailbox");
    a.reply_json(200, &result);
    assert_eq!(
        board(&f, &credential, GENERATION).stdout_json()["data"]["mode"],
        "federated"
    );
    let seen = a.seen();
    assert_eq!(seen[0].path(), "/api/coordination/board/service/v1");
    assert_eq!(
        seen[0].authorization.as_deref(),
        Some(format!("Bearer {RELAY_TOKEN}").as_str())
    );
    assert!(
        seen[0]
            .query()
            .contains(&("source_service_id".into(), SERVICE.into()))
    );
    assert!(
        seen[0]
            .query()
            .contains(&("source_service_generation".into(), GENERATION.into()))
    );
}

#[test]
fn service_rejects_bad_generation_and_revocation_without_local_fallback() {
    let f = Fixture::new();
    let a = Aggregator::start();
    let (file, credential) = admission(&f, "mailbox");
    let _serve = f.serve(
        &["--board", "--mailbox-services-file", file.to_str().unwrap()],
        Some(&a),
    );
    let wrong = f.root.join("wrong-credential");
    private_file(&wrong, b"wrong-mailbox-service-credential-000000001");
    for (path, generation) in [(&credential, "wrong"), (&wrong, GENERATION)] {
        let output = board(&f, path, generation);
        assert_eq!(output.code, 65);
        let body: Value = output.stdout_json();
        assert_eq!(body["error"]["code"], "board-service-unauthorized");
        assert_eq!(body["error"]["details"]["retryable"], false);
        assert_eq!(
            body["error"]["details"]["next_action"],
            "request_service_admission"
        );
    }
    private_file(&file, &serde_json::to_vec(&json!({"schema_version":"agent-session.mailbox-services.v2", "services":[], "retired":[{"service_id":SERVICE,"service_generation":GENERATION}]})).unwrap());
    for path in [&credential, &f.root.join("missing")] {
        let output = board(&f, path, GENERATION);
        assert_eq!(output.code, 65);
        let body = output.stdout_json();
        assert_eq!(body["error"]["code"], "board-service-unauthorized");
        assert_eq!(body["error"]["details"]["retryable"], false);
        assert_eq!(
            body["error"]["details"]["next_action"],
            "request_service_admission"
        );
    }
    assert!(a.seen().is_empty());
}

#[test]
fn service_query_never_falls_back_when_federation_is_disabled_or_view_is_invalid() {
    let f = Fixture::new();
    let (file, credential) = admission(&f, "board-read-only");
    {
        let _serve = f.serve(
            &["--board", "--mailbox-services-file", file.to_str().unwrap()],
            None,
        );
        let output = board(&f, &credential, GENERATION);
        assert_ne!(output.code, 0);
        assert_eq!(
            output.stdout_json()["error"]["code"],
            "board-relay-unavailable"
        );
    }
    let a = Aggregator::start();
    let _serve = f.serve(
        &["--board", "--mailbox-services-file", file.to_str().unwrap()],
        Some(&a),
    );
    a.reply("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".into());
    let interrupted = board(&f, &credential, GENERATION);
    assert_ne!(interrupted.code, 0);
    assert_eq!(
        interrupted.stdout_json()["error"]["code"],
        "board-relay-unavailable"
    );
    let mut invalid = view();
    invalid["machines"][0]
        .as_object_mut()
        .unwrap()
        .remove("last_seen_at");
    a.reply_json(200, &invalid);
    let output = board(&f, &credential, GENERATION);
    assert_ne!(output.code, 0);
    assert_eq!(
        output.stdout_json()["error"]["code"],
        "board-relay-unavailable"
    );
}

#[test]
fn aggregator_denial_is_typed_and_never_falls_back() {
    let f = Fixture::new();
    let a = Aggregator::start();
    let (file, credential) = admission(&f, "board-read-only");
    let _serve = f.serve(
        &["--board", "--mailbox-services-file", file.to_str().unwrap()],
        Some(&a),
    );
    a.reply_json(
        403,
        &json!({"error": {"code": "board-service-denied", "message": "untrusted detail"}}),
    );
    let output = board(&f, &credential, GENERATION);
    assert_ne!(output.code, 0);
    let error = output.stdout_json();
    assert_eq!(error["error"]["code"], "board-service-denied");
    assert!(!error.to_string().contains("untrusted detail"));
}
