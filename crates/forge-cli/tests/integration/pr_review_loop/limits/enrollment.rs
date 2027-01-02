//! Exercise a real writer against one provider and both merge routes against another.
use super::super::super::{
    pr_merge::{github_merge_stub_full, make_github_repo},
    pr_review_handoff,
    support::run_forge_cli_in,
};
use super::*;
use pretty_assertions::assert_eq;

const OLD: &str = "7777777777777777777777777777777777777777";
const HIDDEN: &str = "9999999999999999999999999999999999999999";
const FIXED: &str = "8888888888888888888888888888888888888888";
const TIP: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "3333333333333333333333333333333333333333";
const BEFORE: &str = "2026-07-20T11:00:00Z";
const REVIEW: &str = "2026-07-20T11:59:40Z";
const AFTER: &str = "2026-07-20T13:00:00Z";

fn written(policy: &str, config: Option<&str>, heads: &[&str]) -> StubEnv {
    let stub = StubEnv::new().gh_stub("");
    for head in heads {
        provider(&stub, head, Some(policy), config);
        let out = submit(&stub, head, "[]", &["--auto-state"]);
        assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    }
    stub
}

#[derive(Clone, Copy, PartialEq, Default)]
enum History {
    #[default]
    Ordinary,
    Stale,
    Understated,
    Rollback,
    Advanced,
    Expired,
    Recreated,
    Truncated,
    Gap,
    Unreadable,
    Partial,
    MissingReview,
    MissingFile,
    Hidden,
    RemovedFile,
    RemovedSection,
    Rebased,
    Retarget,
    UnknownTarget,
    GrantBaseTie,
    TiedObservation,
}

struct Admission<'a> {
    queue: bool,
    history: History,
    policy: &'a str,
    enabled: bool,
    activation: &'a str,
    rollback: (&'a str, &'a str),
    historical_path: &'a str,
    before: &'a [(&'a str, &'a str)],
    files: &'a [(&'a str, &'a str)],
    intermediate: &'a [(&'a str, &'a str)],
    original: &'a [(&'a str, &'a str)],
    unreadable: Option<&'a str>,
    lose_test_at_recheck: bool,
    truncate_original: bool,
    excluded_assignment: bool,
}

impl Default for Admission<'_> {
    fn default() -> Self {
        Self {
            queue: false,
            history: History::Ordinary,
            policy: MEDIUM,
            enabled: true,
            activation: BEFORE,
            rollback: ("2026-07-20T11:59:50Z", "2026-07-20T12:00:02Z"),
            historical_path: "docs/guide.md",
            before: &[],
            files: &[],
            original: &[],
            intermediate: &[],
            unreadable: None,
            lose_test_at_recheck: false,
            truncate_original: false,
            excluded_assignment: false,
        }
    }
}

