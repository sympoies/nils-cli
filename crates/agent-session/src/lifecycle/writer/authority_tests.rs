use super::native_tests::{actor, record, write};
use super::*;
use pretty_assertions::assert_eq;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

fn program(dir: &Path, change: &str) -> authority::Host {
    let path = dir.join("answer");
    let body = r#"#!/usr/bin/python3
import fcntl,json,os,sys,time
from pathlib import Path
root=Path(__file__).parent
assert os.getcwd() == "/" and "HOME" not in os.environ
req=json.load(sys.stdin)
assert req["schema_version"]=="agent-session.lifecycle-authority.request.v1"
assert "private-marker" not in json.dumps(req)
for lock in list(root.glob("session-locks/*")) + list(root.glob("coordination/*.lock")) + list(root.glob("lifecycle-operations/*.lock")):
    with open(lock,"r+") as f:
        fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)
calls=root/"calls"
n=int(calls.read_text())+1 if calls.exists() else 1
calls.write_text(str(n))
now=int(time.time())
items=[]
for item in req["items"]:
    rows=[]
    fields=["RouteRevision","Job"] if "Transfer" in item["action"] else ["Work"]
    if item["action"]=="Close":
        rows.append(dict(field="OpenPullRequests",unit="PullRequests",value=0,missing=None,
          source="forge",revision=8,observed_at=now-240))
        fields=["Work","Review","Delivery","Job","Ownership"]
    for field in fields:
        rows.append(dict(field=field if field=="RouteRevision" else dict(Outstanding=field),
          unit="Revision" if field=="RouteRevision" else "Count",value=0,missing=None,
          source="registry",revision=4,observed_at=now))
    answer=dict(request=item,generation=7,observed_at=now,expires_at=now+25,
        source="authority",revision=2,samples=rows,exceptions=[])
    CHANGE
    items.append(answer)
print(json.dumps(dict(schema_version="agent-session.lifecycle-authority.response.v1",items=items)))
"#;
    fs::write(&path, body.replace("CHANGE", change)).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    authority::Host {
        command: path,
        // Only the slow-command case tests a deadline. Let the test runner
        // bound the others so Python startup cannot mask the expected answer.
        timeout: Duration::MAX,
    }
}

#[tokio::test]
async fn managed_requires_fresh_complete_bound_command_and_unmanaged_never_calls_it() {
    const SLOW_COMMAND: &str = "time.sleep(5)";
    for (script, expected) in [
        (
            "answer['request']['target']['created_at']='2026-01-01T00:00:00.124Z'",
            Outcome::EvidenceNeeded,
        ),
        (
            "answer['request']['action']='Close'",
            Outcome::EvidenceNeeded,
        ),
        ("answer['expires_at']=now+1", Outcome::EvidenceNeeded),
        ("answer['observed_at']=now+10", Outcome::EvidenceNeeded),
        ("rows.clear()", Outcome::EvidenceNeeded),
        ("rows[0]['observed_at']-=31", Outcome::EvidenceNeeded),
        ("rows[0]['value']=1", Outcome::Denied),
        ("answer['extra']='private-marker'", Outcome::EvidenceNeeded),
        (
            "answer['exceptions']=[dict(field='Slots',reason_code='override')]",
            Outcome::EvidenceNeeded,
        ),
        ("items.append(answer)", Outcome::EvidenceNeeded),
        ("sys.exit('private-marker')", Outcome::EvidenceNeeded),
        (
            "print('private-marker');sys.exit(0)",
            Outcome::EvidenceNeeded,
        ),
        (SLOW_COMMAND, Outcome::EvidenceNeeded),
    ] {
        let root = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: root.path().into(),
            host: None,
        };
        let mut host = program(root.path(), script);
        if script == SLOW_COMMAND {
            host.timeout = Duration::from_millis(250);
        }
        let writer = Writer::fixture(&context, host);
        let op = |managed| {
            Operation::new(
                actor(),
                "create",
                &record("worker", managed),
                Change::Start {
                    work_id: "task".into(),
                },
            )
            .unwrap()
        };
        let err = writer.inspect(&op(true)).await.err().unwrap();
        assert_eq!(err.outcome, expected, "{script}");
        if script == SLOW_COMMAND {
            assert_eq!(err.code, "authority-timeout");
        }
        assert!(!format!("{err:?}").contains("private-marker"));
        let before = fs::read(root.path().join("calls")).ok();
        writer.inspect(&op(false)).await.unwrap();
        assert_eq!(fs::read(root.path().join("calls")).ok(), before);
    }
}

