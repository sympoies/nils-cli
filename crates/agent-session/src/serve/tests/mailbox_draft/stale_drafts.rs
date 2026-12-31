use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn stale_draft_is_saved_before_shared_clear_for_both_providers() {
    let _lock = GlobalStateLock::new();
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let fixture = WakeFixture::new(agent).await;
        let draft = "  café  owner draft\u{a0}";
        fs::write(fixture.temp.path().join("composer"), draft).unwrap();
        // The abandoned draft's caret is at its start, not the paste endpoint.
        fs::write(fixture.temp.path().join("cursor-x"), "2").unwrap();
        assert_eq!(fixture.check_draft().unwrap_err().code(), "composer-not-empty");
        let observed = fixture
            .temp
            .path()
            .join("sessions/beta/drafts/observation.json");
        let mut observation: Value = serde_json::from_slice(
            &fs::read(&observed).expect("pending delivery observes the draft"),
        )
        .unwrap();
        observation["unchanged_since"] = json!(1);
        fs::write(&observed, serde_json::to_vec(&observation).unwrap()).unwrap();
        fixture.check_draft().expect("stale draft permits shared admission");
        assert_eq!(
            fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
            ""
        );
        assert!(!fixture.temp.path().join("submissions").exists());
        let drafts = fs::read_dir(fixture.temp.path().join("sessions/beta/drafts/saved"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(drafts.len(), 1);
        let saved: Value = serde_json::from_slice(&fs::read(&drafts[0]).unwrap()).unwrap();
        assert_eq!(saved["text"].as_str().unwrap().as_bytes(), draft.as_bytes());
        assert_eq!(saved["event"], "stale_draft_stashed");
        assert_eq!(saved["cleared"], true);
        let app = router(fixture.state.clone());
        let (status, _) = call(app.clone(), get("/sessions/beta/drafts")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, inventory) =
            call(app.clone(), get_auth("/sessions/beta/drafts", Some(TOKEN))).await;
        assert_eq!(status, StatusCode::OK);
        let listed = inventory["data"]["drafts"].as_array().unwrap();
        assert_eq!(listed.len(), 1);
        let id = saved["draft_id"].as_str().unwrap();
        assert_eq!(
            listed[0],
            json!({
                "event": "stale_draft_stashed",
                "draft_id": id,
                "saved_at": saved["timestamp"],
                "session_id": "beta",
                "session_incarnation": saved["session_incarnation"],
                "bytes": draft.len(),
                "cleared": true
            })
        );
        let board = crate::board::snapshot(
            &fixture.state.context,
            &fixture.state.tmux_bin,
            "fixture",
            false,
        )
        .unwrap();
        let row = board["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session_id"] == "beta")
            .unwrap();
        assert_eq!(
            row["stale_draft"],
            json!({
                "event": "stale_draft_stashed",
                "draft_id": id,
                "saved_at": saved["timestamp"],
                "session_id": "beta",
                "bytes": draft.len(),
                "cleared": true
            })
        );
        let route = format!("/sessions/beta/drafts/{id}");
        let response = app.oneshot(get_auth(&route, Some(TOKEN))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(bytes.as_ref(), draft.as_bytes());
    }
}

#[tokio::test]
async fn edited_draft_restarts_age_for_both_providers() {
    let _lock = GlobalStateLock::new();
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let fixture = WakeFixture::new(agent).await;
        fs::write(fixture.temp.path().join("composer"), "first draft").unwrap();
        assert!(fixture.check_draft().is_err());
        let observed = fixture
            .temp
            .path()
            .join("sessions/beta/drafts/observation.json");
        let mut observation: Value =
            serde_json::from_slice(&fs::read(&observed).expect("draft observation")).unwrap();
        observation["unchanged_since"] = json!(1);
        fs::write(&observed, serde_json::to_vec(&observation).unwrap()).unwrap();
        fs::write(fixture.temp.path().join("composer"), "edited draft").unwrap();
        assert!(fixture.check_draft().is_err());
        assert_eq!(
            fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
            "edited draft"
        );
        assert!(!fixture.temp.path().join("submissions").exists());
    }
}