impl Admission<'_> {
    fn check(&self, writer: &StubEnv, refusal: Option<&str>) {
        let records = read_records(writer);
        let head = &records.last().unwrap().expected_head;
        let mut nodes = records
            .iter()
            .enumerate()
            .map(|(i, r)| {
                json!({
                    "author":{"login":"maintainer"},"authorAssociation":"MEMBER",
                    "body":r.marker().unwrap(),"createdAt":match i {
                        _ if self.history==History::Hidden && i+2 < records.len() => [REVIEW,"2026-07-20T11:59:45Z","2026-07-20T11:59:50Z","2026-07-20T11:59:55Z"][i],
                        0 if self.history==History::MissingReview => "",
                        0 => REVIEW,
                        1 => "2026-07-20T12:00:00Z",
                        2 => "2026-07-20T12:00:05Z",
                        3 => "2026-07-20T12:00:10Z",
                        _ => "2026-07-20T12:00:15Z"
                    }
                })
            })
            .collect::<Vec<_>>();
        if self.excluded_assignment {
            let assignment = low_tier_handoff(records.last().unwrap(), None);
            nodes.push(json!({
                "author":{"login":"other"}, "authorAssociation":"NONE", "fullDatabaseId":21,
                "body":assignment.marker().unwrap(), "createdAt":AFTER, "lastEditedAt":null
            }));
        }
        let tmp = make_github_repo(Some("[review_convergence]\nrequire = true\n"));
        let repo = tmp.path().join("repo");
        let stub = StubEnv::new();
        let enqueued = stub.tempdir.path().join("enqueued");
        let merged = stub.tempdir.path().join("github-merged");
        let history = stub.tempdir.path().join("history");
        let policy = json!({"data":{"repository":{
            "mergeQueue":self.queue.then(||json!({"configuration":{"mergeMethod":"SQUASH"}})),
            "issues":{"nodes":[]},"pullRequest":{"id":"PR_node7","isInMergeQueue":false}
        }}});
        let mut queue = format!(
            r#"      *"ForgeEnqueuePullRequest"*) touch {}; echo '{{"data":{{"enqueuePullRequest":{{"mergeQueueEntry":{{"state":"QUEUED","position":1}}}}}}}}' ;;
      *"ForgeMergeQueuePoll"*) echo '{{"data":{{"repository":{{"pullRequest":{{"state":"MERGED","mergeCommit":{{"oid":"merge456"}},"mergeQueueEntry":null}}}}}}}}' ;;"#,
            enqueued.display()
        );
        if let Some(assignment) = records.iter().rev().find(|r| {
            matches!(
                r.payload,
                forge_cli::ops::review_state::ReviewStatePayload::ReviewHandoff { .. }
            )
        }) {
            let mut pass = pr_review_handoff::review(head, "pass");
            pass["author"] = json!({"login":"successor","__typename":"User","id":"USER_1"});
            pass["submittedAt"] = AFTER.into();
            pass["body"] = format!(
                "{}\n<!-- forge-cli:review-handoff:v1 {} -->",
                pass["body"].as_str().unwrap(),
                assignment.record_digest
            )
            .into();
            for (query, rows) in [
                ("states: [PENDING]", json!([])),
                ("reviews(first:", json!([pass])),
            ] {
                let reviews = json!({"data":{"viewer":{"login":"maintainer"},"repository":{"pullRequest":{
                    "headRefOid":head,"reviews":{"nodes":rows,"pageInfo":{"hasNextPage":false,"endCursor":null}}
                }}}});
                queue.push_str(&format!(
                    "\n      *\"{query}\"*) printf '%s\\n' '{reviews}' ;;"
                ));
            }
        }
        let script = github_merge_stub_full(&stub,"","",true,None,
            r#"[{"name":"ci","bucket":"pass","state":"COMPLETED","isRequired":true}]"#,
            &policy.to_string(),&queue)
            .replace(r#""comments":{"nodes":[]"#,&format!(r#""comments":{{"totalCount":{},"nodes":{}"#,nodes.len(),json!(nodes)))
            .replace("head123",head).replace("  \"api --paginate\"",r#"  "api repos/acme/widgets") echo '{"full_name":"acme/widgets","default_branch":"stable"}' ;;
  "api --paginate""#);
        let current = tier_retry::with_trees(
            &script,
            head,
            Some(self.policy),
            self.enabled
                .then_some(&*ENABLED.replace("role:lead", "login:lead")),
            self.before,
            self.files,
        );
        let mut script = prior_reads(
            &current,
            HEAD,
            TIP,
            self.policy,
            Some(ENABLED),
            self.historical_path,
        );
        if !self.original.is_empty() {
            script = tier_retry::with_trees(
                &current,
                HEAD,
                Some(self.policy),
                Some(ENABLED),
                self.before,
                self.original,
            );
        }
        if !self.intermediate.is_empty() {
            script = tier_retry::with_trees(
                &script,
                REPAIR,
                Some(self.policy),
                Some(ENABLED),
                self.before,
                self.intermediate,
            );
        }
        if let Some(path) = self.unreadable {
            script = script
                .replace(&format!("contents/{path}?ref={head}"), "unavailable")
                .replace(&format!("contents/{path}?ref={BASE}"), "unavailable");
        }
        if self.truncate_original {
            script = script
                .lines()
                .map(|line| {
                    if line.contains(&format!(r#""sha":"{HEAD}","tree":["#)) {
                        line.replace("\"truncated\":false", "\"truncated\":true")
                    } else {
                        line.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        if self.lose_test_at_recheck {
            // Only the reverse check reads the historical test. The live test
            // also participates in the independent test-integrity gate.
            let seen = stub.tempdir.path().join("test-read");
            script = script.replacen("case \"$*\" in", &format!(
                "case \"$*\" in\n  *\"contents/tests/queue.rs?ref={HEAD}\"*) if test -f {seen}; then exit 1; fi; touch {seen} ;;\nesac\ncase \"$*\" in",
                seen = seen.display()
            ),1);
        }
        let created = |sha: &str| {
            json!({"ref":"refs/heads/stable","activity_type":"branch_creation",
            "after":sha,"before":"0".repeat(40),"timestamp":self.activation})
        };
        let update = |from: &str, to: &str, time: &str| {
            json!({"ref":"refs/heads/stable","activity_type":"force_push",
            "after":to,"before":from,"timestamp":time})
        };
        let activity = match self.history {
            History::TiedObservation => json!([update(OLD, TIP, REVIEW), created(OLD)]),
            History::Hidden
            | History::Retarget
            | History::UnknownTarget
            | History::GrantBaseTie => json!([created(TIP)]),
            History::Rebased | History::RemovedFile | History::RemovedSection => json!([
                update(OLD, TIP, self.rollback.1),
                update(TIP, OLD, self.rollback.0),
                created(TIP)
            ]),
            History::Gap => json!([update(OLD, TIP, AFTER), created(BASE)]),
            History::Recreated => {
                json!([created(TIP),{"ref":"refs/heads/stable","activity_type":"branch_deletion",
                "after":"0".repeat(40),"before":OLD,"timestamp":"2026-07-20T12:30:00Z"},
                {"ref":"refs/heads/stable","activity_type":"branch_creation","after":OLD,
                 "before":"0".repeat(40),"timestamp":BEFORE}])
            }
            History::Truncated | History::Partial => json!([update(OLD, TIP, AFTER), created(OLD)]),
            History::Ordinary
            | History::MissingReview
            | History::MissingFile
            | History::Unreadable => json!([created(TIP)]),
            History::Advanced => json!([update(OLD, TIP, "2026-07-20T11:59:39Z"), created(OLD)]),
            History::Stale | History::Expired => {
                json!([update(OLD, TIP, "2026-07-20T11:30:00Z"), created(OLD)])
            }
            _ => json!([
                update(OLD, TIP, "2026-07-20T12:00:07Z"),
                update(TIP, OLD, "2026-07-20T12:00:02Z"),
                created(TIP)
            ]),
        };
        if matches!(self.history, History::Advanced | History::Expired) {
            script = prior_reads(&script, HEAD, OLD, MEDIUM, Some(ENABLED), "docs/guide.md");
        } else if matches!(
            self.history,
            History::Rebased | History::Stale | History::Rollback | History::Understated
        ) {
            let high = matches!(self.history, History::Understated | History::Rebased);
            script = prior_reads(
                &script,
                REPAIR,
                OLD,
                if high { HIGH } else { MEDIUM },
                high.then_some(ENABLED),
                "docs/guide.md",
            );
        }
        if matches!(
            self.history,
            History::Hidden | History::RemovedFile | History::RemovedSection
        ) {
            script = prior_reads(&script, REPAIR, TIP, MEDIUM, Some(ENABLED), "docs/guide.md");
            script = prior_reads(
                &script,
                HIDDEN,
                TIP,
                MEDIUM,
                Some(ENABLED),
                "src/protected.rs",
            );
        }
        if matches!(self.history, History::RemovedFile | History::RemovedSection) {
            let cases = "case \"$1 $2\" in\n";
            let prior = tier_retry::with_policy(
                cases,
                REPAIR,
                (self.history == History::RemovedSection).then_some(MEDIUM),
                None,
            )
            .replace(TIP, OLD);
            script = script.replacen(cases, &prior, 1);
        }
        if self.history == History::Rebased {
            script = prior_reads(&script, HIDDEN, TIP, MEDIUM, Some(ENABLED), "docs/guide.md");
        }
        let mut configs = json!({"data":{"repository":{"r0":{"oid":OLD},"c0":{"isBinary":false,"byteSize":ENABLED.len(),"text":ENABLED,"isTruncated":self.history==History::Truncated}}}});
        if self.history == History::Partial {
            configs["errors"] = json!([{"message":"partial response"}]);
        }
        let mut comparison = json!({"base_commit":{"sha":BASE},"merge_base_commit":{"sha":BASE},
            "files":[{"filename":self.historical_path,"status":"added","sha":"4".repeat(40),"additions":1,"deletions":0}]});
        if !self.original.is_empty() {
            comparison["files"] = json!(tier_retry::changed(self.before, self.original));
        }
        let mut repair = comparison
            .to_string()
            .replace(self.historical_path, "docs/guide.md");
        if !self.intermediate.is_empty() {
            let mut intermediate = comparison.clone();
            intermediate["files"] = json!(tier_retry::changed(self.before, self.intermediate));
            repair = intermediate.to_string();
        }
        if self.history == History::MissingFile {
            comparison["files"] = json!([]);
        }
        let target = match self.history {
            History::UnknownTarget => "echo release",
            History::Retarget => {
                "if test -f scope-read; then echo release; else touch scope-read; echo main; fi"
            }
            _ => "echo main",
        };
        let initial_base = json!({"ref":"refs/heads/main","activity_type":"branch_creation",
            "after":BASE,"before":"0".repeat(40),"timestamp":"2026-07-20T09:00:00Z"});
        let bases = if self.history == History::GrantBaseTie {
            // This base has no verifiable comparison. It expires exactly at approval.
            json!([
                {"ref":"refs/heads/main","activity_type":"push",
                 "before":OLD,"after":BASE,"timestamp":"2026-07-20T12:00:01Z"},
                {"ref":"refs/heads/main","activity_type":"push",
                 "before":BASE,"after":OLD,"timestamp":"2026-07-20T12:00:00Z"},
                initial_base
            ])
        } else {
            json!([initial_base])
        };
        let script = script.replacen(
            "case \"$*\" in",
            &format!(
                r#"case "$*" in
  *"/activity?"*"main"*) printf 'HTTP/2.0 200 OK\r\n\r\n'; echo '{bases}'; exit 0 ;;
  *"/activity?"*"release"*) exit 1 ;;
  "api repos/acme/widgets/pulls/7 --jq "*".base.ref"*) printf '%s ' {BASE}; {target}; exit 0 ;;
  *"ForgeReviewHistory"*) cat <<'JSON'
{configs}
JSON
    exit 0 ;;
  *"/activity?"*) touch {history}; {failure} printf 'HTTP/2.0 200 OK\r\n\r\n'; echo '{activity}'; exit 0 ;;
  "api repos/acme/widgets/pulls/7 --jq .created_at") echo 2026-07-20T11:45:00Z; exit 0 ;;
  "api repos/acme/widgets/compare/{BASE}...{REPAIR}"*"map("*) echo '{repair}'; exit 0 ;;
  "api repos/acme/widgets/compare/{BASE}...{HIDDEN}"*) echo '{hidden}'; exit 0 ;;
  "api repos/acme/widgets/compare/{BASE}...{HEAD}"*"map("*) echo '{comparison}'; exit 0 ;;
  "api repos/acme/widgets/issues/comments/21") cat {approval}; exit $? ;;"#,
                failure=if self.history==History::Unreadable { "exit 1;" } else { "" },
                hidden=if self.history==History::Rebased {repair.clone()}else{repair.replace("docs/guide.md","src/protected.rs")},
                history = history.display(),
                approval = writer.tempdir.path().join("approval.json").display()
            ),
            1,
        );
        let stub = if self.files.is_empty()
            && self
                .before
                .iter()
                .any(|(path, _)| *path == "tests/queue.rs")
        {
            // The independent test-integrity gate also needs a declaration
            // and the assigned reviewer's confirmation of the exact digest.
            let body = "## Test changes\n- tests/queue.rs | assertion-change | Retired the queue behavior.\n- tests/queue.rs | deleted-test | Retired the queue behavior.";
            let script = script.replace(r#""body":"""#, &format!(r#""body":{}"#, json!(body)));
            let stub = stub.gh_gate_stub(&script);
            let preview = run_forge_cli_in(
                &stub,
                &[
                    "--provider",
                    "github",
                    "--repo",
                    "acme/widgets",
                    "--format",
                    "json",
                    "pr",
                    "review-handoff",
                    "test-changes",
                    "7",
                    "--expected-head",
                    head,
                ],
                Some(&repo),
            );
            assert_eq!(preview.code, 0, "{} {}", preview.stdout, preview.stderr);
            let data = parse_envelope(&preview.stdout);
            let confirmation = data["data"]["confirmation"].as_str().unwrap();
            stub.write_gate_stub(&script.replace(
                "<!-- forge-cli:review-handoff:",
                &format!("{confirmation}\\n<!-- forge-cli:review-handoff:"),
            ));
            stub
        } else {
            stub.gh_gate_stub(&script)
        };
        let out = run_forge_cli_in(
            &stub,
            &[
                "--provider",
                "github",
                "--repo",
                "acme/widgets",
                "--format",
                "json",
                "pr",
                "merge",
                "7",
                "--keep-branch",
                "--review-convergence=false",
            ],
            Some(&repo),
        );
        let envelope = parse_envelope(&out.stdout);
        let detail = format!("{} {}", out.stdout, out.stderr);
        if self.excluded_assignment {
            assert_eq!(
                (out.code, merged.exists(), enqueued.exists()),
                (69, false, false),
                "assertion failed: filtered assignment reached merge: {detail}"
            );
            assert!(!history.exists());
        }
        if refusal == Some("awaiting_designated_review") {
            assert_eq!(out.code, 65, "{detail}");
        }
        if let Some(code) = refusal {
            assert_eq!(envelope["error"]["code"], code, "{detail}");
            if self.history == History::Unreadable {
                assert_eq!(envelope["error"]["details"]["retryable"], true, "{detail}");
            }
            assert!(!enqueued.exists() && !merged.exists());
        } else {
            assert_eq!(out.code, 0, "{detail}");
            assert_eq!(
                (enqueued.exists(), merged.exists()),
                (self.queue, !self.queue)
            );
        }
        if !self.excluded_assignment
            && self.history != History::MissingReview
            && refusal != Some("review_state_conflict")
        {
            assert_eq!(history.exists(), self.enabled);
        }
    }
}