#[tokio::test]
async fn both_transfer_generations_checked_after_unlocked_authority_query() {
    for script in [
        "if n==2 and item['target']['session_id']=='next': answer['generation']+=1",
        "if n==2: rows[0]['revision']+=1",
        "if n==2: answer['expires_at']=now",
        "if n==2: (root/'sessions/worker/session.json').write_text((root/'replacement').read_text())",
        "assert len(req['items'])==2",
    ] {
        let root = tempfile::tempdir().unwrap();
        let ctx = CliContext {
            state_dir: root.path().into(),
            host: None,
        };
        let mut target = record("worker", true);
        let next = record("next", true);
        write(&ctx, &target);
        write(&ctx, &next);
        let writer = Writer::fixture(&ctx, program(root.path(), script));
        let op = Operation::new(
            actor(),
            "move",
            &target,
            Change::Reparent {
                successor: Target::from_record(&next).unwrap(),
                work_id: "task".into(),
                if_revision: 3,
            },
        )
        .unwrap();
        let checked = writer.inspect(&op).await.unwrap();
        target.lineage.as_mut().unwrap().parent_revision += 1;
        fs::write(
            root.path().join("replacement"),
            serde_json::to_vec(&target).unwrap(),
        )
        .unwrap();
        let mut effects = 0;
        let err = writer
            .execute(&op, checked, |_| {
                effects += 1;
                None
            })
            .await
            .unwrap_err();
        assert_eq!(fs::read_to_string(root.path().join("calls")).unwrap(), "2");
        assert_eq!(effects, usize::from(script.starts_with("assert")));
        let expected = if effects == 1 {
            Outcome::Reconcile
        } else if script.contains("expires_at") {
            Outcome::EvidenceNeeded
        } else {
            Outcome::Changed
        };
        assert_eq!(err.outcome, expected, "{script}");
    }
}

#[test]
fn missing_management_marker_never_defaults_to_unmanaged_in_writer() {
    let mut target = record("worker", false);
    target.extra.remove("lifecycle_managed");
    let error = Operation::new(
        actor(),
        "create",
        &target,
        Change::Start {
            work_id: "work".into(),
        },
    )
    .err()
    .unwrap();
    assert_eq!(error.code, "management-unclassified");
}

#[test]
fn fixed_config_rejects_ambiguous_or_writable_paths_and_out_of_range_deadlines() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("host.json");
    let other = root.path().join("user.json");
    let program = program(root.path(), "pass").command;
    let load = || authority::Host::load(&config, &other, root.path());
    assert!(load().is_err());
    for timeout in [0, 11] {
        fs::write(
            &config,
            serde_json::json!({"command":program,"timeout_seconds":timeout}).to_string(),
        )
        .unwrap();
        assert!(load().is_err());
    }
    fs::write(&config, serde_json::json!({"command":program}).to_string()).unwrap();
    assert_eq!(load().unwrap().timeout, Duration::from_secs(5));
    fs::set_permissions(&program, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(load().is_err());
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    fs::copy(&config, &other).unwrap();
    assert!(load().is_err());
}

#[test]
fn git_facts_count_local_files_and_commits_without_retaining_names() {
    use nils_test_support::git::{commit_file, git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    assert_eq!(evidence::git_counts(repo.path()).unwrap().0, (0, 0));
    commit_file(repo.path(), "tracked", "data", "update");
    fs::write(repo.path().join("private-marker"), "private-marker").unwrap();
    assert_eq!(evidence::git_counts(repo.path()).unwrap().0, (1, 1));
}

#[tokio::test]
async fn managed_close_uses_native_git_and_independent_source_ages() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    let root = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let mut target = record("worker", true);
    target.cwd = repo.path().to_str().unwrap().to_owned();
    write(&context, &target);
    let op = Operation::new(
        actor(),
        "close",
        &target,
        Change::Close {
            orphan_children: false,
        },
    )
    .unwrap();
    let writer = Writer::fixture(&context, program(root.path(), "pass"));
    let checked = writer.inspect(&op).await.unwrap();
    let Inspection::Eligible(ref candidate) = checked else {
        panic!("unexpected replay")
    };
    let decision = &candidate.decisions[0];
    assert_eq!(decision.evidence.len(), 11);
    for field in [Field::Uncommitted, Field::Unpushed] {
        let sample = decision.evidence.iter().find(|e| e.field == field).unwrap();
        assert_eq!(sample.source.as_deref(), Some("git"));
        assert_eq!(sample.value, Some(0));
    }
    fs::write(repo.path().join("private-marker"), "data").unwrap();
    let result = writer
        .execute(&op, checked, |_| panic!("changed repository"))
        .await;
    assert_eq!(result.unwrap_err().outcome, Outcome::Changed);
}

