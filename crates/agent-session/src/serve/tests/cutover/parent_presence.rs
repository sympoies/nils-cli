use super::*;
use pretty_assertions::assert_eq;

const OTHER: &str = "2001-01-01T00:00:00Z";

#[derive(Clone, Copy, Debug)]
enum Presence {
    Present,
    Removed,
    Replaced,
    Absent,
    Reused,
    Appeared,
    Unreadable,
}

use Presence::*;

fn setup(dir: &Path, machine: &str, presence: Presence) -> Value {
    policy(dir, true, true);
    let path = dir.join("sessions/parent/session.json");
    if !matches!(presence, Absent) {
        participant(dir, "parent", Some(false));
        let mut parent = session_record_json(dir, "parent");
        parent["lineage"]["machine"] = json!(machine);
        fs::write(&path, parent.to_string()).unwrap();
        if matches!(presence, Reused | Replaced) {
            parent["created_at"] = json!(OTHER);
            let dest = if matches!(presence, Reused) {
                path.clone()
            } else {
                dir.join("replacement")
            };
            fs::write(dest, parent.to_string()).unwrap();
        }
    }
    let inject = match presence {
        Removed => "if n==2: (root/'sessions/parent').rename(root/'removed')",
        Replaced => "if n==2: (root/'replacement').replace(root/'sessions/parent/session.json')",
        Appeared => {
            fs::rename(dir.join("sessions/parent"), dir.join("incoming")).unwrap();
            "if n==2: (root/'incoming').rename(root/'sessions/parent')"
        }
        Unreadable => {
            fs::write(path, "{").unwrap();
            "pass"
        }
        _ => "pass",
    };
    authority(dir, inject);
    json!({"machine":machine,"session_id":"parent","session_created_at":CREATED})
}

fn check_race(dir: &Path, presence: Presence) {
    match presence {
        Removed => assert!(dir.join("removed").exists()),
        Replaced => assert_eq!(session_record_json(dir, "parent")["created_at"], OTHER),
        Appeared => assert!(dir.join("sessions/parent").exists()),
        _ => {}
    }
}

async fn parent_change(machine: &str, presence: Presence, successor: Option<&str>) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let link = setup(dir, machine, presence);
    participant(dir, "worker", Some(true));
    if let Some(next) = successor {
        participant(dir, next, Some(false));
    }
    let mut record = session_record_json(dir, "worker");
    record["lineage"]["parent"] = link;
    fs::write(dir.join("sessions/worker/session.json"), record.to_string()).unwrap();
    let st = state(dir, Some(TOKEN), dir.join("no-tmux"));
    let request = change("worker", 0, successor, "update");
    let (status, body) = call(
        router(st),
        post_json(
            "/sessions/worker/lineage/parent/v1",
            Some(TOKEN),
            request.clone(),
        ),
    )
    .await;
    check_race(dir, presence);
    if matches!(presence, Removed | Replaced | Appeared | Unreadable) {
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "{machine} {presence:?} {body}"
        );
        assert_eq!(session_record_json(dir, "worker"), record);
    } else {
        assert_eq!(status, StatusCode::OK, "{machine} {presence:?} {body}");
        let current = session_record_json(dir, "worker");
        assert_eq!(current["lineage"]["parent_revision"], 1);
        assert_eq!(current["lineage"]["parent"], request["parent"]);
    }
}

#[tokio::test]
async fn clear_refuses_lost_parent_with_different_label() {
    parent_change("other", Removed, None).await;
}

#[tokio::test]
async fn clear_accepts_previously_reused_parent_id() {
    parent_change(MACHINE, Reused, None).await;
}

#[tokio::test]
async fn clear_checks_local_presence_for_both_labels() {
    for machine in [MACHINE, "other"] {
        for presence in [Present, Replaced, Absent, Appeared, Unreadable] {
            parent_change(machine, presence, None).await;
        }
    }
    parent_change("other", Reused, None).await;
}

#[tokio::test]
async fn reparent_checks_the_previous_parent_for_both_labels() {
    for machine in [MACHINE, "other"] {
        for presence in [
            Present, Removed, Replaced, Absent, Reused, Appeared, Unreadable,
        ] {
            parent_change(machine, presence, Some("next")).await;
        }
    }
}