fn hidden(queue: bool) {
    let writer = written(MEDIUM, None, &[REPAIR]);
    Admission {
        queue,
        ..Default::default()
    }
    .check(&writer, Some("review_enrollment_mismatch"));
}

fn understated(queue: bool) {
    let writer = written(MEDIUM, Some(ENABLED), &[HEAD, REPAIR]);
    Admission {
        queue,
        historical_path: "src/protected.rs",
        ..Default::default()
    }
    .check(&writer, Some("review_tier_understated"));
}

#[test]
fn direct_refuses_hidden_enrollment() {
    hidden(false);
}
#[test]
fn queue_refuses_hidden_enrollment() {
    hidden(true);
}
#[test]
fn direct_refuses_understated_earlier_head() {
    understated(false);
}
#[test]
fn queue_refuses_understated_earlier_head() {
    understated(true);
}

#[test]
fn pre_activation_review_keeps_its_budget() {
    Admission {
        activation: AFTER,
        ..Default::default()
    }
    .check(&written(MEDIUM, None, &[REPAIR]), None);
}

#[test]
fn tied_and_missing_times_are_not_pre_activation() {
    let writer = written(MEDIUM, None, &[REPAIR]);
    for activation in [REVIEW, ""] {
        Admission {
            activation,
            ..Default::default()
        }
        .check(&writer, Some("review_enrollment_unverifiable"));
    }
}