#[tokio::test]
async fn managed_first_step_matches_read_only_batch_evidence_and_versions() {
    use nils_test_support::cmd::{CmdOptions, run_resolved};
    use serde_json::json;
    let root = nils_test_support::tempdir::ScopedTempDir::new();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let writer = Writer::fixture(&ctx, program(root.path(), "pass"));
    let op = Operation::new(
        actor(),
        "request",
        &record("worker", true),
        Change::Start {
            work_id: "task".into(),
        },
    )
    .unwrap();
    let checked = writer.inspect(&op).await.unwrap();
    let Inspection::Eligible(candidate) = checked else {
        panic!("unexpected replay")
    };
    let decision = &candidate.decisions[0];
    let rows:Vec<_>=decision.evidence.iter().map(|e|json!({
        "identity":decision.target,"field":e.field,"unit":e.unit,"value":e.value,
        "missing":e.missing,"observed_at":e.observed_at,"source":e.source,"revision":e.revision
    })).collect();
    let input = json!({"schema_version":"agent-session.lifecycle-decide.v1","items":[{
        "correlation_id":"reserve","input":{"actor":op.actor,"as_of":now(),
            "intent":{"action":op.action().unwrap(),"target":decision.target,"mode":"Manual",
                "request_id":op.request_id,"reason_code":"native"},
            "facts":{"target":decision.target,"action":op.action().unwrap(),"samples":rows},
            "policy":{"revision":1,"max_age_seconds":300}}
    }]});
    let state = root.path().join("preview");
    let options = CmdOptions::new()
        .without_ambient_managed_session_env()
        .with_cwd(root.path())
        .with_env_os("AGENT_SESSION_STATE_DIR".as_ref(), state.as_os_str())
        .with_env_os("PATH".as_ref(), root.path().as_os_str())
        .with_stdin_bytes(&serde_json::to_vec(&input).unwrap());
    let output = run_resolved(
        "agent-session",
        &["lifecycle-decide", "--batch-stdin", "--format", "json"],
        &options,
    );
    assert_eq!(output.code, 0);
    assert!(!state.exists());
    assert_eq!(fs::read_to_string(root.path().join("calls")).unwrap(), "1");
    let actual = output.stdout_json();
    let preview = &actual["data"]["results"][0]["decision"];
    let expected = json!(decision);
    for key in ["outcome", "step", "evidence", "expected_versions", "next"] {
        assert_eq!(preview[key], expected[key], "{key}");
    }
}

#[tokio::test]
async fn renewed_exception_expiry_allows_one_effect() {
    let root = tempfile::tempdir().unwrap();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let host = program(
        root.path(),
        "rows[0]['value']=1; answer['exceptions']=[dict(field=rows[0]['field'],reason_code='approved')]; answer['expires_at']=now+10*n",
    );
    let writer = Writer::fixture(&ctx, host);
    let target = record("worker", true);
    let op = Operation::new(
        actor(),
        "reserve",
        &target,
        Change::Start {
            work_id: "task".into(),
        },
    )
    .unwrap();
    let checked = writer.inspect(&op).await.unwrap();
    let mut effects = 0;
    let result = writer
        .execute(&op, checked, |step| {
            assert_eq!(step, Step::Reserve);
            effects += 1;
            write(&ctx, &target);
            Some(Proof::Reserved(op.target.clone()))
        })
        .await;
    assert_eq!(effects, 1, "{result:?}");
    result.unwrap();
    assert_eq!(fs::read_to_string(root.path().join("calls")).unwrap(), "2");
}

#[tokio::test]
async fn truncated_second_requires_more_than_two_seconds_of_validity() {
    let root = tempfile::tempdir().unwrap();
    let host = program(
        root.path(),
        "answer.update(observed_at=100,expires_at=110); rows[0]['observed_at']=100",
    );
    let op = Operation::new(
        actor(),
        "reserve",
        &record("worker", true),
        Change::Start {
            work_id: "task".into(),
        },
    )
    .unwrap();
    let answers = host
        .query(&op, std::slice::from_ref(&op.target))
        .await
        .unwrap();
    assert_eq!(authority::generations(&answers, 107).unwrap(), vec![7]);
    assert_eq!(
        authority::generations(&answers, 108).err().map(|e| e.code),
        Some("authority-validity")
    );
}

