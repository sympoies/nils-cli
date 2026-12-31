use super::*;
use forge_cli::ops::review_state::{ReviewStatePayload, ReviewStateRecord, sha256_digest};
use pretty_assertions::assert_eq;

pub(super) const RISK: &str = "tests = ['tests/**']\nmedium = ['app/**']";
pub(super) const FILES: &[(&str, &str)] = &[
    ("src/queue.rs", "fixed"),
    ("tests/queue.rs", "assert"),
    ("app/read.rs", "edit"),
    ("src/write.rs", "write"),
];

pub(super) fn broker(stub: StubEnv, id: &str) -> StubEnv {
    grants::install(&stub);
    let reply = json!({"schema_version":"cli.agent-session.broker-identity.v1","ok":true,
        "data":{"schema_version":"agent-session.forge-binding.v1","session_id":id,
         "session_incarnation":"current", "session_created_at":"2026-07-20T10:00:00Z",
         "root":{"machine":"source","session_id":id,"session_created_at":"2026-07-20T10:00:00Z"},
         "parent":null,"initiator":"operator","role":"reviewer","attested_role":null}});
    stub.write_stub(
        "agent-session",
        &format!("#!/bin/sh\ncat <<'JSON'\n{reply}\nJSON\n"),
    );
    stub.env("AGENT_SESSION_RUNTIME_ID", "current")
}

fn assigned(stub: StubEnv, head: &str) -> StubEnv {
    let previous = read_records(&stub);
    let mut handoff = pr_review_handoff::handoff(None);
    handoff.review_author = "successor".into();
    handoff.base_sha = BASE.into();
    handoff.assigned_head = head.into();
    let assignment = ReviewStateRecord::new(
        "acme/widgets",
        7,
        head,
        previous.len() as u64,
        previous.last().map(|r| r.record_digest.clone()),
        ReviewStatePayload::ReviewHandoff { handoff },
    )
    .unwrap();
    fs::write(
        stub.tempdir.path().join("ledger.jsonl"),
        format!("{}{}\n", ledger(&stub), json!(assignment.marker().unwrap())),
    )
    .unwrap();
    broker(stub, "reviewer-session")
        .env("AGENT_SESSION_ID", "reviewer-session")
        .env("AGENT_REVIEW_ASSIGNMENT_GENERATION", "1")
}

pub(super) fn full(head: &str) -> Value {
    json!({"review":{"scope":"full","head":head,"base":BASE},"findings":[]})
}

fn claim() -> Value {
    let mut input = full(HEAD);
    input["review"]["reverse_check"] = json!({"test":"cargo test queue","observed_failure":"assertion failed",
        "production_files":["src/queue.rs","src/write.rs"],"test_file":"tests/queue.rs"});
    input
}

fn record(stub: &StubEnv, head: &str, input: &Value) {
    let out = submit(stub, head, &input.to_string(), &["--auto-state"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
}

pub(super) fn reviewed(stub: StubEnv, head: &str) -> StubEnv {
    let stub = assigned(stub, head);
    record(&stub, head, &full(head));
    stub
}

pub(super) fn checked(stub: StubEnv, head: &str) -> StubEnv {
    let stub = assigned(stub, head);
    let mut input = claim();
    input["review"]["head"] = head.into();
    record(&stub, head, &input);
    stub
}

fn repair() -> Value {
    json!({"review":{"scope":"repair_diff","head":REPAIR,"base":HEAD},"findings":[]})
}

#[test]
fn full_then_repair_bind_the_comparison_and_assignment() {
    let stub = assigned(StubEnv::new().gh_stub(""), HEAD);
    provider(&stub, HEAD, Some(MEDIUM), Some(ENABLED));
    let mut orphan = repair();
    orphan["review"]["head"] = HEAD.into();
    orphan["review"]["base"] = BASE.into();
    let refused = |head, input: Value| {
        let before = ledger(&stub);
        let out = submit(&stub, head, &input.to_string(), &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_scope_invalid",
            "{}",
            out.stdout
        );
        assert_eq!(ledger(&stub), before);
    };
    refused(HEAD, orphan);
    record(&stub, HEAD, &full(HEAD));
    let data = inspect(&stub);
    let review = &data["tier"]["review"];
    assert_eq!(review["scope"], "full");
    assert_eq!(review["base"], BASE);
    assert_eq!(review["head"], HEAD);
    assert_eq!(
        review["reviewer_digest"],
        sha256_digest(b"reviewer-session")
    );
    provider(&stub, REPAIR, Some(MEDIUM), Some(ENABLED));
    for (base, head) in [(REPAIR, REPAIR), (HEAD, HEAD), (BASE, REPAIR)] {
        refused(
            REPAIR,
            json!({"review":{"scope":"repair_diff","base":base,"head":head},"findings":[]}),
        );
    }
    record(&stub, REPAIR, &repair());
    let before = ledger(&stub);
    record(&stub, REPAIR, &repair());
    assert_eq!(ledger(&stub), before);
    assert_eq!(inspect(&stub)["tier"]["review"]["scope"], "repair_diff");
    for queue in [false, true] {
        Admission {
            queue,
            ..Default::default()
        }
        .check(&stub, None);
    }
}

#[test]
fn full_high_review_alone_cannot_authorize_either_route() {
    let writer = StubEnv::new().gh_stub("");
    provider_files(&writer, REPAIR, Some(RISK), Some(ENABLED), FILES);
    let writer = reviewed(writer, REPAIR);
    for queue in [false, true] {
        Admission {
            queue,
            policy: RISK,
            files: FILES,
            ..Default::default()
        }
        .check(&writer, Some("review_reverse_check_required"));
    }
}

#[test]
fn non_reviewer_cannot_record_a_reverse_check() {
    let stub = assigned(StubEnv::new().gh_stub(""), HEAD).env("AGENT_SESSION_ID", "other");
    provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), FILES);
    let before = ledger(&stub);
    let out = submit(&stub, HEAD, &claim().to_string(), &["--auto-state"]);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_writer_conflict"
    );
    assert_eq!(ledger(&stub), before);
}

