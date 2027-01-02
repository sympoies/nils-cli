#[path = "cutover/handover.rs"]
mod handover;
#[path = "cutover/parent_presence.rs"]
mod parent_presence;

use super::*;
use pretty_assertions::assert_eq;

const CREATED: &str = "2000-01-01T00:00:00Z";

fn participant(root: &Path, id: &str, managed: Option<bool>) {
    seed_session_with_runtime(root, id, "codex", &format!("hs-codex-{id}"));
    let path = root.join("sessions").join(id).join("session.json");
    let mut value = session_record_json(root, id);
    value["lineage"] = json!({
        "schema_version": "agent-session.session-lineage.v2", "machine":MACHINE,
        "parent":null, "opener":null, "parent_revision":0,
        "starter":{"kind":"operator","via":"cli"}
    });
    value["tmux_runtime_never_launched"] = value["runtime"]["launch_id"].clone();
    if let Some(managed) = managed {
        value["lifecycle_managed"] = json!(managed);
    }
    fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn change(id: &str, revision: u64, parent: Option<&str>, key: &str) -> Value {
    json!({
        "request_id": key, "expected_created_at": CREATED,
        "expected_session_incarnation":format!("launch-{id}"),
        "expected_runtime_generation":1, "if_revision":revision,
        "parent":parent.map(|id|json!({"machine":MACHINE,"session_id":id,"session_created_at":CREATED}))
    })
}

fn policy(root: &Path, enabled: bool, default: bool) {
    let policy = json!({
        "enabled":enabled, "managed_by_default":default,
        "operator":{"machine":MACHINE,"session_id":"operator","created_at":1,"incarnation":"principal"}
    });
    fs::write(
        root.join("lifecycle-policy.json"),
        serde_json::to_vec(&policy).unwrap(),
    )
    .unwrap();
}

fn delete(id: &str, key: &str) -> Request<Body> {
    Request::builder()
        .method("DELETE")
        .uri(format!("/sessions/{id}"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .body(Body::from(json!({"request_id":key}).to_string()))
        .unwrap()
}

#[tokio::test]
async fn cutover_parent_route_requires_auth_and_exact_native_fences() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    participant(dir, "worker", Some(false));
    participant(dir, "next", Some(false));
    let st = state(dir, Some(TOKEN), dir.join("no-tmux"));
    let uri = "/sessions/worker/lineage/parent/v1";
    let original = session_record_json(dir, "worker");
    let valid = change("worker", 0, Some("next"), "move");
    let (status, _) = call(router(st.clone()), post_json(uri, None, valid.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for name in [
        "request_id",
        "parent",
        "expected_created_at",
        "expected_session_incarnation",
        "expected_runtime_generation",
        "if_revision",
    ] {
        let mut body = valid.clone();
        body.as_object_mut().unwrap().remove(name);
        let (status, _) = call(router(st.clone()), post_json(uri, Some(TOKEN), body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");
    }
    for (field, value) in [
        ("expected_created_at", json!("1999-01-01T00:00:00Z")),
        ("expected_session_incarnation", json!("replaced")),
        ("expected_runtime_generation", json!(2)),
        ("if_revision", json!(1)),
    ] {
        let mut body = valid.clone();
        body[field] = value;
        let (status, _) = call(router(st.clone()), post_json(uri, Some(TOKEN), body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{field}");
    }
    assert_eq!(session_record_json(dir, "worker"), original);
    let (status, result) = call(router(st.clone()), post_json(uri, Some(TOKEN), valid)).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["data"]["lineage"]["parent_revision"], 1);
    assert_eq!(result["data"]["lineage"]["parent"]["session_id"], "next");
    let (status, result) = call(
        router(st),
        post_json(uri, Some(TOKEN), change("worker", 1, None, "clear")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["data"]["lineage"]["parent_revision"], 2);
    assert!(result["data"]["lineage"]["parent"].is_null());
}

#[tokio::test]
async fn cutover_offline_rollback_keeps_records_and_restores_operations() {
    for marker in [Some(true), None] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let log = dir.join("tmux.log");
        let tmux = logging_tmux(dir, &log);
        let mut st = state(dir, Some(TOKEN), tmux);
        let launcher = fake_agent(dir, "claude-test");
        Arc::get_mut(&mut st).unwrap().launch_profiles=AgentLaunchProfiles::from_json(&json!([{
            "id":"test", "agent":"claude","label":"Claude","agent_bin":launcher,"readiness_args":["--check"]
        }]).to_string()).unwrap();
        participant(dir, "worker", marker);
        let saved = session_record_json(dir, "worker");
        let create = || {
            post_json(
                "/sessions",
                Some(TOKEN),
                json!({
                    "agent":"claude","agent_profile":"test","id":"new","cwd":dir,"work_id":"resident:primary:ops","request_id":"01976f8a-5581-7a46-937d-000000000000"
                }),
            )
        };
        let parent = || {
            post_json(
                "/sessions/worker/lineage/parent/v1",
                Some(TOKEN),
                change("worker", 0, None, "clear"),
            )
        };
        let absent = executable(
            &dir.join("absent"),
            "#!/bin/sh\necho 'no server running on fixture socket' >&2\nexit 1\n",
        );
        let stopped = state(dir, Some(TOKEN), absent);
        let _probe = crate::tmux_probe_fixture::install(
            &stopped.tmux_bin,
            crate::tmux_probe_fixture::Probe::Stopped,
        );
        policy(dir, true, true);
        for (service, request) in [
            (st.clone(), create()),
            (st.clone(), parent()),
            (stopped.clone(), delete("worker", "close")),
        ] {
            let (status, body) = call(router(service), request).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
            assert!(body.to_string().contains("EvidenceNeeded"));
        }
        assert!(!dir.join("sessions/new").exists());
        policy(dir, false, true);
        assert_eq!(session_record_json(dir, "worker"), saved);
        for (service, request) in [
            (st.clone(), create()),
            (st, parent()),
            (stopped, delete("worker", "close")),
        ] {
            let (status, body) = call(router(service), request).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        assert_eq!(session_record_json(dir, "new")["lifecycle_managed"], true);
        assert!(!dir.join("sessions/worker").exists());
    }
}

fn authority(dir: &Path, inject: &str) {
    let script = r#"#!/usr/bin/python3
import json, sys, time, fcntl
from pathlib import Path
root=Path(__file__).parent
request=json.load(sys.stdin)
assert 'private-marker' not in json.dumps(request)
for pattern in ('session-locks/*', 'coordination/*.lock', 'sessions/*/*.lock'):
    for lock in root.glob(pattern):
        with lock.open('r+') as f:
            fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)
log=root/'requests'
with log.open('a') as handle:
    print(json.dumps(request),file=handle)
n=len(log.read_text().splitlines())
items=[]
for item in request['items']:
    assert item['actor']['session_id']=='operator'
    now=int(time.time())
    close=item['action']=='Close'
    transfer=item['action']=='ClearParent' or 'Transfer' in item['action']
    rows=[]
    def sample(field,unit):
        rows.append(dict(field=field,unit=unit,value=0,missing=None,source="registry",revision=1,observed_at=now))
    if close: sample('OpenPullRequests','PullRequests')
    if transfer: sample('RouteRevision','Revision')
    for duty in (['Work','Job','Review','Delivery','Ownership'] if close else ['Job'] if transfer else ['Work']):
        sample(dict(Outstanding=duty),'Count')
    answer=dict(request=item,generation=1,observed_at=now,expires_at=now+29,source='authority',revision=1,samples=rows,exceptions=[])
    INJECT
    items.append(answer)
json.dump(dict(schema_version='agent-session.lifecycle-authority.response.v1',items=items),sys.stdout)
"#;
    let command = executable(&dir.join("authority"), &script.replace("INJECT", inject));
    fs::write(
        dir.join("lifecycle-authority.json"),
        json!({"command":command}).to_string(),
    )
    .unwrap();
}

fn cli(dir: &Path, args: &[&str]) -> i32 {
    let mut argv = vec!["agent-session", "--state-dir", dir.to_str().unwrap()];
    argv.extend_from_slice(args);
    crate::run_with_args(argv)
}

#[test]
fn cutover_claude_settings_refusal_leaves_no_start_attempt() {
    use clap::Parser;

    let lock = GlobalStateLock::new();
    let _unset = EnvGuard::remove(&lock, "AGENT_SESSION_ID");
    let (tmp, _runtime) = account_switch::short_runtime_tempdir(&lock);
    let dir = tmp.path();
    let broker = claude_broker_fixture(&lock, dir);
    let log = dir.join("tmux.log");
    let tmux = startup_fixtures::live_resume_tmux(dir, &log);
    let context = &CliContext {
        state_dir: dir.to_owned(),
        host: None,
    };
    let conversation = "00000000-0000-4000-8000-000000000007";
    seed_bound_claude_session(dir, "source", dir, "alpha");
    let mut source = load_session_record(context, "source").unwrap();
    let provider = source.provider_resume.as_mut().unwrap();
    provider.session_id = conversation.into();
    provider.resume_args = vec!["--resume".into(), conversation.into()];
    let config = broker.config_dir("alpha");
    crate::claude_account::bind_prepared_initial(&mut source, "alpha", "explicit", &config)
        .unwrap();
    crate::claude_account::queue_next(&mut source, "beta").unwrap();
    let guard = crate::acquire_session_record_lock(context, "source").unwrap();
    crate::write_session_record(context, &source).unwrap();
    drop(guard);
    write_claude_session_transcript(&config, "project", conversation, dir);
    let before = session_record_json(dir, "source");
    fs::write(dir.join("rules.json"), "{}").unwrap();
    policy(dir, true, true);
    authority(dir, "pass");

    for resume in [true, false] {
        let mut argv = vec![
            "agent-session",
            "start",
            "--agent",
            "claude",
            "--id",
            "worker",
            "--work-id",
            "resident:primary:ops",
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--agent-arg=--settings=rules.json",
        ];
        if resume {
            argv.extend(["--resume", conversation, "--account", "alpha"]);
        } else {
            argv.extend(["--cwd", dir.to_str().unwrap()]);
        }
        let crate::cli::Command::Start(mut args) = crate::cli::Cli::parse_from(argv).command else {
            unreachable!()
        };
        args.initial_lineage = Some(create_body_lineage(MACHINE, None, None, None).unwrap());
        let error =
            crate::start_session(context, *args, crate::StartFailureDisposition::ReturnError)
                .unwrap_err();
        assert_eq!(error.code(), "invalid-claude-settings");
        assert_eq!(session_record_json(dir, "source"), before);
        assert!(!broker.calls().contains("materialize"));
        assert!(!fs::read_to_string(&log).unwrap().contains("new-session"));
        assert!(!dir.join("sessions/worker").exists());
        let operations = dir.join("lifecycle-operations");
        assert!(!operations.exists() || fs::read_dir(operations).unwrap().next().is_none());
    }
}

#[tokio::test]
async fn cutover_managed_opt_in_and_start_replay_across_daemon_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    policy(dir, true, false);
    authority(
        dir,
        "assert item['request_id']=='01976f8a-5581-7a46-937d-000000000002' and item['target']['session_id']=='worker'",
    );
    let log = dir.join("tmux.log");
    let tmux = logging_tmux(dir, &log);
    let launcher = fake_agent(dir, "claude-test");
    let service = || {
        let mut st = state(dir, Some(TOKEN), tmux.clone());
        Arc::get_mut(&mut st).unwrap().launch_profiles=AgentLaunchProfiles::from_json(&json!([{
            "id":"test","label":"Claude","agent":"claude","agent_bin":launcher,"readiness_args":["--check"]
        }]).to_string()).unwrap();
        router(st)
    };
    let mut body = json!({"agent":"claude","agent_profile":"test","cwd":dir,"id":"plain","request_id":"01976f8a-5581-7a46-937d-000000000001"});
    let (status, result) = call(service(), post_json("/sessions", Some(TOKEN), body.clone())).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        session_record_json(dir, "plain")["lifecycle_managed"],
        false
    );
    assert!(!dir.join("requests").exists());
    body["id"] = json!("worker");
    let operation = "01976f8a-5581-7a46-937d-000000000002";
    body["request_id"] = json!(operation);
    body["lifecycle_managed"] = json!(true);
    body["prompt"] = json!("private-marker");
    body["work"] = json!({"issues":[{"provider":"github","repository":"owner/repo","number":17}]});
    for _ in 0..2 {
        let (status, result) =
            call(service(), post_json("/sessions", Some(TOKEN), body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(
            session_record_json(dir, "worker")["lifecycle_managed"],
            true
        );
    }
    let requests = fs::read_to_string(dir.join("requests")).unwrap();
    assert!(requests.contains("github:owner/repo#17"));
    for entry in fs::read_dir(dir.join("lifecycle-operations")).unwrap() {
        let data = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!data.contains("private-marker"));
    }
    body["prompt"] = json!("private-marker-changed");
    let (status, error) = call(service(), post_json("/sessions", Some(TOKEN), body.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!error.to_string().contains("private-marker"));
    body["prompt"] = json!("private-marker");
    assert_eq!(
        fs::read_to_string(log)
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("new-session "))
            .count(),
        2
    );
    body["id"] = json!("other");
    assert_eq!(
        call(service(), post_json("/sessions", Some(TOKEN), body))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(!dir.join("sessions/other").exists());
}

#[tokio::test]
async fn cutover_parent_reply_loss_and_failed_session_authentication() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    participant(dir, "worker", Some(true));
    participant(dir, "next", Some(false));
    policy(dir, true, false);
    authority(
        dir,
        "assert len(request['items'])==1 and item['request_id']=='move'",
    );
    let uri = "/sessions/worker/lineage/parent/v1";
    let service = || router(state(dir, Some(TOKEN), dir.join("no-tmux")));
    let request = || post_json(uri, Some(TOKEN), change("worker", 0, Some("next"), "move"));
    let (status, body) = call(service(), request()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let before = fs::read(dir.join("requests")).unwrap();
    let mut child = session_record_json(dir, "worker");
    child["work"] = json!({"issues":[{"provider":"github","repository":"owner/repo","number":24}]});
    fs::write(dir.join("sessions/worker/session.json"), child.to_string()).unwrap();
    assert!(String::from_utf8_lossy(&before).contains("\"work_id\": \"worker\""));
    let dir2 = dir.to_owned();
    tokio::task::spawn_blocking(move || {
        let lock = GlobalStateLock::new();
        let _unset = EnvGuard::remove(&lock, "AGENT_SESSION_ID");
        assert_eq!(
            cli(
                &dir2,
                &[
                    "lineage",
                    "set-parent",
                    "worker",
                    "--parent",
                    "next",
                    "--if-revision",
                    "0",
                    "--request-id",
                    "move"
                ]
            ),
            0
        );
        let _session = EnvGuard::set(&lock, "AGENT_SESSION_ID", "next");
        let _no_token = EnvGuard::remove(&lock, "AGENT_SESSION_CAPABILITY_FILE");
        assert_ne!(
            cli(
                &dir2,
                &[
                    "lineage",
                    "set-parent",
                    "worker",
                    "--clear",
                    "--if-revision",
                    "1",
                    "--request-id",
                    "forged"
                ]
            ),
            0
        );
    })
    .await
    .unwrap();
    assert_eq!(call(service(), request()).await.0, StatusCode::OK);
    assert_eq!(fs::read(dir.join("requests")).unwrap(), before);
    assert_eq!(
        session_record_json(dir, "worker")["lineage"]["parent_revision"],
        1
    );
}

fn stopped_worker(dir: &Path, repo: &Path) -> Arc<ServeState> {
    participant(dir, "worker", Some(true));
    policy(dir, true, false);
    let path = dir.join("sessions/worker");
    let mut worker = session_record_json(dir, "worker");
    worker["cwd"] = json!(repo);
    fs::write(path.join("session.json"), worker.to_string()).unwrap();
    fs::write(path.join("activity.json"),json!({
        "schema_version":"agent-session.activity.v1","runtime_id":"launch-worker","runtime_generation":1,
        "seen_event_count":0,"state":{"schema_version":"agent-session.turn-state.v1",
        "phase":"waiting","phase_changed_at":CREATED,"revision":2,
        "source":{"kind":"provider_hook","confidence":"authoritative"}}
    }).to_string()).unwrap();
    state_fixture::state_with_absent_tmux(dir, &dir.join("tmux.log"))
}

#[tokio::test]
async fn cutover_delete_rechecks_child_and_turn_during_authority_io() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    for inject in [
        "if n==2: (root/'incoming').rename(root/'sessions/child')",
        "if n==2: (root/'busy').replace(root/'sessions/worker/activity.json')",
        "if n==2: (root/'mail').replace(root/'coordination/registry.json')",
        "if n==2: (root/'replacement').replace(root/'sessions/worker/session.json')",
        "if n==2: answer['generation']+=1",
        "if n==2: answer['expires_at']=now",
        "if n==2: answer['request']['target']['incarnation']='other'",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let st = stopped_worker(dir, repo.path());
        participant(dir, "child", Some(false));
        let mut child = session_record_json(dir, "child");
        child["lineage"]["parent"] = change("child", 0, Some("worker"), "new")["parent"].clone();
        fs::rename(dir.join("sessions/child"), dir.join("incoming")).unwrap();
        fs::write(dir.join("incoming/session.json"), child.to_string()).unwrap();
        let activity = dir.join("sessions/worker/activity.json");
        fs::write(
            dir.join("busy"),
            fs::read_to_string(activity)
                .unwrap()
                .replace("waiting", "working"),
        )
        .unwrap();
        crate::write_private_file(&dir.join("mail"), &serde_json::to_vec(&json!({
            "schema_version":"agent-session.coordination-registry.v1","messages":[{
            "schema_version":"agent-session.message.v1","message_id":"inbound",
            "sender_session_id":"sender","sender_incarnation":"sender-run",
            "recipient_session_id":"worker","recipient_incarnation":"launch-worker",
            "state":"unread","revision":1,"reply_depth":0,"created_at":CREATED,
            "created_at_epoch":1,"expires_at":"2035-01-01T00:00:00Z","expires_at_epoch":2051222400,
            "body_bytes":14,"body":"private-marker"}]
        })).unwrap()).unwrap();
        authority(dir, inject);
        let mut before = session_record_json(dir, "worker");
        if inject.contains("replacement") {
            before["runtime"]["generation"] = json!(2);
            before["runtime"]["launch_id"] = json!("replacement");
            fs::write(dir.join("replacement"), before.to_string()).unwrap();
        }
        let (status, body) = call(router(st), delete("worker", "close")).await;
        let missing = inject.contains("expires_at") || inject.contains("incarnation");
        assert_eq!(
            status,
            if missing {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::CONFLICT
            },
            "{inject} {body}"
        );
        assert!(
            body.to_string()
                .contains(if missing { "EvidenceNeeded" } else { "Changed" }),
            "{body}"
        );
        assert_eq!(session_record_json(dir, "worker"), before);
        assert!(!body.to_string().contains("private-marker"));
        assert!(!dir.join("tmux.log").exists());
        assert_eq!(
            fs::read_to_string(dir.join("requests"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn cutover_delete_retry_cannot_remove_a_reused_id() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let st = stopped_worker(dir, repo.path());
    let tmux = st.tmux_bin.clone();
    let _probe =
        crate::tmux_probe_fixture::install(&tmux, crate::tmux_probe_fixture::Probe::Stopped);
    authority(
        dir,
        "assert item['request_id']=='close:1' and item['action']=='Close'",
    );
    let (status, body) = call(router(st), delete("worker", "close:1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!dir.join("sessions/worker").exists());
    let before = fs::read(dir.join("requests")).unwrap();
    let path = dir.to_owned();
    let bin = tmux.clone();
    tokio::task::spawn_blocking(move || {
        let lock = GlobalStateLock::new();
        let _unset = EnvGuard::remove(&lock, "AGENT_SESSION_ID");
        assert_eq!(
            cli(
                &path,
                &[
                    "delete",
                    "worker",
                    "--tmux-bin",
                    bin.to_str().unwrap(),
                    "--request-id",
                    "close:1"
                ]
            ),
            0
        );
    })
    .await
    .unwrap();
    participant(dir, "worker", Some(true));
    let path = dir.join("sessions/worker/session.json");
    let mut replacement = session_record_json(dir, "worker");
    replacement["runtime"]["launch_id"] = json!("replacement");
    fs::write(path, replacement.to_string()).unwrap();
    let st = state(dir, Some(TOKEN), tmux);
    let (status, body) = call(router(st), delete("worker", "close:1")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(session_record_json(dir, "worker"), replacement);
    assert_eq!(fs::read(dir.join("requests")).unwrap(), before);
}

#[test]
fn cutover_migration_requires_complete_exact_manifest_and_can_be_repeated() {
    let lock = GlobalStateLock::new();
    let _operator = EnvGuard::remove(&lock, "AGENT_SESSION_ID");
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for id in ["a", "b"] {
        participant(dir, id, None);
    }
    policy(dir, false, false);
    authority(dir, "raise Exception('check must not run me')");
    let path = dir.join("manifest.json");
    let plan = |id: &str, created: &str| json!({"id":id,"created_at":created,"managed":id=="a"});
    let run = |mode: &str| {
        cli(
            dir,
            &[
                "lifecycle-policy",
                mode,
                "--manifest",
                path.to_str().unwrap(),
                "--format",
                "json",
            ],
        )
    };
    for invalid in [
        json!([plan("a", CREATED)]),
        json!([plan("a", CREATED), plan("b", "1999-01-01T00:00:00Z")]),
        json!([plan("a", CREATED), plan("a", CREATED)]),
    ] {
        fs::write(&path, invalid.to_string()).unwrap();
        assert_ne!(run("--apply"), 0);
        assert!(
            session_record_json(dir, "a")
                .get("lifecycle_managed")
                .is_none()
        );
    }
    fs::write(
        &path,
        json!([plan("a", CREATED), plan("b", CREATED)]).to_string(),
    )
    .unwrap();
    assert_ne!(run("--check"), 0);
    assert!(
        session_record_json(dir, "a")
            .get("lifecycle_managed")
            .is_none()
    );
    assert_eq!(run("--apply"), 0);
    assert_eq!(run("--check"), 0);
    assert_eq!(session_record_json(dir, "a")["lifecycle_managed"], true);
    assert_eq!(session_record_json(dir, "b")["lifecycle_managed"], false);
    let before = fs::read(dir.join("sessions/a/session.json")).unwrap();
    assert_eq!(run("--apply"), 0);
    assert_eq!(
        fs::read(dir.join("sessions/a/session.json")).unwrap(),
        before
    );
    policy(dir, true, false);
    assert_ne!(run("--apply"), 0);
    assert!(!dir.join("requests").exists());
}

#[tokio::test]
async fn cutover_managed_start_uses_only_a_unique_or_selected_issue() {
    let issue = |number| json!({"provider":"github","repository":"owner/repo","number":number});
    for (work, choice, expected) in [
        (
            json!({"issues":[issue(2),issue(1)]}),
            None,
            "work-id-ambiguous",
        ),
        (
            json!({"issues":[issue(2),issue(1)]}),
            Some("github:owner/repo#3"),
            "work-id-mismatch",
        ),
        (
            json!({"issues":[issue(2),issue(1)]}),
            Some("github:owner/repo#2"),
            "github:owner/repo#2",
        ),
        (json!({"program":issue(4)}), None, "work-id-missing"),
        (json!({}), Some("chosen"), "chosen"),
        (json!({}), None, "work-id-missing"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        policy(dir, true, true);
        authority(
            dir,
            "answer.update(generation=None,expires_at=None,missing='Absent')",
        );
        let mut st = state(dir, Some(TOKEN), logging_tmux(dir, &dir.join("tmux.log")));
        let launcher = fake_agent(dir, "claude-test");
        Arc::get_mut(&mut st).unwrap().launch_profiles=AgentLaunchProfiles::from_json(&json!([{
            "id":"test","agent":"claude","label":"Claude","agent_bin":launcher,"readiness_args":["--check"]
        }]).to_string()).unwrap();
        let mut body = json!({"agent":"claude","agent_profile":"test","id":"worker","cwd":dir,"request_id":"01976f8a-5581-7a46-937d-000000000003","work":work});
        if let Some(choice) = choice {
            body["work_id"] = json!(choice);
        }
        let (status, body) = call(router(st), post_json("/sessions", Some(TOKEN), body)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(!dir.join("sessions/worker").exists());
        if expected.starts_with("work-id-") {
            assert!(body.to_string().contains(expected), "{body}");
            assert!(body.to_string().contains("--work-id"));
            assert!(!dir.join("requests").exists());
        } else {
            let value: Value =
                serde_json::from_str(&fs::read_to_string(dir.join("requests")).unwrap()).unwrap();
            assert_eq!(value["items"][0]["action"]["Start"]["work_id"], expected);
        }
    }
}

#[tokio::test]
async fn cutover_first_generation_and_replacement_exception_are_both_required() {
    for (injection, status) in [
        ("rows[0]['value']=1", StatusCode::CONFLICT),
        (
            "answer.update(generation=None,missing='Absent',expires_at=None)",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "rows[0]['value']=1; answer['exceptions']=[dict(field=rows[0]['field'],reason_code='seat-replacement')]",
            StatusCode::OK,
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        policy(dir, true, true);
        authority(
            dir,
            &format!(
                "assert item['request_id']=='01976f8a-5581-7a46-937d-000000000004'; {injection}"
            ),
        );
        let log = dir.join("tmux.log");
        let mut st = state(dir, Some(TOKEN), logging_tmux(dir, &log));
        let launcher = fake_agent(dir, "claude-test");
        Arc::get_mut(&mut st).unwrap().launch_profiles=AgentLaunchProfiles::from_json(&json!([{
            "id":"test","agent":"claude","label":"Claude","agent_bin":launcher,"readiness_args":["--check"]
        }]).to_string()).unwrap();
        let create = || {
            post_json(
                "/sessions",
                Some(TOKEN),
                json!({
                    "agent":"claude","agent_profile":"test","id":"worker","cwd":dir,
                    "request_id":"01976f8a-5581-7a46-937d-000000000004","work_id":"resident:primary:ops"
                }),
            )
        };
        let (actual, body) = call(router(st.clone()), create()).await;
        assert_eq!(actual, status, "{body}");
        if status == StatusCode::OK {
            assert_eq!(call(router(st), create()).await.0, status);
        } else {
            assert!(!dir.join("sessions/worker").exists());
        }
        assert_eq!(
            fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .filter(|line| line.starts_with("new-session "))
                .count(),
            usize::from(status == StatusCode::OK)
        );
    }
}

#[tokio::test]
async fn cutover_cli_start_is_replayed_by_a_new_service_and_uncertain_attempts_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let tmux = logging_tmux(dir, &dir.join("tmux.log"));
    let launcher = fake_agent(dir, "claude-test");
    policy(dir, true, false);
    authority(
        dir,
        "assert item['request_id']=='01976f8a-5581-7a46-937d-000000000005' and item['action']['Start']['work_id']=='resident:primary:ops'",
    );
    let root = dir.to_owned();
    let bin = tmux.clone();
    let pinned = launcher.clone();
    tokio::task::spawn_blocking(move || {
        let lock = GlobalStateLock::new();
        let _unset = EnvGuard::remove(&lock, "AGENT_SESSION_ID");
        let _machine = EnvGuard::set(&lock, "AGENT_SESSION_MACHINE", MACHINE);
        let _provider = launch_env_tests::clear_claude_provider_env(&lock);
        let _broker = EnvGuard::remove(&lock, "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER");
        assert_eq!(
            cli(
                &root,
                &[
                    "start",
                    "--agent",
                    "claude",
                    "--cwd",
                    root.to_str().unwrap(),
                    "--id",
                    "single",
                    "--operation-id",
                    "01976f8a-5581-7a46-937d-000000000005",
                    "--work-id",
                    "resident:primary:ops",
                    "--lifecycle-managed",
                    "--tmux-bin",
                    bin.to_str().unwrap(),
                    "--agent-bin",
                    launcher.to_str().unwrap()
                ]
            ),
            0
        );
    })
    .await
    .unwrap();
    let lock = GlobalStateLock::new();
    let _provider = launch_env_tests::clear_claude_provider_env(&lock);
    let _broker = EnvGuard::remove(&lock, "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER");
    let _agent = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", pinned.to_str().unwrap());
    let before = fs::read(dir.join("requests")).unwrap();
    let service = || router(state(dir, Some(TOKEN), tmux.clone()));
    let request = || {
        post_json(
            "/sessions",
            Some(TOKEN),
            json!({"agent":"claude","id":"single","cwd":dir,"request_id":"01976f8a-5581-7a46-937d-000000000005","work_id":"resident:primary:ops","lifecycle_managed":true}),
        )
    };
    let (status, body) = call(service(), request()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let receipt = fs::read_dir(dir.join("lifecycle-operations"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|v| v == "json"))
        .unwrap();
    let mut value: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(value["confirmed"].as_array().unwrap().len(), 2);
    value["confirmed"].as_array_mut().unwrap().pop();
    value["attempted"] = json!(true);
    crate::write_private_file(&receipt, &serde_json::to_vec(&value).unwrap()).unwrap();
    let (status, body) = call(service(), request()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("Reconcile"));
    assert_eq!(fs::read(dir.join("requests")).unwrap(), before);
    assert_eq!(
        fs::read_to_string(dir.join("tmux.log"))
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("new-session "))
            .count(),
        1
    );
}

#[tokio::test]
async fn cutover_unsafe_or_ambiguous_policy_never_disables_enforcement() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    participant(dir, "worker", Some(false));
    let path = dir.join("lifecycle-policy.json");
    let st = state(dir, Some(TOKEN), dir.join("no-tmux"));
    let original = session_record_json(dir, "worker");
    policy(dir, false, false);
    fs::create_dir(dir.join("system")).unwrap();
    fs::rename(&path, dir.join("system/lifecycle-policy.json")).unwrap();
    std::os::unix::fs::symlink(dir.join("system/lifecycle-policy.json"), &path).unwrap();
    for index in 0..3 {
        if index == 1 {
            fs::rename(dir.join("system/lifecycle-policy.json"), dir.join("moved")).unwrap();
        }
        if index == 2 {
            crate::write_private_file(&path, b"{}").unwrap();
        }
        let (status, body) = call(router(st.clone()), delete("worker", "unsafe")).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(body.to_string().contains("EvidenceNeeded"));
        assert_eq!(session_record_json(dir, "worker"), original);
    }
}

#[tokio::test]
async fn cutover_default_managed_start_generates_one_key_and_cannot_opt_out() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    policy(dir, true, true);
    authority(
        dir,
        "import uuid; key=item['request_id']; assert uuid.UUID(key).version==7 and str(uuid.UUID(key))==key",
    );
    let tmux = logging_tmux(dir, &dir.join("tmux.log"));
    let launcher = fake_agent(dir, "claude-test");
    let mut st = state(dir, Some(TOKEN), tmux);
    Arc::get_mut(&mut st).unwrap().launch_profiles=AgentLaunchProfiles::from_json(&json!([{
        "id":"test","label":"Claude","agent":"claude","agent_bin":launcher,"readiness_args":["--check"]
    }]).to_string()).unwrap();
    let service = router(st);
    let mut body = json!({"agent":"claude","agent_profile":"test","cwd":dir,"id":"worker","work_id":"resident:primary:ops","lifecycle_managed":false});
    let (status, value) = call(
        service.clone(),
        post_json("/sessions", Some(TOKEN), body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert!(value.to_string().contains("managed-required"));
    assert!(!dir.join("requests").exists());
    assert!(!dir.join("sessions/worker").exists());
    body.as_object_mut().unwrap().remove("lifecycle_managed");
    let (status, value) = call(service, post_json("/sessions", Some(TOKEN), body)).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(
        session_record_json(dir, "worker")["lifecycle_managed"],
        true
    );
    let log = fs::read_to_string(dir.join("requests")).unwrap();
    let keys = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["items"][0]["request_id"].clone())
        .collect::<Vec<_>>();
    assert!(keys.len() >= 2 && keys.iter().all(|key| key == &keys[0]));
}

#[tokio::test]
async fn cutover_adoption_during_close_then_close_before_adoption() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    use tokio::io::AsyncWriteExt;
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let st = stopped_worker(dir, repo.path());
    let _probe =
        crate::tmux_probe_fixture::install(&st.tmux_bin, crate::tmux_probe_fixture::Probe::Stopped);
    participant(dir, "child", Some(false));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    authority(
        dir,
        &format!(
            "if close and n==2:\n        import socket\n        with socket.create_connection(('127.0.0.1',{}),timeout=4) as sock: assert sock.recv(1)==b'x'",
            listener.local_addr().unwrap().port()
        ),
    );
    let uri = "/sessions/child/lineage/parent/v1";
    let original = session_record_json(dir, "worker");
    let close = tokio::spawn(call(router(st.clone()), delete("worker", "racing")));
    let (mut signal, _) =
        tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
    let (status, body) = call(
        router(st.clone()),
        post_json(
            uri,
            Some(TOKEN),
            change("child", 0, Some("worker"), "adopt"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    signal.write_all(b"x").await.unwrap();
    let (status, body) = close.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("Changed"));
    assert_eq!(session_record_json(dir, "worker"), original);
    assert!(!dir.join("tmux.log").exists());
    let (status, body) = call(
        router(st.clone()),
        post_json(uri, Some(TOKEN), change("child", 1, None, "detach")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(router(st.clone()), delete("worker", "finish")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        router(st),
        post_json(
            uri,
            Some(TOKEN),
            change("child", 2, Some("worker"), "removed"),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let child = session_record_json(dir, "child");
    assert_eq!(child["lineage"]["parent_revision"], 2);
    assert_eq!(child["lineage"]["parent"], Value::Null);
}

#[tokio::test]
async fn cutover_cli_delete_passes_key_and_http_replay_survives_restart() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let tmux = stopped_worker(dir, repo.path()).tmux_bin.clone();
    let _probe =
        crate::tmux_probe_fixture::install(&tmux, crate::tmux_probe_fixture::Probe::Stopped);
    authority(dir, "assert item['request_id']=='caller:cli' and close");
    let path = dir.to_owned();
    let bin = tmux.clone();
    tokio::task::spawn_blocking(move || {
        let lock = GlobalStateLock::new();
        let _unset = EnvGuard::remove(&lock, "AGENT_SESSION_ID");
        assert_eq!(
            cli(
                &path,
                &[
                    "delete",
                    "worker",
                    "--request-id",
                    "caller:cli",
                    "--tmux-bin",
                    bin.to_str().unwrap()
                ]
            ),
            0
        );
    })
    .await
    .unwrap();
    assert!(!dir.join("sessions/worker").exists());
    let before = fs::read(dir.join("requests")).unwrap();
    assert!(!before.is_empty());
    let (status, body) = call(
        router(state(dir, Some(TOKEN), tmux)),
        delete("worker", "caller:cli"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["deleted"]["outcome"], "Complete");
    assert_eq!(fs::read(dir.join("requests")).unwrap(), before);
}

#[tokio::test]
async fn cutover_startup_recovery_never_invents_a_close_key() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    policy(dir, true, false);
    authority(dir, "assert False");
    participant(dir, "worker", Some(true));
    let st = state(dir, Some(TOKEN), dir.join("no-tmux"));
    for phase in ["pending", "kill-confirmed"] {
        let mut record = session_record_json(dir, "worker");
        record[crate::DELETE_TMUX_TERMINATION_STATE_KEY] =
            json!({"state":phase,"launch_id":"launch-worker","thaw_on_recovery":false});
        fs::write(dir.join("sessions/worker/session.json"), record.to_string()).unwrap();
        let error = crate::recover_interrupted_tmux_terminations_at_cgroup_root(
            &st.context,
            &dir.join("empty-cgroups"),
        )
        .unwrap_err();
        assert_eq!(error.code(), "lifecycle-reconcile");
        assert_eq!(session_record_json(dir, "worker"), record);
        assert!(!dir.join("requests").exists());
    }
}

#[tokio::test]
async fn cutover_orphan_acknowledgement_does_not_cover_a_replacement_child() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let st = stopped_worker(dir, repo.path());
    participant(dir, "child", Some(false));
    let mut child = session_record_json(dir, "child");
    child["lineage"]["parent"] = change("child", 0, Some("worker"), "attach")["parent"].clone();
    fs::write(dir.join("sessions/child/session.json"), child.to_string()).unwrap();
    child["created_at"] = json!("2000-01-02T00:00:00Z");
    child["runtime"]["launch_id"] = json!("replacement");
    fs::write(dir.join("incoming"), child.to_string()).unwrap();
    authority(
        dir,
        "if n==2: (root/'incoming').replace(root/'sessions/child/session.json')",
    );
    let before = session_record_json(dir, "worker");
    let (status, body) = call(router(st.clone()), delete("worker", "without-ack")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "session-has-live-children");
    assert_eq!(
        body["error"]["details"]["children"][0]["session_id"],
        "child"
    );
    assert!(!dir.join("requests").exists());
    let mut request = delete("worker", "ack");
    *request.uri_mut() = "/sessions/worker?orphan_children=true".parse().unwrap();
    let (status, body) = call(router(st), request).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("Changed"), "{body}");
    assert_eq!(session_record_json(dir, "worker"), before);
    assert_eq!(session_record_json(dir, "child"), child);
    assert!(!dir.join("tmux.log").exists());
}

#[tokio::test]
async fn cutover_refused_history_import_does_not_materialize_an_account() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let broker = claude_broker_fixture(&lock, dir);
    let config = dir.join("config");
    let _config = EnvGuard::set(&lock, "CLAUDE_CONFIG_DIR", config.to_str().unwrap());
    let conversation = "fixture-conversation";
    write_claude_session_transcript(&config, "project", conversation, dir);
    let history_id = provider_history::stable_history_id("claude", None, conversation);
    let archives = provider_history::archive_root(dir);
    provider_history::write_archive(
        &archives,
        &provider_history::ArchivedSession {
            account: crate::history_archive::ArchivedAccount::Named("alpha".into()),
            title_mode: Default::default(),
            schema_version: "agent-session.history-archive.v1".into(),
            agy_acp_home: None,
            history_id: history_id.clone(),
            provider: "claude".into(),
            provider_session_id: conversation.into(),
            agent_profile: None,
            session_id: Some("worker".into()),
            title: None,
            agy_acp_model: None,
            title_state: None,
            cwd: dir.to_string_lossy().into_owned(),
            created_at: CREATED.into(),
            updated_at: CREATED.into(),
            archived_at: CREATED.into(),
            hierarchy: Default::default(),
        },
    )
    .unwrap()
    .commit();
    let log = dir.join("tmux.log");
    let mut st = state(dir, Some(TOKEN), logging_tmux(dir, &log));
    Arc::get_mut(&mut st).unwrap().history_catalog = Arc::new(HistoryCatalog::new(
        vec![provider_history::HistorySource {
            provider: "claude".into(),
            agent_profile: None,
            root: config.join("projects"),
        }],
        archives,
        provider_history::star_root(dir),
    ));
    policy(dir, true, true);
    authority(dir, "rows[0]['value']=1");
    let (status, body) = call(
        router(st),
        post_json(
            &format!("/history/sessions/{history_id}/resume"),
            Some(TOKEN),
            json!({"work_id":"resident:primary:ops"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "lifecycle-denied");
    assert!(!broker.log.exists());
    assert!(!log.exists());
    assert!(!dir.join("sessions/worker").exists());
}

#[tokio::test]
async fn cutover_new_key_cannot_continue_pending_managed_close() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    for phase in ["pending", "kill-confirmed", "freeze-pending"] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let st = stopped_worker(dir, repo.path());
        authority(dir, "assert close");
        let mut record = session_record_json(dir, "worker");
        record[crate::DELETE_TMUX_TERMINATION_STATE_KEY] =
            json!({"state":phase,"launch_id":"launch-worker","thaw_on_recovery":false});
        fs::write(dir.join("sessions/worker/session.json"), record.to_string()).unwrap();
        if phase == "freeze-pending" {
            let worker = load_session_record(&st.context, "worker").unwrap();
            crate::lifecycle::writer::close::startup(&st.context, &worker, dir).unwrap();
        }
        let (status, body) = call(router(st), delete("worker", "new-close")).await;
        assert_eq!(body["error"]["code"], "lifecycle-reconcile", "{body}");
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(session_record_json(dir, "worker"), record);
    }
}

#[tokio::test]
async fn cutover_console_child_keeps_remote_parent() {
    for enabled in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        policy(dir, enabled, false);
        authority(dir, "assert False");
        let mut st = state(dir, Some(TOKEN), logging_tmux(dir, &dir.join("tmux.log")));
        let launcher = fake_agent(dir, "claude-test");
        Arc::get_mut(&mut st).unwrap().launch_profiles=AgentLaunchProfiles::from_json(&json!([{
            "id":"test","label":"Claude","agent":"claude","agent_bin":launcher,"readiness_args":["--check"]
        }]).to_string()).unwrap();
        let parent = json!({"machine":"remote","session_id":"parent","session_created_at":CREATED});
        let body = json!({"agent":"claude","agent_profile":"test","cwd":dir,"id":"child",
            "request_id":"01976f8a-5581-7a46-937d-000000000007",
            "lineage":{"parent":parent,"starter":{"kind":"console","via":"console"}}});
        let (status, response) = call(router(st), post_json("/sessions", Some(TOKEN), body)).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(
            session_record_json(dir, "child")["lineage"]["parent"],
            parent
        );
        assert!(!dir.join("requests").exists());
    }
}

#[tokio::test]
async fn cutover_clear_orphan_requires_exact_revision_and_preserves_local_fence() {
    for initially_local in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        policy(dir, true, false);
        participant(dir, "worker", Some(initially_local));
        if initially_local {
            participant(dir, "parent", Some(false));
            authority(
                dir,
                "if n==2: (root/'sessions/parent').rename(root/'removed')",
            );
        } else {
            authority(dir, "assert False");
        }
        let mut record = session_record_json(dir, "worker");
        record["lineage"]["parent"] =
            json!({"machine":MACHINE,"session_id":"parent","session_created_at":CREATED});
        record["lineage"]["parent_revision"] = json!(2);
        fs::write(dir.join("sessions/worker/session.json"), record.to_string()).unwrap();
        let st = state(dir, Some(TOKEN), dir.join("no-tmux"));
        let clear = |revision, key| {
            post_json(
                "/sessions/worker/lineage/parent/v1",
                Some(TOKEN),
                change("worker", revision, None, key),
            )
        };
        assert_eq!(
            call(router(st.clone()), clear(1, "stale")).await.0,
            StatusCode::CONFLICT
        );
        let (status, body) = call(router(st), clear(2, "clear")).await;
        if initially_local {
            assert!(dir.join("removed").exists());
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(session_record_json(dir, "worker"), record);
        } else {
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["data"]["lineage"]["parent_revision"], 3);
            assert!(body["data"]["lineage"]["parent"].is_null());
            assert!(!dir.join("requests").exists());
        }
    }
}

#[tokio::test]
async fn cutover_account_prompt_replay_requires_control_confirmation() {
    account_prompt_replay(false).await;
}

#[tokio::test]
async fn cutover_confirmed_account_prompt_replays_without_resubmission() {
    account_prompt_replay(true).await;
}

async fn account_prompt_replay(confirmed: bool) {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (runtime, _) = nils_test_support::short_socket_path("socket");
    let _runtime = EnvGuard::set(&lock, "XDG_RUNTIME_DIR", runtime.path().to_str().unwrap());
    let _home = EnvGuard::set(&lock, "CODEX_HOME", dir.to_str().unwrap());
    let _mode = EnvGuard::set(&lock, "AGENT_SESSION_CODEX_RUNTIME", "app-server");
    let _capture = EnvGuard::set(&lock, "AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "10");
    let _broker = codex_listing_broker(&lock, dir, &["fixture"]);
    let bin = executable(
        &dir.join("codex"),
        r#"#!/bin/sh
case "$*" in
  --version) echo 'codex-cli 0.145.0' ;;
  'app-server --help') echo '--listen <URL> unix://PATH' ;;
  *) exit 64 ;;
esac
"#,
    );
    let _bin = EnvGuard::set(&lock, "AGENT_SESSION_CODEX_BIN", bin.to_str().unwrap());
    policy(dir, true, false);
    let log = dir.join("tmux.log");
    let tmux = logging_tmux(dir, &log);
    let service = || state(dir, Some(TOKEN), tmux.clone());
    let st = service();
    let request = || {
        post_json(
            "/sessions",
            Some(TOKEN),
            json!({
                "agent":"codex","cwd":dir,"id":"worker","account":"fixture","prompt":"private-marker",
                "request_id":"01976f8a-5581-7a46-937d-000000000008"
            }),
        )
    };
    let control = async {
        while !dir.join("sessions/worker/session.json").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let context = st.context.clone();
        let launch_id = tokio::task::spawn_blocking(move || {
            let _guard = crate::acquire_session_record_lock(&context, "worker").unwrap();
            let mut record = load_session_record(&context, "worker").unwrap();
            let launch = record.runtime.as_ref().unwrap().launch_id.clone();
            crate::codex_account::seed_bound_binding_for_test(&mut record, "fixture", &launch);
            crate::write_session_record(&context, &record).unwrap();
            launch
        })
        .await
        .unwrap();
        let (handle, mut commands) = codex_app_server::control_channel();
        st.codex_controls
            .lock()
            .unwrap()
            .insert("worker".into(), CodexControlEntry { launch_id, handle });
        let Some(codex_app_server::ControlCommand::Prompt { response, .. }) = commands.recv().await
        else {
            panic!("missing deferred prompt");
        };
        let outcome = if confirmed {
            Ok("turn".to_owned())
        } else {
            Err(codex_app_server::prompt_submit::not_dispatched(
                "control failed",
            ))
        };
        response.send(outcome).unwrap();
        commands
    };
    let first = call(router(st.clone()), request());
    tokio::pin!(first);
    let commands = tokio::select! {
        result = &mut first => panic!("create returned before control dispatch: {result:?}"),
        commands = control => commands,
    };
    let (first_status, first_body) = first.await;
    if confirmed {
        assert_eq!(first_status, StatusCode::OK);
    } else {
        assert_eq!(
            first_body["error"]["code"],
            "structured-prompt-outcome-unknown"
        );
    }
    let (status, body) = call(router(service()), request()).await;
    if confirmed {
        assert_eq!(status, StatusCode::OK);
    } else {
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "lifecycle-reconcile");
    }
    assert!(!body.to_string().contains("private-marker"));
    assert!(commands.is_empty());
    for entry in fs::read_dir(dir.join("lifecycle-operations")).unwrap() {
        let data = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!data.contains("private-marker"));
    }
    assert_eq!(
        fs::read_to_string(log)
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("new-session "))
            .count(),
        1
    );
}

// Minimal pre-cutover wire shapes. Create ignored unknown fields, while
// archive and maintenance rejected them. No legacy decoder runs in production.
#[test]
fn cutover_mixed_version_receivers_require_ordered_rollout() {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct EarlierCreate {
        agent: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EarlierArchive {
        expected_session_incarnation: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EarlierMaintenance {
        operation: String,
        action: String,
        expected_preview_digest: String,
    }

    let key = "01976f8a-5581-7a46-937d-000000000009";
    let mut start = json!({"agent":"claude"});
    let mut archive = json!({"expected_session_incarnation":"launch"});
    let mut maintenance =
        json!({"operation":"delete","action":"retry_delete","expected_preview_digest":"digest"});
    let decode = |start: &Value, archive: &Value, maintenance: &Value| {
        let create: CreateBody = serde_json::from_value(start.clone()).unwrap();
        let archive: ArchiveBody = serde_json::from_value(archive.clone()).unwrap();
        let action: MaintenanceActionRequest = serde_json::from_value(maintenance.clone()).unwrap();
        [
            create.lifecycle.request_id,
            archive.request_id,
            action.request_id,
        ]
    };
    assert_eq!(decode(&start, &archive, &maintenance), [None, None, None]);
    let older: EarlierArchive = serde_json::from_value(archive.clone()).unwrap();
    assert_eq!(older.expected_session_incarnation, "launch");
    let action: EarlierMaintenance = serde_json::from_value(maintenance.clone()).unwrap();
    assert_eq!(
        [
            action.operation,
            action.action,
            action.expected_preview_digest
        ],
        ["delete", "retry_delete", "digest"]
    );
    for body in [&mut start, &mut archive, &mut maintenance] {
        body["request_id"] = json!(key);
    }
    assert_eq!(
        decode(&start, &archive, &maintenance),
        std::array::from_fn(|_| Some(key.to_owned()))
    );
    let earlier: EarlierCreate = serde_json::from_value(start).unwrap();
    let forwarded: CreateBody = serde_json::from_value(json!(earlier)).unwrap();
    assert!(forwarded.lifecycle.request_id.is_none());
    assert!(serde_json::from_value::<EarlierArchive>(archive).is_err());
    assert!(serde_json::from_value::<EarlierMaintenance>(maintenance).is_err());
}

#[test]
fn cutover_history_resume_accepts_only_start_options() {
    let decode = lifecycle_request::history_creation;
    assert!(decode(b"").unwrap().serve);
    let input = br#"{"request_id":"01976f8a-5581-7a46-937d-000000000009","lifecycle_managed":true,"work_id":"work"}"#;
    let options = decode(input).unwrap();
    assert_eq!(options.work_id.as_deref(), Some("work"));
    assert_eq!(options.lifecycle_managed, Some(true));
    assert_eq!(
        options.request_id.as_deref(),
        Some("01976f8a-5581-7a46-937d-000000000009")
    );
    for invalid in [
        br#"{"cwd":"override"}"#.as_slice(),
        br#"{"request_id":"invalid"}"#,
        br#"[null,null,null]"#,
    ] {
        assert!(decode(invalid).is_err());
    }
}