#[tokio::test]
async fn unobservable_pane_never_inherits_stale_draft_age() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    fs::write(fixture.temp.path().join("composer"), "owner draft").unwrap();
    assert!(fixture.check_draft().is_err());
    let observed = fixture
        .temp
        .path()
        .join("sessions/beta/drafts/observation.json");
    let mut observation: Value =
        serde_json::from_slice(&fs::read(&observed).expect("draft observation")).unwrap();
    observation["unchanged_since"] = json!(1);
    fs::write(&observed, serde_json::to_vec(&observation).unwrap()).unwrap();
    fs::write(fixture.temp.path().join("capture-unavailable"), "").unwrap();
    assert_eq!(fixture.check_draft().unwrap_err().code(), "composer-unobservable");
    assert_eq!(
        fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
        "owner draft"
    );
    assert!(!observed.exists());
    assert!(!fixture.temp.path().join("submissions").exists());
}

#[tokio::test]
async fn zero_bound_keeps_owner_draft_ineligible() {
    let lock = GlobalStateLock::new();
    let _bound = EnvGuard::set(&lock, "AGENT_SESSION_STALE_DRAFT_SECONDS", "0");
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let fixture = WakeFixture::new(agent).await;
        let draft = "owner draft";
        fs::write(fixture.temp.path().join("composer"), draft).unwrap();
        let record = load_session_record(&fixture.state.context, "beta").unwrap();
        assert!(
            !crate::send_guard::drafts::observe_at(
                &fixture.state.context,
                &record,
                Some(draft),
                600,
                1
            )
            .unwrap()
        );
        assert_eq!(fixture.check_draft().unwrap_err().code(), "composer-not-empty");
        assert_eq!(
            fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
            draft
        );
        assert!(
            !fixture
                .temp
                .path()
                .join("sessions/beta/drafts/observation.json")
                .exists()
        );
        assert!(!fixture.temp.path().join("submissions").exists());
        assert!(
            !fixture
                .temp
                .path()
                .join("sessions/beta/drafts/saved")
                .exists()
        );
    }
}

#[tokio::test]
async fn full_draft_store_refuses_before_cleanup_keys() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Codex).await;
    fs::write(fixture.temp.path().join("composer"), "owner draft").unwrap();
    assert!(fixture.check_draft().is_err());
    let root = fixture.temp.path().join("sessions/beta/drafts");
    let observed = root.join("observation.json");
    let mut observation: Value = serde_json::from_slice(&fs::read(&observed).unwrap()).unwrap();
    observation["unchanged_since"] = json!(1);
    fs::write(&observed, serde_json::to_vec(&observation).unwrap()).unwrap();
    fs::create_dir(root.join("saved")).unwrap();
    for _ in 0..128 {
        let id = uuid::Uuid::new_v4().to_string();
        let saved = json!({"schema_version":"agent-session.saved-draft.v1", "event":"stale_draft_stashed", "draft_id":id,
            "timestamp":"2000-01-01T00:00:00Z", "session_incarnation":"modeled-beta", "text":"prior draft", "cleared":true});
        fs::write(
            root.join("saved").join(format!("{id}.json")),
            serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();
    }
    assert!(fixture.check_draft().is_err());
    assert_eq!(
        fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
        "owner draft"
    );
    assert!(!fixture.temp.path().join("submissions").exists());
    let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
    assert!(
        calls
            .lines()
            .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
            .all(|args| args[0] != "send-keys")
    );
}