#[test]
fn macos_system_config_uses_physical_directory_and_rejects_other_links() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let physical = root.path().join("private/etc");
    fs::create_dir_all(physical.join("agent-session")).unwrap();
    symlink(&physical, root.path().join("etc")).unwrap();
    let command = program(root.path(), "pass").command;
    let config = physical.join("agent-session/lifecycle-authority.json");
    fs::write(&config, serde_json::json!({"command":command}).to_string()).unwrap();
    let user = root.path().join("user.json");
    let load = |path: &Path| authority::Host::load(path, &user, root.path());
    let system = root
        .path()
        .join(authority::system_path(true).strip_prefix("/").unwrap());
    assert_eq!(
        authority::system_path(false),
        Path::new("/etc/agent-session/lifecycle-authority.json")
    );
    assert!(
        load(&system).is_ok(),
        "fixed system path must work with a linked etc directory"
    );
    assert!(
        load(
            &root
                .path()
                .join("etc/agent-session/lifecycle-authority.json")
        )
        .is_err()
    );
    fs::rename(physical.join("agent-session"), physical.join("other")).unwrap();
    symlink(physical.join("other"), physical.join("agent-session")).unwrap();
    assert!(load(&system).is_err());
}

#[tokio::test]
async fn cutover_absent_generation_has_a_typed_refusal() {
    let root = tempfile::tempdir().unwrap();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let op = Operation::new(
        actor(),
        "reserve",
        &record("worker", true),
        Change::Start {
            work_id: "task".into(),
        },
    )
    .unwrap();
    for (script, reason) in [
        (
            "answer.update(generation=None,expires_at=None,missing='Absent')",
            "authority-generation-missing",
        ),
        (
            "answer.update(generation=None,missing='Offline')",
            "authority-generation-missing",
        ),
        ("answer.update(generation=None)", "authority-schema"),
        ("answer.update(missing='Unknown')", "authority-schema"),
        (
            "answer.pop('generation'); answer.update(missing='Invalid')",
            "authority-schema",
        ),
    ] {
        let writer = Writer::fixture(&ctx, program(root.path(), script));
        let refusal = writer.inspect(&op).await.err().expect("must refuse");
        assert_eq!(refusal.outcome, Outcome::EvidenceNeeded);
        assert_eq!(refusal.code, reason, "{script}");
    }
}

#[tokio::test]
async fn cutover_work_reference_is_distinct_from_the_request_key() {
    let root = tempfile::tempdir().unwrap();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let make = |key: &str| {
        Operation::new(
            actor(),
            key,
            &record("worker", true),
            Change::Start {
                work_id: "github:owner/repo#17".into(),
            },
        )
    };
    let operation = make("reserve:17");
    assert!(operation.is_ok());
    let writer = Writer::fixture(
        &ctx,
        program(
            root.path(),
            "assert item['action']=={'Start':{'work_id':'github:owner/repo#17'}} and item['request_id']=='reserve:17'",
        ),
    );
    writer.inspect(&operation.unwrap()).await.unwrap();
    for invalid in [
        "github:owner/repo#17",
        "bad#key",
        "bad/key",
        "",
        &"x".repeat(129),
    ] {
        assert!(make(invalid).is_err());
    }
}

#[tokio::test]
async fn cutover_delete_transports_send_the_same_operation_key_to_the_authority() {
    use crate::cli::{Cli, Command, DeleteRequest};
    use clap::Parser;
    let root = tempfile::tempdir().unwrap();
    let host = program(
        root.path(),
        "assert item['request_id']=='close:1.A_b-C' and item['action']=='Close'",
    );
    let parsed = Cli::try_parse_from([
        "agent-session",
        "delete",
        "worker",
        "--request-id",
        "close:1.A_b-C",
    ])
    .unwrap();
    let Command::Delete(args) = parsed.command else {
        panic!("expected delete")
    };
    let http = DeleteRequest::from_body(br#"{"request_id":"close:1.A_b-C"}"#).unwrap();
    // Only this fixture connects the two transport inputs to the trusted command.
    for request in [args.request, http] {
        let op = Operation::new(
            actor(),
            request.key().unwrap().unwrap(),
            &record("worker", true),
            Change::Close {
                orphan_children: false,
            },
        )
        .unwrap();
        host.query(&op, std::slice::from_ref(&op.target))
            .await
            .unwrap();
    }
    assert_eq!(fs::read_to_string(root.path().join("calls")).unwrap(), "2");
}