#[test]
fn untrusted_broker_cannot_attest_orphan_or_malformed_proofs() {
    let stub = assigned(StubEnv::new().gh_stub(""), HEAD);
    provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), FILES);
    let before = ledger(&stub);
    for (key, value) in [
        ("production_files", json!([])),
        ("test_file", json!("src/write.rs")),
        ("observed_failure", json!(" ")),
        ("production_files", json!(["tests/queue.rs"])),
    ] {
        let mut input = claim();
        input["review"]["reverse_check"][key] = value;
        let out = submit(&stub, HEAD, &input.to_string(), &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_reverse_check_invalid",
            "{}",
            out.stdout
        );
    }
    let path = stub.tempdir.path().join("agent-session");
    let fake = stub.tempdir.path().join("fake");
    fs::rename(path, fake.clone()).unwrap();
    let stub = stub.env("FORGE_IDENTITY_AGENT_SESSION_BIN", fake.to_string_lossy());
    let out = submit(&stub, HEAD, &claim().to_string(), &["--auto-state"]);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_writer_required"
    );
    assert_eq!(ledger(&stub), before);
}

fn proof(repaired: &[(&str, &str)]) -> StubEnv {
    let stub = assigned(StubEnv::new().gh_stub(""), HEAD);
    provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), FILES);
    record(&stub, HEAD, &claim());
    provider_files(&stub, REPAIR, Some(RISK), Some(ENABLED), repaired);
    record(&stub, REPAIR, &repair());
    stub
}

fn verify_paths(queue: bool) {
    let stub = proof(FILES);
    let check = |files: &[(&str, &str)], original: &[(&str, &str)], unreadable, code| {
        let admission = Admission {
            queue,
            policy: RISK,
            files,
            original,
            unreadable,
            ..Default::default()
        };
        if files == FILES {
            admission.check(&stub, code);
        } else {
            admission.check(&proof(files), code);
        }
    };
    let stale = Some("review_reverse_check_stale");
    Admission {
        queue,
        policy: RISK,
        files: FILES,
        original: FILES,
        lose_test_at_recheck: true,
        ..Default::default()
    }
    .check(&stub, stale);
    let mut unrelated = FILES.to_vec();
    unrelated[2].1 = "other";
    check(&unrelated, FILES, None, None);
    for index in [0, 1, 3] {
        let mut files = FILES.to_vec();
        files[index].1 = "changed";
        check(&files, FILES, None, stale);
        check(FILES, &files, None, stale);
        files[index] = ("renamed.rs", FILES[index].1);
        check(&files, FILES, None, stale);
        files.remove(index);
        check(&files, FILES, None, stale);
        check(FILES, FILES, Some(FILES[index].0), stale);
    }
}

#[test]
fn direct_rechecks_every_undone_file_and_the_failing_test() {
    verify_paths(false);
}
#[test]
fn queue_rechecks_every_undone_file_and_the_failing_test() {
    verify_paths(true);
}

#[test]
fn stats_uses_trusted_review_times_once_per_head() {
    let stub = StubEnv::new().gh_stub("");
    for head in [HEAD, REPAIR] {
        provider(&stub, head, Some(MEDIUM), Some(ENABLED));
        let out = submit(&stub, head, "[]", &["--auto-state"]);
        assert_eq!(out.code, 0, "{}", out.stdout);
    }
    let bodies = read_records(&stub)
        .iter()
        .map(|r| r.marker().unwrap())
        .collect::<Vec<_>>();
    let script = gh_stub_with_ledger(&stub, REPAIR, &bodies)
        .replace("\"OPEN\"", "\"MERGED\"")
        .replace(
            "\"mergedAt\": \"\"",
            "\"mergedAt\": \"2026-07-21T00:00:00Z\"",
        )
        .replacen("2026-07-20T12:00:00Z", "2026-07-20T11:30:00Z", 1);
    stub.write_stub("gh", &script);
    let out = run_forge_cli(&stub, &[COMMON, &["stats", "--pr", "7,7"]].concat());
    let report = &parse_envelope(&out.stdout)["data"];
    assert_eq!(report["rows"][0]["review_seconds"], 1800, "{report}");
    assert_eq!(report["by_tier"]["medium"]["repair_rounds"]["1"], 1);
    assert_eq!(report["by_tier"]["medium"]["review_seconds"], json!([1800]));
}