#[tokio::test]
async fn changed_draft_after_stash_is_never_erased_or_submitted() {
    let _lock = GlobalStateLock::new();
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let fixture = WakeFixture::new(agent).await;
        fs::write(fixture.temp.path().join("composer"), "owner draft").unwrap();
        assert!(fixture.check_draft().is_err());
        let observed = fixture
            .temp
            .path()
            .join("sessions/beta/drafts/observation.json");
        let mut observation: Value = serde_json::from_slice(&fs::read(&observed).unwrap()).unwrap();
        observation["unchanged_since"] = json!(1);
        fs::write(&observed, serde_json::to_vec(&observation).unwrap()).unwrap();
        fs::write(fixture.temp.path().join("edit-after-stash"), "").unwrap();
        assert!(fixture.check_draft().is_err());
        assert_eq!(
            fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
            "owner  draft"
        );
        assert!(!fixture.temp.path().join("submissions").exists());
        let calls = fs::read_to_string(fixture.temp.path().join("calls")).unwrap();
        assert!(
            calls
                .lines()
                .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
                .all(|args| args[0] != "send-keys")
        );
        let record = load_session_record(&fixture.state.context, "beta").unwrap();
        let saved = crate::send_guard::drafts::list(&fixture.state.context, &record).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].metadata(&record.id)["cleared"], false);
    }
}

#[tokio::test]
async fn direct_reply_and_guarded_send_share_stale_draft_admission() {
    let _lock = GlobalStateLock::new();
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        for direct in [true, false] {
            let fixture = WakeFixture::new(agent).await;
            let draft = "owner draft";
            fs::write(fixture.temp.path().join("composer"), draft).unwrap();
            fs::write(
                fixture.temp.path().join("cursor-x"),
                (2 + draft.chars().count()).to_string(),
            )
            .unwrap();
            let record = load_session_record(&fixture.state.context, "beta").unwrap();
            let args = crate::send_guard::GuardArgs {
                require_empty_composer: true,
                ..Default::default()
            };
            let check = || {
                if direct {
                    // Same cleanup budget as the guarded branch below: the fixture
                    // spawns a process per tmux call, so the shortened test default
                    // would measure host speed instead of the shared admission.
                    crate::send_guard::require_empty_composer_within(
                        &fixture.state.context,
                        &record,
                        &fixture.state.tmux_bin,
                        Duration::from_secs(10),
                    )
                } else {
                    crate::send_guard::Admission {
                        stopped_idle: &Default::default(),
                        context: &fixture.state.context,
                        record: &record,
                        args: &args,
                        tmux_bin: &fixture.state.tmux_bin,
                        verify_composer: true,
                        deadline: Instant::now() + Duration::from_secs(10),
                    }
                    .check(None, "admission")
                }
            };
            let refusal = check().expect_err("fresh composer must refuse before stashing");
            assert_eq!(
                refusal.code(),
                if direct {
                    "composer-not-empty"
                } else {
                    "send-composer-not-empty"
                },
                "{refusal:?}"
            );
            let observed = fixture
                .temp
                .path()
                .join("sessions/beta/drafts/observation.json");
            let mut observation: Value =
                serde_json::from_slice(&fs::read(&observed).unwrap()).unwrap();
            observation["unchanged_since"] = json!(1);
            fs::write(&observed, serde_json::to_vec(&observation).unwrap()).unwrap();
            check().expect("stale draft cleared at existing admission boundary");
            assert_eq!(
                fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
                ""
            );
            assert!(!fixture.temp.path().join("submissions").exists());
            assert_eq!(
                crate::send_guard::drafts::list(&fixture.state.context, &record)
                    .unwrap()
                    .len(),
                1
            );
        }
    }
}

#[tokio::test]
async fn hidden_trailing_spaces_keep_the_composer_untouched() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Claude).await;
    let draft = "owner draft  ";
    fs::write(fixture.temp.path().join("composer"), draft.trim_end()).unwrap();
    assert!(fixture.check_draft().is_err());
    let observed = fixture
        .temp
        .path()
        .join("sessions/beta/drafts/observation.json");
    let mut observation: Value = serde_json::from_slice(&fs::read(&observed).unwrap()).unwrap();
    observation["unchanged_since"] = json!(1);
    fs::write(&observed, serde_json::to_vec(&observation).unwrap()).unwrap();
    fs::write(fixture.temp.path().join("composer"), draft).unwrap();
    assert!(fixture.check_draft().is_err());
    assert_eq!(
        fs::read_to_string(fixture.temp.path().join("composer")).unwrap(),
        draft
    );
    assert!(!fixture.temp.path().join("submissions").exists());
}

