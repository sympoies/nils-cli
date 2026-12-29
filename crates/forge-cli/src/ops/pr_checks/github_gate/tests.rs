use super::*;
use crate::provider::DetectionSource;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const NAME: &str = "cargo-deny (advisories + bans)";

struct Suites {
    runs: Vec<Value>,
    statuses: Vec<Value>,
}

impl BackendRunner for Suites {
    fn run(&self, call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
        let line = call.argv.join(std::ffi::OsStr::new(" "));
        let line = line.to_string_lossy();
        let mut pr = json!({"headRefOid":"head","baseRefName":"main","url":"https://github.com/example/project/pull/1"});
        let value = if line.starts_with("pr view") {
            pr
        } else if line.contains("ForgeCheckPoll") {
            let suites: Vec<_> = self.runs.iter().rev().map(|r| json!({
                "databaseId": r["check_suite"]["id"], "app":{"databaseId":r["app"]["id"]},
                "workflowRun":r["workflowRun"],
                "checkRuns":{"nodes":[{"databaseId":r["id"],"name":NAME,"startedAt":r["started_at"],
                    "status":r["status"],"conclusion":r["conclusion"]}]}
            })).collect();
            pr["commits"] = json!({"nodes":[{"commit":{"oid":"head","checkSuites":{"nodes":suites},
                "status":{"contexts":self.statuses}}}]});
            json!({"data":{"repository":{"pullRequest":pr}}})
        } else if line.contains("ForgeCheckRequirements") {
            json!({"data":{"repository":{"ref":{"branchProtectionRule":{
                "requiredStatusChecks":[{"context":NAME,"app":{"databaseId":1}}]
            }}}}})
        } else if line.contains("/rules/branches/") {
            json!([])
        } else if line.contains("/check-runs?") {
            let mut runs = self.runs.clone();
            for row in &mut runs {
                row.as_object_mut().unwrap().remove("workflowRun");
            }
            json!({"check_runs":runs})
        } else if line.contains("/status?") {
            json!({"statuses":self.statuses})
        } else if line.contains("/actions/runs?") {
            let workflows: Vec<_> = self
                .runs
                .iter()
                .filter_map(|r| {
                    let run = r.get("workflowRun")?;
                    Some(json!({"check_suite_id":r["check_suite"]["id"],
                    "workflow_id":run["workflow"]["databaseId"],"event":run["event"]}))
                })
                .collect();
            json!({"workflow_runs":workflows})
        } else {
            panic!("unexpected call {line}")
        };
        Ok(BackendSuccess {
            stdout: value.to_string(),
            stderr: String::new(),
        })
    }
}

fn run(id: u64, app: i64, time: &str, result: &str) -> Value {
    json!({"name":NAME,"id":id,"app":{"id":app},"check_suite":{"id":100+id},
        "workflowRun":{"workflow":{"databaseId":17,"name":"CI"},"event":"pull_request"},
        "started_at":(!time.is_empty()).then(||format!("2026-12-22T{time}:00Z")),
        "status":if result.is_empty() {"queued"} else {"completed"},
        "conclusion":(!result.is_empty()).then_some(result)})
}

fn assert_reads(fixture: Suites, state: &str, count: usize) {
    let ctx = ProviderContext {
        provider: Provider::GitHub,
        host: "github.com".into(),
        source: DetectionSource::Flag,
        repo: None,
    };
    let args = PrChecksArgs {
        strict: false,
        id: "1".into(),
        required_only: true,
    };
    let memo = RequirementsMemo::default();
    let rest = snapshot_remembering(&fixture, &ctx, &args, &memo).unwrap();
    let poll = snapshot_polling(&fixture, &ctx, &args, &memo).unwrap();
    for read in [rest, poll] {
        assert_eq!(read.state, state, "newest run decides the gate");
        assert_eq!(read.checks.len(), count);
    }
}

#[test]
fn latest_suite_decides_both_reads() {
    let passed = run(3, 1, "15:28", "success");
    assert_reads(
        Suites {
            runs: vec![
                passed.clone(),
                run(2, 1, "14:44", "failure"),
                run(1, 1, "14:10", "failure"),
            ],
            statuses: vec![],
        },
        "success",
        1,
    );
    for (newer, state) in [
        (run(4, 1, "16:00", "failure"), "failure"),
        (run(4, 1, "", ""), "pending"),
    ] {
        assert_reads(
            Suites {
                runs: vec![passed.clone(), newer],
                statuses: vec![],
            },
            state,
            1,
        );
    }
}

#[test]
fn independent_and_unidentified_runs_keep_failures_in_both_reads() {
    let failed = run(1, 1, "14:10", "failure");
    let passed = run(2, 1, "15:28", "success");
    for workflow in [
        json!({"workflow":{"databaseId":18,"name":"CI"},"event":"pull_request"}),
        json!({"workflow":{"databaseId":17,"name":"CI"},"event":"push"}),
        json!({"workflow":{"databaseId":17,"name":"CI"}}),
        json!({"workflow":{"name":"CI"},"event":"pull_request"}),
        Value::Null,
    ] {
        let mut other = passed.clone();
        other["workflowRun"] = workflow;
        assert_reads(
            Suites {
                runs: vec![failed.clone(), other],
                statuses: vec![],
            },
            "failure",
            2,
        );
    }

    let mut runs = vec![failed, passed];
    for row in &mut runs {
        row.as_object_mut().unwrap().remove("workflowRun");
    }
    assert_reads(
        Suites {
            runs,
            statuses: vec![],
        },
        "failure",
        2,
    );
}

#[test]
fn a_different_app_and_a_commit_status_stay_distinct() {
    let runs = vec![run(2, 2, "15:28", "success"), run(1, 1, "14:10", "failure")];
    assert_reads(
        Suites {
            runs,
            statuses: vec![],
        },
        "failure",
        2,
    );
    assert_reads(
        Suites {
            runs: vec![run(2, 1, "15:28", "success")],
            statuses: vec![json!({"context":NAME,"state":"failure"})],
        },
        "failure",
        2,
    );
}

#[test]
fn same_name_jobs_in_one_suite_keep_failures_in_both_reads() {
    let row = |id, suite: u64, result| {
        let mut row = run(id, 1, "14:10", result);
        row["check_suite"]["id"] = json!(suite);
        row
    };
    for (runs, count) in [
        // Two jobs of one workflow run share a name.
        (vec![row(1, 101, "failure"), row(2, 101, "success")], 2),
        (vec![row(1, 101, "success"), row(2, 101, "failure")], 2),
        // Neither row of the later suite is provably the failed job.
        (
            vec![
                row(1, 101, "failure"),
                row(2, 102, "success"),
                row(3, 102, "success"),
            ],
            3,
        ),
        // Nor is the only row of the later suite.
        (
            vec![
                row(1, 101, "failure"),
                row(2, 101, "success"),
                row(3, 102, "success"),
            ],
            3,
        ),
    ] {
        assert_reads(
            Suites {
                runs,
                statuses: vec![],
            },
            "failure",
            count,
        );
    }
}