#[tokio::test]
async fn reparent_and_replay_match_the_successor_by_exact_pair() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    policy(dir, true, false);
    participant(dir, "worker", Some(false));
    participant(dir, "next", Some(false));
    let st = state(dir, Some(TOKEN), dir.join("no-tmux"));
    let mut request = change("worker", 0, Some("next"), "move");
    request["parent"]["machine"] = json!("other");
    let send = |body| post_json("/sessions/worker/lineage/parent/v1", Some(TOKEN), body);
    for (field, value) in [("session_id", "nex"), ("session_created_at", OTHER)] {
        let mut invalid = request.clone();
        invalid["parent"][field] = json!(value);
        assert_eq!(
            call(router(st.clone()), send(invalid)).await.0,
            StatusCode::CONFLICT
        );
    }
    for _ in 0..2 {
        let (status, body) = call(router(st.clone()), send(request.clone())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let current = session_record_json(dir, "worker");
        assert_eq!(current["lineage"]["parent_revision"], 1);
        assert_eq!(current["lineage"]["parent"], request["parent"]);
    }
    assert!(!dir.join("requests").exists());
}

#[tokio::test]
async fn start_fences_local_pairs_and_uses_the_hint_only_for_missing_parents() {
    for machine in [MACHINE, "other"] {
        for presence in [
            Present, Removed, Replaced, Absent, Reused, Unreadable, Appeared,
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let parent = setup(dir, machine, presence);
            let log = dir.join("tmux.log");
            let mut st = state(dir, Some(TOKEN), logging_tmux(dir, &log));
            let launcher = fake_agent(dir, "claude-test");
            Arc::get_mut(&mut st).unwrap().launch_profiles=AgentLaunchProfiles::from_json(&json!([{
                "id":"test","label":"Claude","agent":"claude","agent_bin":launcher,"readiness_args":["--check"]
            }]).to_string()).unwrap();
            let body = json!({"agent":"claude","agent_profile":"test","cwd":dir,"id":"child",
                "request_id":"01976f8a-5581-7a46-937d-000000000007","work_id":"resident:primary:ops",
                "lineage":{"parent":parent,"starter":{"kind":"console","via":"console"}}});
            let (status, response) =
                call(router(st), post_json("/sessions", Some(TOKEN), body)).await;
            let local_missing =
                machine == MACHINE && matches!(presence, Absent | Reused | Appeared);
            if local_missing {
                assert!(!dir.join("requests").exists());
            } else {
                check_race(dir, presence);
            }
            if matches!(presence, Present)
                || (machine != MACHINE && matches!(presence, Absent | Reused))
            {
                assert_eq!(status, StatusCode::OK, "{machine} {presence:?} {response}");
                assert_eq!(
                    session_record_json(dir, "child")["lineage"]["parent"],
                    parent
                );
            } else {
                assert_eq!(
                    status,
                    StatusCode::CONFLICT,
                    "{machine} {presence:?} {response}"
                );
                assert!(!dir.join("sessions/child").exists());
                assert!(
                    !fs::read_to_string(log)
                        .unwrap_or_default()
                        .contains("new-session ")
                );
            }
        }
    }
}

#[tokio::test]
async fn close_refuses_a_lost_local_parent_with_a_different_label() {
    use nils_test_support::git::{git, init_repo_main_with_initial_commit};
    let repo = init_repo_main_with_initial_commit();
    git(repo.path(), &["branch", "base"]);
    git(repo.path(), &["branch", "--set-upstream-to=base"]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let st = stopped_worker(dir, repo.path());
    let mut worker = session_record_json(dir, "worker");
    worker["lineage"]["parent"] = setup(dir, "other", Removed);
    fs::write(dir.join("sessions/worker/session.json"), worker.to_string()).unwrap();
    let (status, body) = call(router(st), delete("worker", "close")).await;
    check_race(dir, Removed);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(session_record_json(dir, "worker"), worker);
    assert!(!dir.join("tmux.log").exists());
}
