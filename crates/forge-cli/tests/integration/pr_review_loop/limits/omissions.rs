use super::*;
use pretty_assertions::assert_eq;

fn replace_attempt(
    writer: &StubEnv,
    from: &str,
    head: &str,
    policy: Option<&str>,
    inventory: Value,
) {
    let tip = inspect(writer)["state_tip_digest"]
        .as_str()
        .unwrap()
        .to_owned();
    provider(
        writer,
        head,
        policy,
        Some(&ENABLED.replace("role:lead", "login:lead")),
    );
    let script = fs::read_to_string(writer.tempdir.path().join("gh")).unwrap();
    let comparison = json!({"status":"ahead","ahead_by":1,"behind_by":0,"total_commits":1,
        "base_commit":{"sha":from},"merge_base_commit":{"sha":from},
        "commits":[{"sha":head,"commit":{"verification":{"verified":true,"reason":"valid"}}}]});
    writer.write_stub("gh",&script.replacen("case \"$*\" in",&format!(
        "case \"$*\" in\n  \"api repos/acme/widgets/compare/{from}...{head}?per_page=100&page=1\") echo '{comparison}'; exit 0 ;;"),1));
    let input = json!({"schema_version":"forge-cli.review-loop-supersession.v1",
        "supersession":{"superseded_record":tip,"reason":"signed-fast-forward"},
        "findings":inventory});
    let out = submit(
        writer,
        head,
        &input.to_string(),
        &["--expected-state", &tip],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
}

fn hidden_file(queue: bool, replacement: bool) {
    let writer = if replacement {
        let (writer, _) = stopped(MEDIUM);
        replace_attempt(
            &writer,
            REPAIR,
            HIDDEN,
            None,
            serde_json::from_str(BLOCKER).unwrap(),
        );
        assert!(read_records(&writer).last().unwrap().tier.is_none());
        writer
    } else {
        let writer = StubEnv::new().gh_stub("");
        provider(&writer, HEAD, Some(MEDIUM), Some(ENABLED));
        let out = submit(&writer, HEAD, BLOCKER, &[]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        provider(&writer, HIDDEN, None, None);
        let out = submit(&writer, HIDDEN, BLOCKER, &["--auto-state"]);
        assert_eq!(out.code, 0, "{}", out.stdout);
        assert!(read_records(&writer).last().unwrap().tier.is_none());
        provider(&writer, REPAIR, Some(MEDIUM), Some(ENABLED));
        let out = submit(&writer, REPAIR, BLOCKER, &["--auto-state"]);
        assert_eq!(
            parse_envelope(&out.stdout)["error"]["code"],
            "review_round_limit_exceeded",
            "{}",
            out.stdout
        );
        writer
    };
    let mut fixed: Value = serde_json::from_str(BLOCKER).unwrap();
    fixed[0]["status"] = "fixed".into();
    replace_attempt(
        &writer,
        if replacement { HIDDEN } else { REPAIR },
        FIXED,
        Some(MEDIUM),
        fixed.clone(),
    );
    let state = inspect(&writer);
    let result = extend_at(&writer, &state, "lead", FIXED);
    assert_eq!(result["ok"], true, "{result}");
    let out = submit(&writer, FIXED, &fixed.to_string(), &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    Admission {
        queue,
        history: History::Hidden,
        ..Default::default()
    }
    .check(&writer, Some("review_tier_understated"));
}

#[test]
fn direct_refuses_missing_observation_tier() {
    hidden_file(false, false);
}
#[test]
fn queue_refuses_missing_observation_tier() {
    hidden_file(true, false);
}
#[test]
fn direct_refuses_missing_supersession_tier() {
    hidden_file(false, true);
}
#[test]
fn queue_refuses_missing_supersession_tier() {
    hidden_file(true, true);
}

fn interrupted_writer(policy: Option<&str>, config: Option<&str>, rollback: bool) -> StubEnv {
    let writer = written(MEDIUM, Some(ENABLED), &[HEAD]);
    provider(&writer, REPAIR, policy, config);
    if rollback {
        let script = fs::read_to_string(writer.tempdir.path().join("gh"))
            .unwrap()
            .replace(TIP, OLD);
        writer.write_stub("gh", &script);
    }
    let out = submit(&writer, REPAIR, "[]", &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    provider(&writer, REPAIR, Some(MEDIUM), Some(ENABLED));
    let out = submit(&writer, REPAIR, "[]", &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    writer
}

fn interrupted(history: History, policy: Option<&str>, queue: bool, refusal: Option<&str>) {
    let writer = interrupted_writer(policy, None, history != History::Ordinary);
    let writer = if refusal.is_none() {
        depth::reviewed(writer, REPAIR)
    } else {
        writer
    };
    Admission {
        history,
        queue,
        ..Default::default()
    }
    .check(&writer, refusal);
}

#[test]
fn direct_refuses_hidden_section_after_enrollment() {
    interrupted(
        History::Ordinary,
        Some(MEDIUM),
        false,
        Some("review_enrollment_mismatch"),
    );
}
#[test]
fn queue_refuses_hidden_section_after_enrollment() {
    interrupted(
        History::Ordinary,
        Some(MEDIUM),
        true,
        Some("review_enrollment_mismatch"),
    );
}
#[test]
fn restoration_preserves_honest_intermediate_observations() {
    interrupted(History::RemovedFile, None, false, None);
    interrupted(History::RemovedSection, Some(MEDIUM), true, None);
}

fn rebased(policy: &str) -> StubEnv {
    use forge_cli::ops::review_state::{ReviewStateRecord, parse_chain, rebase};
    let writer = written(policy, Some(ENABLED), &[HEAD]);
    let first = read_records(&writer).pop().unwrap();
    let body = first.marker().unwrap();
    let chain = parse_chain([body.as_str()], "acme/widgets", 7).unwrap();
    let transition = rebase::apply(
        &chain,
        HIDDEN,
        chain.tip_digest.as_deref(),
        &rebase::RebaseRequest {
            from_record: first.record_digest.clone(),
            old_base: "a".repeat(40),
            new_base: BASE.into(),
        },
        &rebase::RebaseProof {
            tree: "b".repeat(40),
            patch_id: "c".repeat(40),
        },
    )
    .unwrap();
    let receipt = ReviewStateRecord::new(
        "acme/widgets",
        7,
        HIDDEN,
        1,
        Some(first.record_digest),
        transition.into_payload(),
    )
    .unwrap();
    fs::write(
        writer.tempdir.path().join("ledger.jsonl"),
        format!("{}{}\n", ledger(&writer), json!(receipt.marker().unwrap())),
    )
    .unwrap();
    writer
}

fn rebase_grant(queue: bool) {
    let writer = rebased(MEDIUM);
    provider(
        &writer,
        REPAIR,
        Some(MEDIUM),
        Some(&ENABLED.replace("role:lead", "login:lead")),
    );
    let out = submit(&writer, REPAIR, BLOCKER, &["--auto-state"]);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_round_limit_exceeded",
        "{}",
        out.stdout
    );
    let stopped = inspect(&writer);
    let (input, marker) = acceptance_proposal(&stopped);
    approve(&writer, &marker, "lead");
    let file = writer.tempdir.path().join("approval.json");
    let approval = fs::read_to_string(&file)
        .unwrap()
        .replace("12:00:01", "12:00:07");
    fs::write(file, approval).unwrap();
    let out = submit(
        &writer,
        REPAIR,
        &input.to_string(),
        &[
            "--expected-state",
            stopped["state_tip_digest"].as_str().unwrap(),
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    Admission {
        queue,
        history: History::Rebased,
        ..Default::default()
    }
    .check(&writer, Some("review_tier_understated"));
}

#[test]
fn direct_refuses_grant_below_rebased_risk() {
    rebase_grant(false);
}
#[test]
fn queue_refuses_grant_below_rebased_risk() {
    rebase_grant(true);
}

#[test]
fn tierless_rebase_requires_observation_covering_the_higher_floor() {
    let policy = "medium = ['docs/**','src/**','app/**']\ntests = ['tests/**']";
    let writer = rebased(policy);
    provider_files(&writer, REPAIR, Some(policy), Some(ENABLED), depth::FILES);
    let out = submit(&writer, REPAIR, "[]", &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let admission = Admission {
        policy,
        files: depth::FILES,
        history: History::Rebased,
        ..Default::default()
    };
    admission.check(&writer, Some("review_tier_observation_required"));
    let script = fs::read_to_string(writer.tempdir.path().join("gh")).unwrap();
    writer.write_stub("gh", &script.replace("echo contributor", "echo forge-bot"));
    let out = submit(
        &writer,
        REPAIR,
        "[]",
        &["--auto-state", "--raise-tier", "high"],
    );
    assert_eq!(out.code, 0, "{}", out.stdout);
    admission.check(&depth::checked(writer, REPAIR), None);
}

fn false_rollback(queue: bool) {
    let writer = interrupted_writer(Some(MEDIUM), None, false);
    let records = read_records(&writer);
    let budgets: Vec<_> = records
        .iter()
        .map(|record| {
            let forge_cli::ops::review_state::ReviewStatePayload::ReviewLoop { state } =
                &record.payload
            else {
                panic!("expected an ordinary observation");
            };
            assert!(state.extensions.is_empty());
            state.budget.max_repair_rounds
        })
        .collect();
    assert_eq!(budgets, [1, 5, 5]);
    let tier = records[1].tier.as_ref().unwrap();
    assert_eq!(tier.policy_commit, TIP);
    assert!(!tier.review_loop);
    Admission {
        queue,
        history: History::RemovedSection,
        ..Default::default()
    }
    .check(&writer, Some("review_enrollment_mismatch"));
}

#[test]
fn direct_refuses_rollback_at_another_commit() {
    false_rollback(false);
}

#[test]
fn queue_refuses_rollback_at_another_commit() {
    false_rollback(true);
}

#[test]
fn active_flag_must_match_the_historical_commit() {
    let writer = interrupted_writer(Some(MEDIUM), Some(ENABLED), true);
    Admission {
        history: History::RemovedSection,
        ..Default::default()
    }
    .check(&writer, Some("review_enrollment_mismatch"));
}

fn tied_rebase(queue: bool, rollback: (&str, &str)) {
    let writer = rebased(MEDIUM);
    provider(&writer, REPAIR, Some(MEDIUM), Some(ENABLED));
    let out = submit(&writer, REPAIR, "[]", &["--auto-state"]);
    assert_eq!(out.code, 0, "{}", out.stdout);
    Admission {
        queue,
        history: History::Rebased,
        rollback,
        ..Default::default()
    }
    .check(&writer, Some("review_tier_observation_required"));
}

#[test]
fn direct_refuses_high_policy_tied_with_rebase() {
    tied_rebase(false, ("2026-07-20T12:00:00Z", "2026-07-20T12:00:02Z"));
}

#[test]
fn queue_refuses_high_policy_tied_with_rebase() {
    tied_rebase(true, ("2026-07-20T12:00:00Z", "2026-07-20T12:00:02Z"));
}

#[test]
fn high_policy_replaced_at_rebase_window_start_counts() {
    tied_rebase(false, ("2026-07-20T11:59:35Z", REVIEW));
}
