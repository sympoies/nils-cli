use super::*;
use pretty_assertions::assert_eq;
use std::process::Output;

impl Fixture {
    fn launch(&self, id: &str) {
        let out = self.start(id).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    fn replace(&self, id: &str, old: &str) -> Output {
        self.start(id).args(["--replaces", old]).output().unwrap()
    }

    fn stop(&self, id: &str) {
        let out = Command::new(&self.tmux)
            .args(["kill-session", "-t", &format!("=hs-codex-{id}")])
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &self.log)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    fn post(&self, url: &str, id: &str, replaces: Value) -> (u16, Value) {
        let response = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .bearer_auth("fixture-token")
            .json(&json!({"agent":"claude","id":id,"cwd":self.dir.path(),"replaces":replaces}))
            .send()
            .unwrap();
        (response.status().as_u16(), response.json().unwrap())
    }
}

#[test]
fn either_participant_can_exit_first() {
    for first in ["old", "new"] {
        let f = Fixture::new(Some(1));
        f.launch("old");
        let out = f.replace("new", "old");
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert_eq!(f.capacity()["active_sessions"], 2);
        let ordinary = f.start("ordinary").output().unwrap();
        assert_eq!(ordinary.status.code(), Some(1));
        refused_at(&envelope(&ordinary), 2, 1);
        f.stop(first);
        assert_eq!(f.capacity()["active_sessions"], 1);
        let survivor = if first == "old" { "new" } else { "old" };
        let out = f.replace("again", survivor);
        assert!(out.status.success(), "{out:?}");
    }
}

#[test]
fn http_pair_survives_unrelated_exit_and_daemon_restart() {
    let f = Fixture::new(Some(2));
    f.launch("old");
    // A valid ID below capacity uses an ordinary slot and leaves the grant free.
    let ordinary = f.replace("other", "old");
    assert!(ordinary.status.success(), "{ordinary:?}");
    let (daemon, url) = f.serve();
    let (status, body) = f.post(&url, "new", json!("old"));
    assert!((200..300).contains(&status), "{status}: {body}");
    assert_eq!(f.capacity()["active_sessions"], 3);
    f.stop("other");
    drop(daemon);
    let (_daemon, url) = f.serve();
    let (status, body) = f.post(&url, "blocked", json!("new"));
    assert_eq!(status, 409, "{body}");
    refused_at(&body, 2, 2);
    assert!(!f.dir.path().join("state/sessions/blocked").exists());
    f.stop("old");
    assert_eq!(f.capacity()["active_sessions"], 1);
    f.launch("ordinary");
    let (status, body) = f.post(&url, "again", json!("new"));
    assert!((200..300).contains(&status), "{status}: {body}");
}

#[test]
fn only_exact_local_occupants_qualify() {
    let foreign = Fixture::new(None);
    foreign.launch("foreign");
    for target in ["missing", "stopped", "foreign", "prefix"] {
        let f = Fixture::new(Some(2));
        f.launch("stopped");
        f.stop("stopped");
        f.launch("prefix-longer");
        let out = f.replace("ordinary", target);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        refused_at(&envelope(&f.replace("blocked", target)), 2, 2);
        let out = f.replace("extra", "prefix-longer");
        assert!(out.status.success(), "{out:?}");
    }
}

#[test]
fn zero_unlimited_and_unknown_liveness_follow_occupancy() {
    let zero = Fixture::new(Some(0));
    refused_at(&envelope(&zero.replace("blocked", "missing")), 0, 0);
    let unlimited = Fixture::new(None);
    unlimited.launch("old");
    for id in ["one", "two"] {
        let out = unlimited.replace(id, "old");
        assert!(out.status.success(), "{out:?}");
    }
    let f = Fixture::new(Some(1));
    f.launch("old");
    let attempt = |id: &str| {
        f.start(id)
            .args(["--replaces", "old"])
            .env("AGENT_SESSION_FAKE_TMUX_FAIL", "list-sessions")
            .output()
            .unwrap()
    };
    let out = attempt("new");
    assert!(out.status.success(), "{out:?}");
    let error = envelope(&attempt("blocked"));
    refused_at(&error, 2, 1);
    assert_eq!(error["error"]["details"]["unknown_sessions"], 2);
}

#[test]
fn malformed_replacement_is_rejected_before_creation() {
    let f = Fixture::new(None);
    let (_daemon, url) = f.serve();
    for value in [json!(null), json!(""), json!("a/b"), json!(1)] {
        let (status, body) = f.post(&url, "invalid", value);
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"]["code"], "invalid-session-id");
    }
    let out = f.replace("invalid", "../old");
    assert_eq!(out.status.code(), Some(64));
    assert_eq!(envelope(&out)["error"]["code"], "invalid-session-id");
    assert_eq!(f.starts(), 0);
}

#[test]
fn races_between_cli_processes_and_http_have_one_winner() {
    for http in [false, true] {
        let f = Arc::new(Fixture::new(Some(1)));
        f.launch("old");
        let server = http.then(|| f.serve());
        let barrier = Arc::new(Barrier::new(2));
        let worker = {
            let f = f.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                f.replace("first", "old")
            })
        };
        barrier.wait();
        let (success, second) = if let Some((_, url)) = server.as_ref() {
            let (status, body) = f.post(url, "second", json!("old"));
            assert!(matches!(status, 200 | 201 | 409), "{body}");
            (status != 409, body)
        } else {
            let out = f.replace("second", "old");
            (out.status.success(), envelope(&out))
        };
        let first = worker.join().unwrap();
        assert_eq!(
            usize::from(success) + usize::from(first.status.success()),
            1
        );
        let loser = if success {
            assert_eq!(first.status.code(), Some(1));
            refused_at(&envelope(&first), 2, 1);
            "first"
        } else {
            refused_at(&second, 2, 1);
            "second"
        };
        assert!(!f.dir.path().join("state/sessions").join(loser).exists());
        assert_eq!(f.starts(), 2);
    }
}

