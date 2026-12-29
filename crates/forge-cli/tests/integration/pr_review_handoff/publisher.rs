use super::{
    HEAD, ReviewStateRecord, StubEnv, Value, fixture, fs, handoff, inspect_handoff, json,
    parse_envelope, records, review_state, run_forge_cli,
};
use pretty_assertions::assert_eq;

const ACTOR: u64 = 101;
const APP: u64 = 201;
const FIRST_COMMENT: u64 = 3_000_000_001;
const REPOSITORY: &str = "REPO_EXAMPLE";
const OWNER: &str = "ORG_EXAMPLE";

fn install_policy(stub: &StubEnv, require: bool) {
    let dir = stub.tempdir.path().join("xdg-config/forge-cli");
    fs::create_dir_all(&dir).unwrap();
    let identity = fs::read_to_string(dir.join("identity.toml")).unwrap_or_else(|_| {
        let policy = include_str!("../../../../nils-common/tests/fixtures/identity/policy.toml");
        format!("activation = \"asserted-only\"\n{policy}")
    });
    fs::write(
        dir.join("identity.toml"),
        format!(
            "{identity}
[review_handoff_publishers.\"github.com/acme/widgets\"]
repository_id = \"{REPOSITORY}\"
require = {require}

[[review_handoff_publishers.\"github.com/acme/widgets\".allow]]
actor_id = {ACTOR}
app_id = {APP}
"
        ),
    )
    .unwrap();
}

fn publisher_fixture(
    seeded: &[ReviewStateRecord],
    repository_id: &str,
    mut rest_ids: impl FnMut(usize, &mut Value),
) -> StubEnv {
    let stub = fixture(HEAD, seeded, vec![super::review(HEAD, "pass")]);
    let mut rest = Vec::new();
    let comments: Vec<_> = seeded
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let id = FIRST_COMMENT + index as u64;
            let time = format!("2026-07-20T12:00:0{index}Z");
            let marker = review_state::render_state_comment_body(record, None).unwrap();
            let body = format!("example sentinel\n{marker}");
            let mut row = json!({
                "id": id,
                "user": {"id": ACTOR, "login": "review-app[bot]", "type": "Bot"},
                "performed_via_github_app": {"id": APP},
                "created_at": time,
                "updated_at": time,
                "body": body
            });
            rest_ids(index, &mut row);
            rest.push(row);
            json!({
                "fullDatabaseId": id.to_string(),
                "author": {"login": "review-app[bot]"},
                "authorAssociation": "OWNER",
                "body": body,
                "createdAt": time,
                "lastEditedAt": null
            })
        })
        .collect();
    let response = json!({"data": {
        "viewer": {"login": "example-reader"},
        "repository": {"id": repository_id, "owner": {"id": OWNER}, "pullRequest": {"comments": {
            "totalCount": comments.len(), "nodes": comments,
            "pageInfo": {"hasNextPage": false, "endCursor": null}
        }}}
    }});
    let root = stub.tempdir.path();
    fs::write(root.join("publisher-ledger.json"), response.to_string()).unwrap();
    fs::write(root.join("publisher-rest.json"), json!(rest).to_string()).unwrap();
    fs::rename(root.join("gh"), root.join("gh-inner")).unwrap();
    stub.gh_stub(
        r#"#!/bin/sh
root=${0%/*}
case "$*" in
  "api graphql "*'comments(first:'*) exec cat "$root/publisher-ledger.json" ;;
  'api repos/acme/widgets/issues/7/comments?per_page=100&page=1') exec cat "$root/publisher-rest.json" ;;
esac
exec "$root/gh-inner" "$@"
"#,
    )
}

#[test]
fn unassociated_records_need_the_exact_repository_actor_and_app() {
    let seeded = records(handoff(None), None);
    for association in ["NONE", "CONTRIBUTOR"] {
        for case in [
            "allowed",
            "no-policy",
            "actor",
            "app",
            "login-only",
            "repository",
            "edited",
        ] {
            let repo = if case == "repository" {
                "OTHER"
            } else {
                REPOSITORY
            };
            let stub = publisher_fixture(&seeded, repo, |_, row| match case {
                "actor" => row["user"]["id"] = json!(ACTOR + 1),
                "app" => row["performed_via_github_app"]["id"] = json!(APP + 1),
                "login-only" => row["performed_via_github_app"] = Value::Null,
                "edited" => row["updated_at"] = json!("2026-07-21T00:00:00Z"),
                _ => {}
            });
            let path = stub.tempdir.path().join("publisher-ledger.json");
            let ledger = fs::read_to_string(&path).unwrap();
            fs::write(
                path,
                ledger.replace("\"OWNER\"", &format!("\"{association}\"")),
            )
            .unwrap();
            if case != "no-policy" {
                install_policy(&stub, false);
            }
            let out = inspect_handoff(&stub);
            if case == "allowed" {
                assert_eq!(out.code, 0, "{association} {case}");
                let data = &parse_envelope(&out.stdout)["data"];
                assert_eq!(data["state_tip_digest"], seeded[0].record_digest);
                assert_eq!(
                    data["publisher_provenance"]["records"][0]["publisher"],
                    "available"
                );
                let merge = run_forge_cli(
                    &stub,
                    &[
                        "--provider",
                        "github",
                        "--repo",
                        "acme/widgets",
                        "--format",
                        "json",
                        "--dry-run",
                        "pr",
                        "merge",
                        "7",
                    ],
                );
                super::assert_refusal(&merge, 65, "awaiting_designated_review");
            } else {
                assert_unavailable_output(out);
            }
        }
    }
}

#[test]
fn missing_rest_evidence_cannot_hide_a_potential_app_assignment() {
    let seeded = records(handoff(None), None);
    let stub = publisher_fixture(&seeded, REPOSITORY, |_, _| {});
    install_policy(&stub, false);
    let root = stub.tempdir.path();
    let path = root.join("publisher-ledger.json");
    let ledger = fs::read_to_string(&path).unwrap();
    fs::write(path, ledger.replace("\"OWNER\"", "\"NONE\"")).unwrap();
    fs::write(root.join("publisher-rest.json"), "[]").unwrap();
    assert_unavailable(&stub);
}

#[test]
fn inspect_reports_allowed_publisher_evidence_for_a_different_reader() {
    let seeded = records(handoff(Some("reviewer-closed")), Some(HEAD));
    let stub = publisher_fixture(&seeded, REPOSITORY, |_, _| {});
    install_policy(&stub, true);
    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 0);
    assert!(!out.stdout.contains("example sentinel"));
    let envelope = parse_envelope(&out.stdout);
    let data = &envelope["data"];
    assert_eq!(data["status"], "returned-to-coordinator");
    assert_eq!(data["head_sha"], HEAD);
    assert_eq!(data["handoff"]["assignment_generation"], 2);
    assert_eq!(
        data["state_tip_digest"],
        seeded.last().unwrap().record_digest
    );
    let provenance = &data["publisher_provenance"];
    assert_eq!(
        provenance["schema_version"],
        "forge-cli.review-handoff-publisher.v1"
    );
    assert_eq!(provenance["repository"], "github.com/acme/widgets");
    assert_eq!(provenance["repository_id"], REPOSITORY);
    let evidence = provenance["records"].as_array().unwrap();
    assert_eq!(evidence.len(), seeded.len());
    for (index, (row, record)) in evidence.iter().zip(&seeded).enumerate() {
        assert_eq!(row["record_digest"], record.record_digest);
        assert_eq!(row["comment_id"], FIRST_COMMENT + index as u64);
        assert_eq!(row["publisher"], "available");
        assert_eq!(row["actor_id"], ACTOR);
        assert_eq!(row["actor_type"], "Bot");
        assert_eq!(row["app_id"], APP);
        assert_eq!(row["installation_status"], "unavailable");
        assert_eq!(row["installation_id"], Value::Null);
        assert_eq!(
            row["installation_basis"]["kind"],
            "app_id_and_repository_owner"
        );
        assert_eq!(row["installation_basis"]["repository_owner_id"], OWNER);
        assert_eq!(row["installation_basis"]["app_id"], APP);
    }
}

#[test]
fn inspect_preserves_assignment_but_reports_unavailable_publisher_by_default() {
    let seeded = records(handoff(None), None);
    let stub = publisher_fixture(&seeded, REPOSITORY, |_, row| {
        row["performed_via_github_app"] = Value::Null;
    });
    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 0);
    let envelope = parse_envelope(&out.stdout);
    let data = &envelope["data"];
    assert_eq!(data["status"], "awaiting-designated-review");
    assert_eq!(data["handoff"]["assignment_generation"], 1);
    assert_eq!(
        data["publisher_provenance"]["records"][0]["publisher"],
        "unavailable"
    );
    assert!(!out.stdout.contains("example sentinel"));
}

#[test]
fn inspect_refuses_handoff_missing_immutable_publisher_identity() {
    let seeded = records(handoff(None), None);
    let stub = fixture(HEAD, &seeded, vec![]);
    install_policy(&stub, true);
    assert_unavailable(&stub);
}

#[test]
fn inspect_refuses_handoff_with_same_login_and_different_actor_id() {
    let seeded = records(handoff(Some("reviewer-closed")), None);
    let stub = publisher_fixture(&seeded, REPOSITORY, |index, row| {
        if index == 0 {
            row["user"]["id"] = json!(ACTOR + 1);
        }
    });
    install_policy(&stub, true);
    assert_unavailable(&stub);

    let loop_state = run_forge_cli(
        &stub,
        &[
            "--provider",
            "github",
            "--repo",
            "acme/widgets",
            "--format",
            "json",
            "pr",
            "review-loop",
            "inspect",
            "7",
        ],
    );
    assert_unavailable_output(loop_state);
}

#[test]
fn inspect_refuses_a_binding_for_a_different_repository_or_app() {
    let seeded = records(handoff(None), None);
    let wrong_repo = publisher_fixture(&seeded, "REPO_OTHER_EXAMPLE", |_, _| {});
    install_policy(&wrong_repo, true);
    assert_unavailable(&wrong_repo);

    let wrong_app = publisher_fixture(&seeded, REPOSITORY, |_, row| {
        row["performed_via_github_app"]["id"] = json!(APP + 1);
    });
    install_policy(&wrong_app, true);
    assert_unavailable(&wrong_app);
}

fn assert_unavailable(stub: &StubEnv) {
    assert_unavailable_output(inspect_handoff(stub));
}

fn assert_unavailable_output(out: super::super::support::CmdOutput) {
    assert_eq!(out.code, 69, "unverified publisher must fail closed");
    let envelope = parse_envelope(&out.stdout);
    assert_eq!(envelope["error"]["code"], "review_publisher_unavailable");
    assert!(envelope["data"].is_null());
    assert!(!out.stdout.contains("example sentinel"));
}

#[test]
fn read_only_app_and_user_see_the_same_reviewed_generation() {
    let seeded = records(handoff(None), Some(HEAD));
    let stub = publisher_fixture(&seeded, REPOSITORY, |_, row| {
        row["user"]["login"] = json!("example-publisher");
        row["user"]["type"] = json!("User");
    });
    let path = stub.tempdir.path().join("publisher-ledger.json");
    let mut ledger: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for node in ledger["data"]["repository"]["pullRequest"]["comments"]["nodes"]
        .as_array_mut()
        .unwrap()
    {
        node["author"]["login"] = json!("example-publisher");
        node["authorAssociation"] = json!("NONE");
    }
    ledger["data"]["viewer"]["login"] = json!("example-publisher");
    fs::write(&path, ledger.to_string()).unwrap();
    let user = inspect_handoff(&stub);
    assert_eq!(user.code, 0, "{}", user.stdout);
    let user = &parse_envelope(&user.stdout)["data"];
    assert_eq!(user["status"], "reviewed");
    assert_eq!(user["handoff"]["assignment_generation"], 1);

    ledger["data"]["viewer"]["login"] = json!("review-app[bot]");
    fs::write(path, ledger.to_string()).unwrap();
    let stub = super::app_assignment::with_app(stub);
    assert_unavailable(&stub);
    install_policy(&stub, true);
    let app = inspect_handoff(&stub);
    assert_eq!(app.code, 0, "{}", app.stdout);
    let app = &parse_envelope(&app.stdout)["data"];
    for field in ["status", "handoff", "head_sha", "state_tip_digest"] {
        assert_eq!(app[field], user[field], "{field}");
    }
    let root = stub.tempdir.path();
    assert!(
        fs::read_to_string(root.join("exchanges"))
            .unwrap()
            .lines()
            .all(|scope| scope == "read")
    );
    assert!(!root.join("reader-calls").exists());
}

#[test]
fn app_distinguishes_empty_comments_from_a_filtered_ledger() {
    let stub = super::app_assignment::with_app(publisher_fixture(&[], REPOSITORY, |_, _| {}));
    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 0, "{}", out.stdout);
    let data = &parse_envelope(&out.stdout)["data"];
    assert_eq!(data["status"], "unassigned");
    assert_eq!(data["handoff"], Value::Null);

    let path = stub.tempdir.path().join("publisher-ledger.json");
    let mut ledger: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    ledger["data"]["repository"]["pullRequest"]["comments"]["totalCount"] = json!(1);
    fs::write(path, ledger.to_string()).unwrap();
    let out = inspect_handoff(&stub);
    assert_eq!(out.code, 69);
    assert_eq!(
        parse_envelope(&out.stdout)["error"]["code"],
        "review_ledger_unavailable"
    );
}
