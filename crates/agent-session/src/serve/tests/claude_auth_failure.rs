//! Only this unit-test router accepts a synthetic StopFailure. It never listens
//! on a socket and the request cannot select a session or supply hook data.
use super::*;
use crate::cli::{AccountCommand, Cli, Command};
use clap::Parser;
use pretty_assertions::assert_eq;

const INJECT: &str = "/test/claude-auth-failure";

fn incident_router(st: Arc<ServeState>, record: &SessionRecord) -> Router {
    let id = record.id.clone();
    let launch = record.runtime.as_ref().unwrap().launch_id.clone();
    router(st.clone()).route(
        INJECT,
        axum::routing::post(move || {
            crate::activity::ingest_provider_hook_input(
                &st.context,
                crate::AgentKind::Claude,
                None,
                crate::activity::ProviderHookInput {
                    id: &id,
                    runtime_id: &launch,
                    payload: br#"{"hook_event_name":"StopFailure","error":"authentication_failed","session_id":"resume-session-id"}"#,
                    attention_authority: None,
                },
            )
            .unwrap();
            std::future::ready(StatusCode::NO_CONTENT)
        }),
    )
}

async fn inject(app: Router) -> StatusCode {
    app.oneshot(post_json(INJECT, Some(TOKEN), json!({})))
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn default_daemon_rejects_injection() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(tmp.path(), Some(TOKEN), minimal_tmux(tmp.path()));
    assert_eq!(inject(router(st)).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn diagnose_and_refuse_same_account_without_publication() {
    let lock = GlobalStateLock::new();
    let (tmp, _runtime) = short_runtime_tempdir(&lock);
    let root = tmp.path().canonicalize().unwrap();
    let (st, _broker, record, _probe) = idle_account_fixture(&lock, &root);
    // The underlying synthetic broker offers materialization only.
    let argv = json!([root.join("claude-broker")]).to_string();
    let _compatible = EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER", &argv);
    let context = &st.context;
    let launch = &record.runtime.as_ref().unwrap().launch_id;
    assert!(crate::auth_incident::view(context, &record).is_none());
    assert_eq!(
        inject(incident_router(st.clone(), &record)).await,
        StatusCode::NO_CONTENT
    );
    crate::auth_incident::tick(
        context,
        &record,
        &st.tmux_bin,
        MACHINE,
        &mut crate::auth_incident::TerminalObservation::Absent,
    )
    .unwrap();
    let incident = crate::auth_incident::view(context, &record).unwrap();
    assert_eq!(
        incident.source,
        crate::auth_incident::AuthSource::ClaudeStopFailure
    );
    assert_eq!(incident.status, "auth_failed");
    assert_eq!(&incident.runtime_incarnation, launch);
    let Command::Diagnose(args) =
        Cli::parse_from(["agent-session", "diagnose", "--format", "json"]).command
    else {
        unreachable!()
    };
    let bundle = serde_json::to_value(crate::diagnose::build(context, &args).unwrap()).unwrap();
    let correlation = format!("sha256:{}", incident.incident_id);
    assert!(
        bundle["observation"]["recent"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| {
                event["code"] == "auth-owner-unavailable" && event["correlation"] == correlation
            }),
        "{bundle}"
    );

    let Command::Account(account) = Cli::parse_from([
        "agent-session",
        "account",
        "switch",
        &record.id,
        "--account",
        "alpha",
        "--expected-incarnation",
        launch,
    ])
    .command
    else {
        unreachable!()
    };
    let AccountCommand::Switch(args) = account.command else {
        unreachable!()
    };
    let error = crate::session_account::switch(
        context,
        &args.id,
        &args.account,
        args.expected_incarnation.as_deref(),
        &st.tmux_bin,
    )
    .expect_err("quarantined recheck must refuse");
    assert_eq!(error.code(), "claude-account-recheck-refused");
    let details = error.details().unwrap();
    assert_eq!(details["reason"], "runtime_adoption_required");
    assert_eq!(details["state"], "provider_verification_required");
    assert_eq!(details.get("last_published_at"), Some(&Value::Null));
    assert_eq!(details["restart_performed"], false);
    let current = load_session_record(context, &record.id).unwrap();
    assert_eq!(&current.runtime.as_ref().unwrap().launch_id, launch);
    let refusal =
        crate::auth_incident::recovery::ensure_input_allowed(context, &current).unwrap_err();
    assert_eq!(refusal.code(), "auth-quarantined");
}
