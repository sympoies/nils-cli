//! A mutation needs positive evidence of both membership and absence.
use forge_cli::backend::{BackendCall, BackendRunner, BackendSuccess};
use forge_cli::error::ForgeError;
use forge_cli::ops::merge_queue::observe;
use forge_cli::provider::{DetectionSource, Provider, ProviderContext};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

struct Response(Value);

impl BackendRunner for Response {
    fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        let query = call
            .argv
            .iter()
            .find_map(|arg| arg.to_str()?.strip_prefix("query="))
            .unwrap();
        for required in [
            "isInMergeQueue",
            "mergeQueueEntry",
            "headRefOid",
            "autoMergeRequest",
            "number",
        ] {
            assert!(query.contains(required), "{query}");
        }
        Ok(BackendSuccess {
            stdout: self.0.to_string(),
            stderr: String::new(),
        })
    }
}

fn context() -> ProviderContext {
    ProviderContext {
        provider: Provider::GitHub,
        source: DetectionSource::Flag,
        host: "github.com".into(),
        repo: Some("org/project".into()),
    }
}

fn absent() -> Value {
    json!({"data":{"repository":{"pullRequest":{
        "id":"PR_7", "number":7, "state":"OPEN", "headRefOid":"a".repeat(40),
        "isInMergeQueue":false, "mergeQueueEntry":null, "autoMergeRequest":null
    }}}})
}

#[test]
fn absence_requires_explicit_consistent_membership_and_complete_data() {
    let read = |v| observe(&Response(v), &context(), "org", "project", 7);
    assert!(read(absent()).unwrap().entry.is_none());
    for key in [
        "id",
        "number",
        "state",
        "headRefOid",
        "isInMergeQueue",
        "mergeQueueEntry",
        "autoMergeRequest",
    ] {
        let mut v = absent();
        v["data"]["repository"]["pullRequest"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        assert!(read(v).is_err(), "missing {key}");
    }
    for (key, value) in [
        ("number", json!(8)),
        ("state", json!("other")),
        ("headRefOid", json!("abc")),
        ("isInMergeQueue", json!(true)),
        ("mergeQueueEntry", json!({})),
        ("autoMergeRequest", json!(false)),
    ] {
        let mut v = absent();
        v["data"]["repository"]["pullRequest"][key] = value;
        assert!(read(v).is_err(), "invalid {key}");
    }
    let mut partial = absent();
    partial["errors"] = json!([{"message":"partial result"}]);
    assert!(read(partial).is_err());
}

#[test]
fn queue_identity_comes_from_the_pull_request_and_never_the_group_commit() {
    let mut v = absent();
    let pr = &mut v["data"]["repository"]["pullRequest"];
    pr["isInMergeQueue"] = json!(true);
    pr["autoMergeRequest"] = json!({"enabledAt":"2026-01-01T00:00:00Z"});
    pr["mergeQueueEntry"] = json!({"id":"ENTRY", "position":3, "headCommit":{"oid":"b".repeat(40)},
        "pullRequest":{"id":"PR_7","headRefOid":"a".repeat(40)}});
    let read = |v| observe(&Response(v), &context(), "org", "project", 7);
    let observed = read(v.clone()).unwrap();
    assert!(observed.auto_merge);
    let entry = observed.entry.unwrap();
    assert_eq!(entry.id, "ENTRY");
    assert_eq!(entry.position, 3);
    assert_eq!(entry.head_sha, "a".repeat(40));
    for key in ["id", "position", "pullRequest"] {
        let mut incomplete = v.clone();
        incomplete["data"]["repository"]["pullRequest"]["mergeQueueEntry"][key] = Value::Null;
        assert!(read(incomplete).is_err());
    }
    v["data"]["repository"]["pullRequest"]["mergeQueueEntry"]["pullRequest"]["id"] = json!("OTHER");
    assert!(read(v).is_err());
}

#[test]
fn queue_read_reports_permission_only_for_explicit_denials() {
    for (error, kind) in [
        (json!({"type":"FORBIDDEN"}), "github_permission_denied"),
        (
            json!({"message":"Resource not accessible by integration"}),
            "github_permission_denied",
        ),
        (json!({"type":"RATE_LIMITED"}), "pr_lifecycle_unavailable"),
    ] {
        let mut v = absent();
        v["errors"] = json!([error]);
        let err = observe(&Response(v), &context(), "org", "project", 7).unwrap_err();
        assert_eq!(err.kind(), kind);
    }
}