#[tokio::test]
async fn default_bound_requires_ten_minutes_and_same_runtime() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Codex).await;
    let mut record = load_session_record(&fixture.state.context, "beta").unwrap();
    let bound = crate::send_guard::drafts::DEFAULT_BOUND;
    assert!(
        !crate::send_guard::drafts::observe_at(
            &fixture.state.context,
            &record,
            Some("draft"),
            bound,
            1000
        )
        .unwrap()
    );
    assert!(
        !crate::send_guard::drafts::observe_at(
            &fixture.state.context,
            &record,
            Some("draft"),
            bound,
            1600
        )
        .unwrap()
    );
    assert!(
        crate::send_guard::drafts::observe_at(
            &fixture.state.context,
            &record,
            Some("draft"),
            bound,
            1601
        )
        .unwrap()
    );
    record.runtime.as_mut().unwrap().launch_id = "replacement-runtime".to_string();
    assert!(
        !crate::send_guard::drafts::observe_at(
            &fixture.state.context,
            &record,
            Some("draft"),
            bound,
            1602
        )
        .unwrap()
    );
}

fn pending_fixture(fixture: &WakeFixture) {
    let draft = "pending draft";
    fs::write(fixture.temp.path().join("composer"), draft).unwrap();
    let context = &fixture.state.context;
    let record = load_session_record(context, "beta").unwrap();
    crate::send_guard::drafts::observe_at(context, &record, Some(draft), 1, 0).unwrap();
}

#[tokio::test]
async fn failed_clear_reuses_one_saved_draft_across_reopen_and_at_capacity() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Codex).await;
    pending_fixture(&fixture);
    let dir = fixture.temp.path();
    let root = dir.join("sessions/beta/drafts");
    let saved = root.join("saved");
    fs::write(dir.join("ignore-clear"), "").unwrap();
    let latest = || -> Value {
        serde_json::from_slice(&fs::read(root.join("latest.json")).unwrap()).unwrap()
    };
    assert_eq!(
        fixture.check_draft().unwrap_err().code(),
        "composer-not-empty"
    );
    let initial = latest();
    let id = initial["draft_id"].as_str().unwrap();
    let path = saved.join(format!("{id}.json"));
    let mut copy: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(copy["text"], "pending draft");
    assert_eq!(copy["cleared"], false);
    let reopened = state(dir, Some(TOKEN), fixture.state.tmux_bin.clone());
    let check = || {
        let record = load_session_record(&reopened.context, "beta").unwrap();
        crate::send_guard::require_empty_composer(&reopened.context, &record, &reopened.tmux_bin)
    };
    for _ in 0..3 {
        assert_eq!(check().unwrap_err().code(), "composer-not-empty");
        assert_eq!(fs::read_dir(&saved).unwrap().count(), 1);
        assert_eq!(latest(), initial);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            copy
        );
        assert_eq!(
            fs::read_to_string(dir.join("composer")).unwrap(),
            "pending draft"
        );
        assert!(!dir.join("submissions").exists());
    }
    // The pending record already occupies the last slot.
    for _ in 1..128 {
        let mut other = copy.clone();
        let other_id = uuid::Uuid::new_v4().to_string();
        other["draft_id"] = json!(other_id);
        fs::write(saved.join(format!("{other_id}.json")), other.to_string()).unwrap();
    }
    fs::remove_file(dir.join("ignore-clear")).unwrap();
    check().unwrap();
    copy["cleared"] = json!(true);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        copy
    );
    assert_eq!(latest()["draft_id"], id);
    assert_eq!(latest()["cleared"], true);
    assert_eq!(fs::read_dir(saved).unwrap().count(), 128);
    assert!(!root.join("observation.json").exists());
    assert_eq!(fs::read_to_string(dir.join("composer")).unwrap(), "");
    assert!(!dir.join("submissions").exists());
}

