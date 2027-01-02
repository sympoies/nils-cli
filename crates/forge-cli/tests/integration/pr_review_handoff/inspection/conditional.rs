use super::*;
use pretty_assertions::assert_eq;

fn managed(stub: StubEnv) -> StubEnv {
    let config = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("identity.toml"),
        r#"version = 1
[credentials.reader]
kind = "env"
name = "FIXTURE_READ_CREDENTIAL"
[profiles.reader]
expected_login = "reader"
credential = "reader"
commit_name = "Example"
commit_email = "example@example.invalid"
signing_fingerprint = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
operations = ["api_read"]
[principals.contributor]
profiles = ["reader"]
[[rules]]
id = "reader"
principal = "contributor"
repo = "github.com/acme/widgets"
profile = "reader"
"#,
    )
    .unwrap();
    let script = fs::read_to_string(stub.tempdir.path().join("gh"))
        .unwrap()
        .replace(
            "case \"$1 $2\" in",
            r#"
case "$1 $2" in
  "api user") echo '{"login":"reader"}'; exit 0 ;;
  "api repos/"*)
    case "$*" in *--include*)
      case "$2" in
        */comments\?*) tag="$2-$COMMENT_VERSION" ;;
        */reviews/*) tag="$2-$REVIEW_VERSION" ;;
        *) tag="$2-$PROVIDER_BASE-$METADATA_VERSION" ;;
      esac
      case "$*" in
        *"If-None-Match: W/\"$tag\""*)
          printf 'HTTP/2 304 Not Modified\r\nETag: "%s"\r\n\r\n' "$tag"
          case "$*" in
            *--jq*) echo 'unexpected end of JSON input' >&2 ;;
            *) echo 'gh: HTTP 304' >&2 ;;
          esac
          exit 1 ;;
      esac
      printf 'HTTP/2 200 OK\r\nETag: W/"%s"\r\n\r\n' "$tag"
    esac ;;
esac
case "$1 $2" in"#,
        );
    stub.gh_stub(&script)
        .env("FORGE_IDENTITY_PRINCIPAL", "contributor")
        .env("FIXTURE_READ_CREDENTIAL", "fixture-read-credential")
}

fn approved() -> Value {
    let mut report = review(HEAD, "pass");
    report["state"] = json!("APPROVED");
    report
}

fn seeded() -> Vec<ReviewStateRecord> {
    let mut owner = handoff(None);
    owner.approval_policy = forge_cli::cli::ApprovalPolicy::FinalApproval;
    records(owner, Some(HEAD))
}

fn log(stub: &StubEnv) -> String {
    fs::read_to_string(stub.tempdir.path().join("calls.log")).unwrap()
}

fn inspect_counts(stub: &StubEnv, expected: Value) -> String {
    let start = log(stub).len();
    let out = inspect_handoff(stub);
    assert_eq!(out.code, 0, "{} {}", out.stdout, out.stderr);
    let calls = log(stub);
    let calls = &calls[start..];
    let counts = &parse_envelope(&out.stdout)["provider_calls"];
    std::assert_eq!(*counts, expected);
    assert_eq!(
        counts["rest"],
        calls
            .lines()
            .filter(|c| c.starts_with("api ") && !c.starts_with("api graphql"))
            .count()
    );
    assert_eq!(
        counts["graphql"],
        calls
            .lines()
            .filter(|c| c.starts_with("api graphql") || c.starts_with("pr view"))
            .count()
    );
    assert_eq!(
        counts["not_modified"],
        calls.matches("If-None-Match:").count()
    );
    let suffix = format!(",\"provider_calls\":{counts}}}\n");
    out.stdout.strip_suffix(&suffix).unwrap().to_owned()
}

#[test]
fn unchanged_inspection_revalidates_each_get_and_keeps_output_bytes() {
    let stub = managed(fixture(HEAD, &seeded(), vec![approved()]));
    let cold = inspect_handoff(&stub);
    assert_eq!(cold.code, 0, "{} {}", cold.stdout, cold.stderr);
    let first = parse_envelope(&cold.stdout);
    assert_eq!(first["data"]["approval"]["state"], "finally-approved");
    let warm = inspect_counts(&stub, json!({"rest":5,"graphql":3,"not_modified":5}));
    let counts = &first["provider_calls"];
    assert_eq!(counts, &json!({"rest":6,"graphql":3,"not_modified":2}));
    assert_eq!(
        cold.stdout,
        format!("{warm},\"provider_calls\":{counts}}}\n")
    );

    let audit = fs::read_to_string(
        stub.tempdir
            .path()
            .join("xdg-state/forge-cli/identity-audit.jsonl"),
    )
    .unwrap();
    let rows: Vec<Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(rows.iter().all(|row| row["operation"] == "api_read"));
    for (outcome, total) in [
        ("authorized", 16),
        ("not_modified", 7),
        ("execution_succeeded", 9),
    ] {
        assert_eq!(
            rows.iter().filter(|r| r["outcome"] == outcome).count(),
            total
        );
    }
    let owner = ownership(&stub);
    assert_eq!(owner.code, 0, "{}", owner.stdout);
    assert_eq!(
        parse_envelope(&owner.stdout)["provider_calls"],
        json!({"rest":1,"graphql":2,"not_modified":1})
    );
    let start = log(&stub).len();
    let checked = check(&stub, HEAD);
    assert_eq!(checked.code, 0, "{}", checked.stdout);
    assert!(!log(&stub)[start..].contains("--include"));
}

#[test]
fn unchanged_inspection_keeps_text_and_exit() {
    let stub = managed(fixture(HEAD, &seeded(), vec![approved()]));
    let inspect = || {
        run_forge_cli(
            &stub,
            &[
                "--provider",
                "github",
                "--repo",
                "acme/widgets",
                "pr",
                "review-handoff",
                "inspect",
                "7",
                "--expected-head",
                HEAD,
            ],
        )
    };
    let cold = inspect();
    let warm = inspect();
    assert_eq!(cold.code, 0, "{} {}", cold.stdout, cold.stderr);
    assert_eq!(warm.code, cold.code);
    assert_eq!(warm.stdout, cold.stdout);
    assert_eq!(warm.stderr, cold.stderr);
    assert_eq!(log(&stub).matches("If-None-Match:").count(), 7);
}

fn reply(id: u64) -> Value {
    let mut item = review(HEAD, "pass");
    item["id"] = json!(format!("REVIEW_{id}"));
    item["databaseId"] = json!(id);
    item["url"] = json!(format!(
        "https://github.com/acme/widgets/pull/7#pullrequestreview-{id}"
    ));
    item["body"] = json!("");
    item
}

#[test]
fn unchanged_long_history_revalidates_native_reviews_and_reply_pages() {
    let stub = managed(fixture(
        HEAD,
        &records(handoff(None), Some(HEAD)),
        (1..=20).map(reply).collect(),
    ));
    let first = inspect_handoff(&stub);
    assert_eq!(first.code, 0, "{}", first.stdout);
    let warm = inspect_counts(&stub, json!({"rest":42,"graphql":3,"not_modified":42}));
    assert_eq!(
        first.stdout,
        format!(
            "{warm},\"provider_calls\":{}}}\n",
            json!({"rest":43,"graphql":3,"not_modified":1})
        )
    );
}

// Keep the private state while changing just one resource in the next provider snapshot.
fn after_approval(next: StubEnv) -> (StubEnv, StubEnv) {
    let first = managed(fixture(HEAD, &seeded(), vec![approved()]));
    let out = inspect_handoff(&first);
    assert_eq!(
        parse_envelope(&out.stdout)["data"]["approval"]["state"],
        "finally-approved"
    );
    let next = managed(next).env(
        "XDG_STATE_HOME",
        first.tempdir.path().join("xdg-state").display().to_string(),
    );
    (first, next)
}

#[test]
fn moved_head_refuses_the_previous_approval() {
    let (_first, next) = after_approval(fixture(OLD, &seeded(), vec![approved()]));
    assert_refusal(&inspect_handoff(&next), 65, "review_state_conflict");
}

#[test]
fn moved_base_invalidates_the_scope() {
    let (_first, next) =
        after_approval(fixture(HEAD, &seeded(), vec![approved()]).env("PROVIDER_BASE", HEAD));
    let out = inspect_handoff(&next);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["base_sha"], HEAD);
    assert_eq!(data["status"], "review-scope-changed");
    assert!(data.get("approval").is_none());
    assert!(log(&next).contains("If-None-Match:"));
}

#[test]
fn incomplete_integrity_metadata_cannot_reuse_the_approval() {
    let stub = fixture(HEAD, &seeded(), vec![approved()]);
    let path = stub.tempdir.path().join("metadata.json");
    let metadata = json!({"head":HEAD,"base":OLD,"author":"","body":"","changed_files":0});
    fs::write(&path, metadata.to_string()).unwrap();
    let (_first, next) = after_approval(
        stub.env("TEST_INTEGRITY_METADATA", path.display().to_string())
            .env("METADATA_VERSION", "changed"),
    );
    assert_refusal(&inspect_handoff(&next), 65, "test_changes_incomplete");
}

#[test]
fn removed_ledger_assignment_is_visible() {
    let (_first, next) = after_approval(fixture(HEAD, &[], vec![approved()]));
    let out = inspect_handoff(&next);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["status"], "unassigned");
    assert!(data.get("approval").is_none());
}

#[test]
fn removed_review_summary_withdraws_the_approval() {
    let (_first, next) = after_approval(fixture(HEAD, &seeded(), vec![]));
    assert_pending(&next);
}

#[test]
fn changed_native_report_is_read_even_when_summary_is_unchanged() {
    let report = approved();
    let native = json!({"id":1,"html_url":report["url"],"state":"APPROVED","commit_id":HEAD,
        "submitted_at":report["submittedAt"],"user":{"login":"review-app[bot]","type":"Bot","node_id":"BOT_REVIEW_APP"},"body":"invalid report"});
    let (_first, next) = after_approval(
        fixture_with_native(HEAD, &seeded(), vec![report], Some(native))
            .env("REVIEW_VERSION", "changed"),
    );
    assert_pending(&next);
    assert!(
        log(&next)
            .lines()
            .any(|line| line.contains("/reviews/1 ") && line.contains("If-None-Match:"))
    );
}

#[test]
fn changed_reply_provenance_invalidates_the_earlier_report() {
    let mut later = reply(2);
    later["submittedAt"] = json!("2026-07-20T12:00:03Z");
    let reviews = vec![approved(), later];
    let first = managed(fixture(HEAD, &seeded(), reviews.clone()));
    let out = inspect_handoff(&first);
    assert_eq!(
        parse_envelope(&out.stdout)["data"]["approval"]["state"],
        "finally-approved"
    );
    let changed = json!([{"pull_request_review_id":2,"commit_id":HEAD}]);
    let next = managed(fixture_with_native_and_comments(
        HEAD,
        &seeded(),
        reviews,
        None,
        Some(changed),
    ))
    .env("COMMENT_VERSION", "changed")
    .env(
        "XDG_STATE_HOME",
        first.tempdir.path().join("xdg-state").display().to_string(),
    );
    assert_pending(&next);
    assert!(
        log(&next)
            .lines()
            .any(|line| line.contains("/comments?") && line.contains("If-None-Match:"))
    );
}