#[test]
fn stats_counts_a_stop_once_and_excludes_the_later_approval_time() {
    let (stub, stop) = stopped(MEDIUM);
    assert_eq!(extend(&stub, &stop, "maintainer")["ok"], true);
    let bodies = read_records(&stub)
        .iter()
        .map(|r| r.marker().unwrap())
        .collect::<Vec<_>>();
    let script = gh_stub_with_ledger(&stub, REPAIR, &bodies)
        .replace("\"OPEN\"", "\"MERGED\"")
        .replace(
            "\"mergedAt\": \"\"",
            "\"mergedAt\": \"2026-07-21T00:00:00Z\"",
        )
        .replacen("2026-07-20T12:00:00Z", "2026-07-20T11:30:00Z", 1)
        .replacen("2026-07-20T12:00:00Z", "2026-07-20T11:45:00Z", 1);
    stub.write_stub("gh", &script);
    let out = run_forge_cli(&stub, &[COMMON, &["stats", "--pr", "7"]].concat());
    let report = &parse_envelope(&out.stdout)["data"];
    assert_eq!(report["rows"][0]["review_seconds"], 900, "{report}");
    assert_eq!(
        report["by_tier"]["medium"]["stops_by_day"],
        json!({"2026-07-20":1})
    );
    stub.write_stub("gh", &script.replace("2026-07-20T11:45:00Z", "unknown"));
    let out = run_forge_cli(&stub, &[COMMON, &["stats", "--pr", "7"]].concat());
    let report = &parse_envelope(&out.stdout)["data"];
    assert_eq!(report["undated_stops"], 1);
    assert_eq!(report["review_time_unavailable"], 1);
    assert_eq!(report["by_tier"]["medium"]["stops"], 1);
    assert_eq!(report["by_tier"]["medium"]["stops_by_day"], json!({}));
}

#[test]
fn replayed_rounds_and_unavailable_times_are_separate() {
    let stub = StubEnv::new();
    let (body, _) = empty_findings_ledger_comment(HEAD, None);
    let script = gh_stub_with_ledger(&stub, HEAD, &[body])
        .replace("\"OPEN\"", "\"MERGED\"")
        .replace(
            "\"mergedAt\": \"\"",
            "\"mergedAt\": \"2026-07-21T00:00:00Z\"",
        )
        .replace("2026-07-20T12:00:00Z", "unknown");
    let stub = stub.gh_stub(&tier_retry::with_policy(&script, HEAD, None, None));
    let out = run_forge_cli(
        &stub,
        &[COMMON, &["stats", "--pr", "7", "--replay"]].concat(),
    );
    let report = &parse_envelope(&out.stdout)["data"];
    assert_eq!(report["replayed"], 1, "{report}");
    assert_eq!(report["by_tier"], json!({}));
    let low = &report["replayed_by_tier"]["low"];
    assert_eq!(low["repair_rounds"]["0"], 1);
    assert_eq!(low["review_time_unavailable"], 1);
    assert_eq!(low["review_seconds"], json!([]));
    assert!(!gh_args_log(&stub).contains("--method POST"));
}

#[test]
fn both_routes_reject_a_forged_reviewer_and_an_orphan_repair() {
    for (field, value) in [
        ("reviewer_digest", sha256_digest(b"other")),
        ("scope", "repair_diff".into()),
    ] {
        let stub = assigned(StubEnv::new().gh_stub(""), HEAD);
        provider_files(&stub, HEAD, Some(RISK), Some(ENABLED), FILES);
        record(&stub, HEAD, &claim());
        let mut records = read_records(&stub);
        let row = records.pop().unwrap();
        let mut tier = json!(row.tier);
        tier["review"][field] = value.into();
        let forged = row
            .with_tier(Some(serde_json::from_value(tier).unwrap()))
            .unwrap();
        records.push(forged);
        let body = records
            .iter()
            .map(|r| format!("{}\n", json!(r.marker().unwrap())))
            .collect::<String>();
        fs::write(stub.tempdir.path().join("ledger.jsonl"), body).unwrap();
        for queue in [false, true] {
            Admission {
                queue,
                policy: RISK,
                files: FILES,
                ..Default::default()
            }
            .check(&stub, Some("review_state_conflict"));
        }
    }
}

#[test]
fn medium_needs_an_assigned_review_but_rollback_preserves_admission() {
    let writer = written(MEDIUM, Some(ENABLED), &[REPAIR]);
    for queue in [false, true] {
        Admission {
            queue,
            ..Default::default()
        }
        .check(&writer, Some("review_scope_required"));
        Admission {
            queue,
            enabled: false,
            ..Default::default()
        }
        .check(&writer, None);
    }
}

#[path = "reverse.rs"]
mod reverse;