#[test]
#[cfg(debug_assertions)]
fn a_busy_directory_holds_the_grant_until_its_creator_dies() {
    let f = Fixture::new(Some(2));
    f.launch("old");
    f.launch("other");
    let barrier = f.dir.path().join("pause");
    fs::create_dir(&barrier).unwrap();
    let mut child = f
        .start("paused")
        .args(["--replaces", "old"])
        .env(
            "NILS_AGENT_SESSION_TEST_STATE_ANCESTOR_BARRIER_STAGE",
            "session-dir-created",
        )
        .env(
            "NILS_AGENT_SESSION_TEST_STATE_ANCESTOR_BARRIER_DIR",
            &barrier,
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !barrier.join("ready").exists() {
        assert_eq!(child.try_wait().unwrap(), None);
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    f.stop("other");
    let blocked = f.replace("blocked", "old");
    child.kill().unwrap();
    child.wait().unwrap();
    refused_at(&envelope(&blocked), 2, 2);
    assert_eq!(f.capacity()["active_sessions"], 1);
    f.launch("ordinary");
    let out = f.replace("again", "old");
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn a_reused_id_does_not_revive_the_pair() {
    let f = Fixture::new(Some(2));
    f.launch("old");
    f.launch("other");
    let out = f.replace("new", "old");
    assert!(out.status.success(), "{out:?}");
    f.stop("other");
    f.stop("old");
    // Model reuse of both the ID and the directory inode with another
    // launch. The fixture's tmux listing is keyed by name.
    let fresh = Fixture::new(None);
    fresh.launch("old");
    let path = "state/sessions/old/session.json";
    fs::copy(fresh.dir.path().join(path), f.dir.path().join(path)).unwrap();
    fs::write(f.log.with_extension("log.killed"), "=hs-codex-other\n").unwrap();
    assert_eq!(f.capacity()["active_sessions"], 2);
    let out = f.replace("again", "new");
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn corrupt_claim_cannot_authorize_an_extra_slot() {
    let f = Fixture::new(Some(1));
    f.launch("old");
    let path = f
        .dir
        .path()
        .join("state/coordination/session-replacement.json");
    fs::write(&path, "{").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let out = f.replace("new", "old");
    assert_eq!(
        envelope(&out)["error"]["code"],
        "session-admission-state-unavailable"
    );
    assert!(!f.dir.path().join("state/sessions/new").exists());
    refused(&envelope(&f.start("ordinary").output().unwrap()));
    assert_eq!(f.starts(), 1);
}

#[test]
fn replacement_http_history_import_uses_the_same_grant() {
    let f = Fixture::new(Some(1));
    f.launch("old");
    let history = f.dir.path().join("home/.claude/projects/example");
    fs::create_dir_all(&history).unwrap();
    let id = "00000000-0000-4000-8000-000000000007";
    fs::write(
        history.join(format!("{id}.jsonl")),
        format!(
            "{}\n",
            json!({"sessionId":id,"cwd":f.dir.path(),"type":"user"})
        ),
    )
    .unwrap();
    let (_daemon, url) = f.serve();
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(url)
        .bearer_auth("fixture-token")
        .json(&json!({"agent":"claude","id":"import","provider_resume_id":id,"replaces":"old"}))
        .send()
        .unwrap();
    let status = response.status();
    let body: Value = response.json().unwrap();
    assert!(status.is_success(), "{body}");
    assert_eq!(f.capacity()["active_sessions"], 2);
}