#[test]
fn disabled_merges_without_history_reads() {
    Admission {
        enabled: false,
        ..Default::default()
    }
    .check(&written(MEDIUM, None, &[REPAIR]), None);
}

#[test]
fn enrolled_reviews_merge_at_every_tier() {
    let low = "docs = ['docs/**']";
    Admission {
        policy: low,
        ..Default::default()
    }
    .check(&written(low, Some(ENABLED), &[REPAIR]), None);
    Admission::default().check(
        &depth::reviewed(written(MEDIUM, Some(ENABLED), &[REPAIR]), REPAIR),
        None,
    );
    let writer = StubEnv::new().gh_stub("");
    provider_files(
        &writer,
        REPAIR,
        Some(depth::RISK),
        Some(ENABLED),
        depth::FILES,
    );
    Admission {
        policy: depth::RISK,
        files: depth::FILES,
        ..Default::default()
    }
    .check(&depth::checked(writer, REPAIR), None);
}

fn prior_reads(
    script: &str,
    head: &str,
    tip: &str,
    policy: &str,
    config: Option<&str>,
    path: &str,
) -> String {
    let cases = "case \"$1 $2\" in\n";
    let prior = tier_retry::with_policy(cases, head, Some(policy), config)
        .replace("docs/guide.md", path)
        .replace(TIP, tip);
    script.replacen(cases, &prior, 1)
}

