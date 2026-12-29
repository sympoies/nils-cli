use super::*;
use crate::backend::{BackendCall, BackendSuccess};
use crate::provider::DetectionSource;
use agent_workflow_primitives::review_risk::{POLICY_PATH, RiskTier};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::cell::Cell;

const TIP: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "3333333333333333333333333333333333333333";
const START: &str = "4444444444444444444444444444444444444444";
const BLOB: &str = "5555555555555555555555555555555555555555";
const DOC: &str = "docs/changes.md";

struct Fixture {
    policy: Option<&'static str>,
    row: Value,
    old: Vec<Value>,
    new: Vec<Value>,
    truncated: bool,
    drift: bool,
    moved_head: bool,
    tip_reads: Cell<usize>,
}

fn entry(path: &str, sha: &str) -> Value {
    json!({"path":path,"mode":"100644","type":"blob","sha":sha})
}

impl Fixture {
    fn new() -> Self {
        Self {
            policy: Some("docs = ['docs/**']"),
            row: json!({"filename":DOC,"status":"added","sha":BLOB,"additions":31,"deletions":0}),
            old: vec![],
            new: vec![entry(DOC, BLOB)],
            truncated: false,
            drift: false,
            moved_head: false,
            tip_reads: Cell::new(0),
        }
    }

    fn inspect(&self) -> Result<Option<RiskSnapshot>, ForgeError> {
        let ctx = ProviderContext {
            provider: Provider::GitHub,
            host: "github.com".into(),
            source: DetectionSource::Flag,
            repo: Some("sample/project".into()),
        };
        inspect(self, &ctx, 5, HEAD, BASE)
    }
}

impl BackendRunner for Fixture {
    fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        let args = call.plan_argv();
        let endpoint = args
            .iter()
            .find_map(|s| s.strip_prefix("repos/sample/project"))
            .unwrap();
        let source = self.policy.unwrap_or_default();
        let hash = format!(
            "{:x}",
            Sha1::digest(format!("blob {}\0{source}", source.len()))
        );
        let response = match endpoint {
            "" => json!({"full_name":"sample/project","default_branch":"stable"}),
            "/git/ref/heads/stable" => {
                let reads = self.tip_reads.get();
                self.tip_reads.set(reads + 1);
                json!({"ref":"refs/heads/stable","object":{"sha":if reads > 0 && self.drift { BASE } else { TIP }}})
            }
            "/pulls/5" => {
                json!({"head": if self.moved_head { START } else { HEAD }, "base":BASE,"author":"contributor","body":"","changed_files":1})
            }
            "/pulls/5/files?per_page=100&page=1" => json!([self.row]),
            s if s == format!("/compare/{BASE}...{HEAD}") => json!({"sha":START}),
            s if s == format!("/contents/{POLICY_PATH}?ref={TIP}") => {
                json!({"type":"file","size":source.len(),"sha":hash})
            }
            s if s == format!("/git/blobs/{hash}") => {
                json!({"sha":hash,"size":source.len(),"encoding":"base64","content":STANDARD.encode(source)})
            }
            s if s.starts_with("/git/commits/") => {
                let sha = s.trim_start_matches("/git/commits/");
                assert!(matches!(sha, TIP | START | HEAD));
                json!({"sha":sha,"tree":{"sha":sha}})
            }
            s if s.starts_with("/git/trees/") => {
                let sha = s
                    .trim_start_matches("/git/trees/")
                    .split('?')
                    .next()
                    .unwrap();
                let entries = match sha {
                    TIP => self
                        .policy
                        .map(|_| entry(POLICY_PATH, &hash))
                        .into_iter()
                        .collect(),
                    START => self.old.clone(),
                    HEAD => self.new.clone(),
                    _ => panic!("unexpected tree"),
                };
                json!({"sha":sha,"tree":entries,"truncated":self.truncated})
            }
            _ => panic!("unexpected provider call {endpoint}"),
        };
        Ok(BackendSuccess {
            stdout: response.to_string(),
            stderr: String::new(),
        })
    }
}

#[test]
fn default_branch_alone_supplies_the_policy_even_when_the_head_replaces_it() {
    let mut fixture = Fixture::new();
    fixture.row["filename"] = json!(POLICY_PATH);
    fixture.new = vec![entry(POLICY_PATH, BLOB)];
    let snapshot = fixture.inspect().unwrap().unwrap();
    assert_eq!(snapshot.policy_commit, TIP);
    assert_eq!(snapshot.merge_base, START);
    assert_eq!(snapshot.classify(None).unwrap().tier, RiskTier::High);
    assert_eq!(fixture.tip_reads.get(), 2);
}

#[test]
fn only_confirmed_absence_disables_tiers() {
    let mut fixture = Fixture::new();
    fixture.policy = None;
    assert!(fixture.inspect().unwrap().is_none());
    fixture.truncated = true;
    assert!(fixture.inspect().is_err());
    fixture.truncated = false;
    fixture.policy = Some("unknown_key = []");
    assert!(fixture.inspect().is_err());
    let mut moved = Fixture::new();
    moved.drift = true;
    assert!(moved.inspect().is_err());
}

#[test]
fn modes_and_both_rename_paths_come_from_the_pinned_trees() {
    let mut fixture = Fixture::new();
    let old = "crates/forge-cli/src/ops/pr_review.rs";
    fixture.old.push(entry(old, BLOB));
    fixture.row["status"] = json!("renamed");
    fixture.row["previous_filename"] = json!(old);
    fixture.new[0]["mode"] = json!("100755");
    let snapshot = fixture.inspect().unwrap().unwrap();
    assert_eq!(snapshot.files[0].old_mode.as_deref(), Some("100644"));
    assert_eq!(snapshot.files[0].new_mode.as_deref(), Some("100755"));
    assert_eq!(snapshot.classify(None).unwrap().tier, RiskTier::High);
}

#[test]
fn provider_rows_must_cover_the_entire_tree_delta() {
    let mut fixture = Fixture::new();
    fixture.moved_head = true;
    assert!(fixture.inspect().is_err());
    fixture.moved_head = false;
    fixture.new.push(entry("src/hidden.rs", BASE));
    assert!(fixture.inspect().is_err());
    fixture.new.pop();
    fixture.row["sha"] = json!(START);
    assert!(fixture.inspect().is_err());
    fixture.row["sha"] = json!(BLOB);
    fixture.new[0]["mode"] = json!("unknown");
    assert!(fixture.inspect().is_err());
}

#[test]
fn a_removed_file_uses_the_merge_base_blob_and_counts_deletions() {
    let mut fixture = Fixture::new();
    fixture.row = json!({"filename":"src/lib.rs","status":"removed","sha":BLOB,"additions":0,"deletions":212});
    fixture.old.push(entry("src/lib.rs", BLOB));
    fixture.new.clear();
    let snapshot = fixture.inspect().unwrap().unwrap();
    assert_eq!(snapshot.files[0].new_mode, None);
    assert_eq!(snapshot.classify(None).unwrap().production_lines, 212);
    fixture.row = Value::Null;
    assert!(fixture.inspect().is_err());
}