#[tokio::test]
async fn failed_saved_directory_sync_blocks_retry_keys_until_recovery() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Codex).await;
    pending_fixture(&fixture);
    let dir = fixture.temp.path();
    let root = dir.join("sessions/beta/drafts");
    let saved = root.join("saved");
    let refuse = || {
        crate::send_guard::drafts::FAIL_NEXT_SAVED_SYNC.set(true);
        assert_eq!(
            fixture.check_draft().unwrap_err().code(),
            "draft-store-unavailable"
        );
        fixture.assert_no_input("pending draft");
        assert!(!root.join("latest.json").exists());
        assert_eq!(fs::read_dir(&saved).unwrap().count(), 1);
    };
    refuse();
    let path = fs::read_dir(&saved).unwrap().next().unwrap().unwrap().path();
    let bytes = fs::read(&path).unwrap();
    let mut expected: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(expected["text"], "pending draft");
    assert_eq!(expected["cleared"], false);

    refuse();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fixture.check_draft().unwrap();
    expected["cleared"] = json!(true);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        expected
    );
    assert_eq!(fs::read_dir(saved).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(dir.join("composer")).unwrap(), "");
    assert!(!dir.join("submissions").exists());
}

#[tokio::test]
async fn interrupted_projection_reuses_saved_record_and_discard_resets_age() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Codex).await;
    pending_fixture(&fixture);
    let root = fixture.temp.path().join("sessions/beta/drafts");
    let latest = root.join("latest.json");
    fs::create_dir(&latest).unwrap();
    assert_eq!(
        fixture.check_draft().unwrap_err().code(),
        "draft-store-unavailable"
    );
    fixture.assert_no_input("pending draft");
    let context = &fixture.state.context;
    let record = load_session_record(context, "beta").unwrap();
    let list = || crate::send_guard::drafts::list(context, &record).unwrap();
    let first = list();
    assert_eq!(first.len(), 1);
    let meta = first[0].metadata("beta");
    fs::remove_dir(&latest).unwrap();
    fs::write(fixture.temp.path().join("ignore-clear"), "").unwrap();
    assert_eq!(
        fixture.check_draft().unwrap_err().code(),
        "composer-not-empty"
    );
    assert_eq!(list().len(), 1);
    assert_eq!(list()[0].metadata("beta"), meta);
    crate::send_guard::drafts::discard(context, &record, meta["draft_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        fixture.check_draft().unwrap_err().code(),
        "composer-not-empty"
    );
    assert!(list().is_empty());
}

#[tokio::test]
async fn changed_saved_copy_blocks_keys_and_a_new_observation_gets_its_own_id() {
    let _lock = GlobalStateLock::new();
    let fixture = WakeFixture::new(AgentKind::Codex).await;
    pending_fixture(&fixture);
    let root = fixture.temp.path().join("sessions/beta/drafts");
    fs::create_dir(root.join("latest.json")).unwrap();
    assert!(fixture.check_draft().is_err());
    fs::remove_dir(root.join("latest.json")).unwrap();
    let path = fs::read_dir(root.join("saved"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let copy = fs::read(&path).unwrap();
    let mut different: Value = serde_json::from_slice(&copy).unwrap();
    different["text"] = json!("other draft");
    fs::write(&path, different.to_string()).unwrap();
    assert_eq!(
        fixture.check_draft().unwrap_err().code(),
        "draft-store-unavailable"
    );
    fixture.assert_no_input("pending draft");
    fs::write(&path, &copy).unwrap();
    fs::write(fixture.temp.path().join("composer"), "").unwrap();
    fixture.check_draft().unwrap();
    pending_fixture(&fixture);
    fixture.check_draft().unwrap();
    assert_eq!(fs::read_dir(root.join("saved")).unwrap().count(), 2);
    assert_eq!(fs::read(path).unwrap(), copy);
}