fn grant_case(queue: bool, grant: History, refusal: Option<&str>) {
    let (writer, state) = stopped(MEDIUM);
    let config = (grant == History::Understated).then_some(ENABLED);
    provider(&writer, REPAIR, Some(MEDIUM), config);
    let provider_file = writer.tempdir.path().join("gh");
    let script = fs::read_to_string(&provider_file)
        .unwrap()
        .replace(TIP, OLD);
    writer.write_stub("gh", &script);
    let result = extend(&writer, &state, "maintainer");
    assert_eq!(result["ok"], true, "{result}");
    // An extension first replays the exact stopped inventory.
    provider(&writer, REPAIR, Some(MEDIUM), Some(ENABLED));
    let script = fs::read_to_string(&provider_file).unwrap();
    writer.write_stub(
        "gh",
        &prior_reads(&script, REPAIR, OLD, MEDIUM, config, "docs/guide.md"),
    );
    let out = submit(&writer, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    provider(&writer, FIXED, Some(MEDIUM), Some(ENABLED));
    let script = fs::read_to_string(provider_file).unwrap();
    writer.write_stub(
        "gh",
        &prior_reads(&script, REPAIR, OLD, MEDIUM, config, "docs/guide.md"),
    );
    let mut fixed: Value = serde_json::from_str(BLOCKER).unwrap();
    fixed[0]["status"] = "fixed".into();
    let out = submit(&writer, FIXED, &fixed.to_string(), &["--auto-state"]);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let writer = if refusal.is_none() {
        depth::reviewed(writer, FIXED)
    } else {
        writer
    };
    Admission {
        queue,
        history: grant,
        ..Default::default()
    }
    .check(&writer, refusal);
}

#[test]
fn direct_refuses_stale_grant_policy() {
    grant_case(false, History::Stale, Some("review_policy_window_mismatch"));
}
#[test]
fn queue_refuses_stale_grant_policy() {
    grant_case(true, History::Stale, Some("review_policy_window_mismatch"));
}
#[test]
fn direct_refuses_understated_grant() {
    grant_case(false, History::Understated, Some("review_tier_understated"));
}
#[test]
fn queue_refuses_understated_grant() {
    grant_case(true, History::Understated, Some("review_tier_understated"));
}
#[test]
fn approved_extension_during_real_rollback_merges() {
    grant_case(false, History::Rollback, None);
}

fn accepted_finding() -> StubEnv {
    let (writer, state) = stopped(MEDIUM);
    let (input, marker) = acceptance_proposal(&state);
    approve(&writer, &marker, "maintainer");
    let out = submit(
        &writer,
        REPAIR,
        &input.to_string(),
        &[
            "--expected-state",
            state["state_tip_digest"].as_str().unwrap(),
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    writer
}

#[test]
fn accepted_finding_merges_with_independent_approval() {
    let writer = accepted_finding();
    Admission::default().check(&depth::reviewed(writer, REPAIR), None);
}

#[test]
fn grant_covers_target_replaced_at_approval() {
    let writer = accepted_finding();
    Admission {
        history: History::GrantBaseTie,
        ..Default::default()
    }
    .check(&writer, Some("review_enrollment_unverifiable"));
}

#[test]
fn policy_must_have_been_published_during_the_observation_window() {
    let writer = StubEnv::new().gh_stub("");
    provider(&writer, HEAD, Some(MEDIUM), Some(ENABLED));
    let script = fs::read_to_string(writer.tempdir.path().join("gh"))
        .unwrap()
        .replace(TIP, OLD);
    writer.write_stub("gh", &script);
    let first = submit(&writer, HEAD, "[]", &[]);
    assert_eq!(first.code, 0, "{}", first.stdout);
    provider_files(
        &writer,
        REPAIR,
        Some(depth::RISK),
        Some(ENABLED),
        depth::FILES,
    );
    let next = submit(&writer, REPAIR, "[]", &["--auto-state"]);
    assert_eq!(next.code, 0, "{}", next.stdout);
    let writer = depth::checked(writer, REPAIR);
    for (grant, refusal) in [
        (History::Advanced, None),
        (History::Expired, Some("review_policy_window_mismatch")),
    ] {
        Admission {
            policy: depth::RISK,
            files: depth::FILES,
            history: grant,
            ..Default::default()
        }
        .check(&writer, refusal);
    }
}

#[test]
fn successor_with_an_observation_and_bound_pass_can_merge() {
    use forge_cli::ops::review_state::{ReviewStatePayload, ReviewStateRecord, sha256_digest};
    let writer = StubEnv::new()
        .gh_stub("")
        .env("AGENT_SESSION_ID", "new-reviewer")
        .env("AGENT_REVIEW_ASSIGNMENT_GENERATION", "2");
    provider(&writer, REPAIR, Some(MEDIUM), Some(ENABLED));
    let mut assignment = pr_review_handoff::handoff(None);
    assignment.base_sha = BASE.into();
    assignment.assigned_head = REPAIR.into();
    let mut records = String::new();
    let mut previous = None;
    for i in 0..3 {
        assignment.surrendered = i == 1;
        if i == 2 {
            assignment.assignment_generation = 2;
            assignment.reviewer_digest = sha256_digest(b"new-reviewer");
            assignment.review_author = "successor".into();
        }
        let row = ReviewStateRecord::new(
            "acme/widgets",
            7,
            REPAIR,
            i,
            previous,
            ReviewStatePayload::ReviewHandoff {
                handoff: assignment.clone(),
            },
        )
        .unwrap();
        records.push_str(&format!("{}\n", json!(row.marker().unwrap())));
        previous = Some(row.record_digest);
    }
    fs::write(writer.tempdir.path().join("ledger.jsonl"), records).unwrap();
    let writer = depth::broker(writer, "new-reviewer");
    let out = submit(
        &writer,
        REPAIR,
        &depth::full(REPAIR).to_string(),
        &["--auto-state"],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    Admission::default().check(&writer, None);
}

#[test]
fn deletion_and_recreation_do_not_reset_activation() {
    let writer = written(MEDIUM, None, &[REPAIR]);
    Admission {
        activation: AFTER,
        history: History::Recreated,
        ..Default::default()
    }
    .check(&writer, Some("review_enrollment_mismatch"));
}

#[test]
fn incomplete_history_is_never_pre_activation() {
    let writer = written(MEDIUM, None, &[REPAIR]);
    for history in [
        History::Gap,
        History::Unreadable,
        History::Partial,
        History::Truncated,
        History::MissingReview,
    ] {
        Admission {
            history,
            ..Default::default()
        }
        .check(&writer, Some("review_enrollment_unverifiable"));
    }
}

#[test]
fn missing_historical_file_is_not_a_clean_comparison() {
    let writer = written(MEDIUM, Some(ENABLED), &[HEAD, REPAIR]);
    Admission {
        history: History::MissingFile,
        ..Default::default()
    }
    .check(&writer, Some("review_enrollment_unverifiable"));
}

#[path = "omissions.rs"]
mod omissions;

fn retarget(queue: bool) {
    let writer = depth::reviewed(written(MEDIUM, Some(ENABLED), &[REPAIR]), REPAIR);
    for history in [History::UnknownTarget, History::Retarget] {
        Admission {
            queue,
            history,
            ..Default::default()
        }
        .check(&writer, Some("review_enrollment_unverifiable"));
    }
}

#[test]
fn direct_refuses_same_sha_retarget() {
    retarget(false);
}

#[test]
fn queue_refuses_same_sha_retarget() {
    retarget(true);
}

#[test]
fn bound_policy_must_predate_the_observation() {
    Admission {
        history: History::TiedObservation,
        ..Default::default()
    }
    .check(
        &written(MEDIUM, Some(ENABLED), &[REPAIR]),
        Some("review_policy_window_mismatch"),
    );
}

fn missing_reverse_check(queue: bool) {
    let writer = written(HIGH, Some(ENABLED), &[REPAIR]);
    // Digest of this enrolled observation on the pre-depth implementation.
    assert_eq!(
        read_records(&writer)[0].record_digest,
        "sha256:0b10533fdd3fed581d168917e7aa7ccdedcddf9f4467590d203701164df32d2e"
    );
    Admission {
        queue,
        policy: HIGH,
        ..Default::default()
    }
    .check(&writer, Some("review_reverse_check_required"));
}

#[test]
fn direct_refuses_missing_reverse_check() {
    missing_reverse_check(false);
}

#[test]
fn queue_refuses_missing_reverse_check() {
    missing_reverse_check(true);
}

#[path = "depth.rs"]
mod depth;

#[test]
fn ownership_provenance_precedes_low_tier_merge() {
    let policy = "docs = ['docs/**']";
    let writer = written(policy, Some(ENABLED), &[REPAIR]);
    Admission {
        policy,
        excluded_assignment: true,
        ..Default::default()
    }
    .check(&writer, Some("review_publisher_unavailable"));
}

use forge_cli::ops::review_state::ReviewStateRecord;

fn low_tier_handoff(previous: &ReviewStateRecord, reason: Option<&str>) -> ReviewStateRecord {
    use forge_cli::ops::review_state::ReviewStatePayload;
    let mut handoff = pr_review_handoff::handoff(reason);
    handoff.assigned_head = previous.expected_head.clone();
    handoff.base_sha = BASE.into();
    handoff.assignment_generation = previous.assignment_generation.unwrap_or(0) + 1;
    ReviewStateRecord::new(
        "acme/widgets",
        7,
        &previous.expected_head,
        previous.generation + 1,
        Some(previous.record_digest.clone()),
        ReviewStatePayload::ReviewHandoff { handoff },
    )
    .unwrap()
}

#[test]
fn ownership_provenance_after_release_at_low_tier_merge() {
    let policy = "docs = ['docs/**']";
    let writer = written(policy, Some(ENABLED), &[REPAIR]);
    let observation = read_records(&writer).remove(0);
    let assignment = low_tier_handoff(&observation, None);
    let release = low_tier_handoff(&assignment, Some("publisher-unavailable"));
    let next = low_tier_handoff(&release, None);
    let path = writer.tempdir.path().join("ledger.jsonl");
    let released = format!(
        "{}{}\n{}\n",
        ledger(&writer),
        json!(assignment.marker().unwrap()),
        json!(release.marker().unwrap())
    );
    let admission = Admission {
        policy,
        ..Default::default()
    };
    fs::write(
        &path,
        format!("{released}{}\n", json!(next.marker().unwrap())),
    )
    .unwrap();
    admission.check(&writer, Some("awaiting_designated_review"));
    fs::write(&path, released).unwrap();
    admission.check(&writer, None);
    Admission {
        excluded_assignment: true,
        ..admission
    }
    .check(&writer, Some("review_publisher_unavailable"));
}
