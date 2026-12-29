use super::*;
use pretty_assertions::assert_eq;

fn enable(root: &Path) {
    fs::write(
        root.join("admission.json"),
        r#"{"require_claude_account":true}"#,
    )
    .unwrap();
}

#[tokio::test]
async fn claude_policy_preserves_selected_default_and_recorded_accounts() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    enable(root);
    let broker = claude_broker_fixture(&lock, root);
    for (id, selection, expected, source) in [
        ("explicit", Some("beta"), "beta", "explicit"),
        ("default", None, "alpha", "default_at_launch"),
        ("stopped", None, "beta", "explicit"),
    ] {
        let log = root.join(format!("{id}.log"));
        let (tmux, request) = if id == "stopped" {
            seed_bound_claude_session(root, id, root, expected);
            (
                resume_tmux(root, &log),
                post_json("/sessions/stopped/resume", Some(TOKEN), json!({})),
            )
        } else {
            let mut body = json!({"agent":"claude","id":id,"cwd":root});
            if let Some(account) = selection {
                body["account"] = json!(account);
            }
            (
                logging_tmux(root, &log),
                post_json("/sessions", Some(TOKEN), body),
            )
        };
        let (status, body) = call(router(state(root, Some(TOKEN), tmux)), request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let record = session_record_json(root, id);
        let binding = &record["claude_account_binding"];
        assert_eq!(binding["selected_account"], expected);
        assert_eq!(binding["selection_source"], source);
        assert_eq!(
            binding["applied_runtime_id"],
            record["runtime"]["launch_id"]
        );
        assert!(
            fs::read_to_string(log)
                .unwrap()
                .contains(&broker.config_dir(expected).display().to_string())
        );
    }
}

#[tokio::test]
async fn claude_policy_profile_refuses_before_readiness_probe() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    enable(root);
    let marker = root.join("called");
    let launcher = executable(
        &root.join("provider"),
        &format!(
            "#!/bin/sh\ntouch {}\n",
            shell_words::quote(&marker.to_string_lossy())
        ),
    );
    let log = root.join("tmux.log");
    let mut st = state(root, Some(TOKEN), logging_tmux(root, &log));
    Arc::get_mut(&mut st).unwrap().launch_profiles = AgentLaunchProfiles::from_json(
        &json!([{"id":"isolated","label":"Isolated","agent":"claude","agent_bin":launcher,"readiness_args":["--version"]}]).to_string()
    ).unwrap();
    let (status, body) = call(
        router(st),
        post_json(
            "/sessions",
            Some(TOKEN),
            json!({"agent":"claude","agent_profile":"isolated","cwd":root}),
        ),
    )
    .await;
    assert_eq!(body["error"]["code"], "claude-account-required", "{body}");
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!marker.exists());
    assert!(!log.exists());
}

#[tokio::test]
async fn claude_policy_history_resume() {
    unbound_import(true, None).await;
}

#[tokio::test]
async fn claude_policy_unbound_history_precedes_missing_profile() {
    unbound_import(true, Some("missing")).await;
}

#[tokio::test]
async fn claude_policy_provider_import() {
    unbound_import(false, None).await;
}

async fn unbound_import(history: bool, profile: Option<&str>) {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    enable(root);
    let broker = claude_broker_fixture(&lock, root);
    let config = root.join("config");
    let _config = EnvGuard::set(&lock, "CLAUDE_CONFIG_DIR", config.to_str().unwrap());
    let conversation = "fixture-conversation";
    write_claude_session_transcript(&config, "project", conversation, root);
    let log = root.join("tmux.log");
    let mut st = state(root, Some(TOKEN), logging_tmux(root, &log));
    Arc::get_mut(&mut st).unwrap().history_catalog = Arc::new(HistoryCatalog::new(
        vec![provider_history::HistorySource {
            provider: "claude".into(),
            agent_profile: profile.map(str::to_owned),
            root: config.join("projects"),
        }],
        provider_history::archive_root(root),
        provider_history::star_root(root),
    ));
    let id = provider_history::stable_history_id("claude", profile, conversation);
    let request = if history {
        post_json(
            &format!("/history/sessions/{id}/resume"),
            Some(TOKEN),
            json!({}),
        )
    } else {
        post_json(
            "/sessions",
            Some(TOKEN),
            json!({"agent":"claude","provider_resume_id":conversation}),
        )
    };
    let (status, body) = call(router(st), request).await;
    assert_eq!(body["error"]["code"], "claude-account-required", "{body}");
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        !root.join("sessions").exists()
            || fs::read_dir(root.join("sessions"))
                .unwrap()
                .next()
                .is_none()
    );
    assert!(!log.exists());
    assert!(!broker.log.exists());
}

#[tokio::test]
async fn claude_policy_broker_without_default_cannot_supply_an_implicit_account() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    enable(root);
    let broker = executable(
        &root.join("broker"),
        r#"#!/bin/sh
[ "$1" = list ] || exit 64
printf '%s\n' '{"schema_version":"agent-session.account-broker.v2","provider":"claude","accounts":[{"account":"fixture"}]}'
"#,
    );
    let _broker = EnvGuard::set(
        &lock,
        "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER",
        &json!([broker]).to_string(),
    );
    let log = root.join("tmux.log");
    let st = state(root, Some(TOKEN), logging_tmux(root, &log));
    let body = json!({"agent":"claude","id":"unbound","cwd":root});
    let (status, _) = call(
        router(st.clone()),
        post_json("/sessions", None, body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(router(st), post_json("/sessions", Some(TOKEN), body)).await;
    assert_eq!(body["error"]["code"], "claude-account-required", "{body}");
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!root.join("sessions/unbound").exists());
    assert!(!log.exists());
}

#[tokio::test]
async fn claude_policy_maintenance_retry_preserves_account_refusal() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    enable(root);
    seed_resumable_session(
        root,
        "stopped",
        "claude",
        "hs-claude-stopped",
        root,
        &["--resume", "resume-session-id"],
    );
    let log = root.join("tmux.log");
    let st = state(root, Some(TOKEN), resume_tmux(root, &log));
    let (status, preview) = call(
        router(st.clone()),
        get_auth(
            "/sessions/stopped/maintenance?operation=resume",
            Some(TOKEN),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let maintenance = &preview["data"]["maintenance"];
    let before = session_record_json(root, "stopped");
    let (status, body) = call(
        router(st),
        post_json(
            "/sessions/stopped/maintenance/actions",
            Some(TOKEN),
            json!({
                "operation":"resume","action":"retry_resume",
                "expected_session_incarnation":maintenance["session_incarnation"],
                "expected_session_generation":maintenance["session_generation"],
                "expected_preview_digest":maintenance["preview_digest"]
            }),
        ),
    )
    .await;
    assert_eq!(body["error"]["code"], "claude-account-required", "{body}");
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(session_record_json(root, "stopped"), before);
    assert!(
        !fs::read_to_string(log)
            .unwrap_or_default()
            .contains("new-session")
    );
}
