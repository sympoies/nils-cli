use crate::{CliContext, SessionRecord, activity, codex_app_server};

pub(super) fn fenced_eligible(
    context: &CliContext,
    record: &SessionRecord,
    fence: &super::CoordinationNotificationFence,
) -> bool {
    record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str())
        == Some(fence.candidate.target_incarnation.as_str())
        && codex_app_server::runtime_is_supported(record)
        && activity::state_for_view(context, record)
            .is_some_and(|state| eligible(context, record, &state))
}

pub(super) fn precheck(
    context: &CliContext,
    record: &SessionRecord,
    notification: bool,
) -> Result<(), crate::CliError> {
    if notification
        && activity::state_for_view(context, record).is_some_and(|state| {
            (state.phase == activity::TurnPhase::Unknown
                || activity::codex_notification_maybe_idle(&state))
                && !eligible(context, record, &state)
        })
    {
        return Err(crate::CliError::data(
            "coordination-notification-superseded",
            "notification idle eligibility is unproven",
            None,
        ));
    }
    Ok(())
}

/// A quiet hint never grants input. Unknown candidates must prove the exact
/// bound provider conversation idle before the existing notification fence.
/// Called only on the blocking worker while its session-record lock is held.
pub(super) fn eligible(
    context: &CliContext,
    record: &SessionRecord,
    state: &activity::TurnState,
) -> bool {
    if state.phase == activity::TurnPhase::Waiting {
        return true;
    }
    if !activity::codex_notification_maybe_idle(state)
        || !codex_app_server::runtime_is_supported(record)
    {
        return false;
    }
    let Some(resume) = record
        .provider_resume
        .as_ref()
        .filter(|resume| resume.provider == "codex")
    else {
        return false;
    };
    // Resume emits no new turn completion. A retained last turn must not keep
    // startup stuck after the exact bound conversation is observed idle.
    let startup = state.phase == activity::TurnPhase::Starting
        || (state.phase == activity::TurnPhase::Unknown
            && state
                .diagnostic
                .as_ref()
                .is_some_and(|diagnostic| diagnostic.reason == "codex_startup_idle_unverified"));
    let probed = if startup {
        codex_app_server::probe_idle_conversation(context, record, Some(&resume.session_id))
    } else {
        codex_app_server::idle_probe::probe_idle_conversation_for_notification(
            context,
            record,
            &resume.session_id,
            None,
        )
    };
    if !probed.is_ok_and(|thread| thread == resume.session_id) {
        return false;
    }
    !startup || activity::settle_starting(context, record, Some(state.revision)).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn quiet_candidate_requires_native_idle_and_never_sends_input() {
        for (candidate, status) in [
            ("starting", "idle"),
            ("starting", "active"),
            ("unverified", "idle"),
            ("unverified", "active"),
            ("quiet", "idle"),
            ("quiet", "active"),
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let context = CliContext {
                state_dir: tmp.path().join("state"),
                host: None,
            };
            let cwd = tmp.path().join("repo");
            std::fs::create_dir(&cwd).unwrap();
            let mut created = crate::create_record(crate::RecordRequest {
                context: &context,
                agent: crate::cli::AgentKind::Codex,
                mode: "interactive",
                coordination_mode: crate::cli::CoordinationMode::Advisory,
                title: None,
                title_state: None,
                explicit_id: Some("quiet-probe"),
                cwd: &cwd,
                prompt: None,
                log_file_name: None,
                agent_args: vec![],
                agent_bin: None,
                provider_resume: Some(crate::ProviderResume {
                    provider: "codex".into(),
                    session_id: "session-1".into(),
                    captured_at: "2000-01-01T00:00:00Z".into(),
                    capture_method: "test".into(),
                    resume_args: vec![],
                    extra: BTreeMap::new(),
                }),
            })
            .unwrap();
            created.release_lifecycle_lock();
            let (_socket_dir, socket) = nils_test_support::short_socket_path("quiet-probe.sock");
            let runtime = created.record.runtime.as_mut().unwrap();
            runtime.kind = codex_app_server::RUNTIME_KIND.into();
            runtime.extra.insert(
                codex_app_server::PROTOCOL_KEY.into(),
                json!(codex_app_server::PROTOCOL_VERSION),
            );
            for (key, path) in [
                (codex_app_server::SOCKET_KEY, socket.clone()),
                (codex_app_server::PROXY_KEY, tmp.path().join("proxy")),
                (
                    codex_app_server::THREAD_HANDOFF_KEY,
                    tmp.path().join("handoff"),
                ),
                (
                    codex_app_server::THREAD_ATTACHED_KEY,
                    tmp.path().join("attached"),
                ),
            ] {
                runtime.extra.insert(key.into(), json!(path));
            }
            crate::write_session_record(&context, &created.record).unwrap();
            activity::activate_runtime(&context, &created.record).unwrap();
            let state = activity::activity_status(&context, &created.record.id)
                .unwrap()
                .turn_state;
            let mut value = serde_json::to_value(state).unwrap();
            if candidate == "quiet" {
                value["phase"] = json!("working");
                value["source"]["confidence"] = json!("inferred");
                value["diagnostic"] = json!({
                    "reason":"codex_progress_quiet", "quiet_threshold_seconds":300,
                    "quiet_since":"2000-01-01T00:00:00Z", "quiet_signal":"current_turn.last_progress_at"
                });
            }
            if candidate == "unverified" {
                value["phase"] = json!("unknown");
                value["source"]["confidence"] = json!("inferred");
                value["diagnostic"] = json!({"reason":"codex_startup_idle_unverified"});
            }
            let state = serde_json::from_value(value).unwrap();
            assert!(activity::codex_notification_maybe_idle(&state));
            let listener = tokio::net::UnixListener::bind(socket).unwrap();
            let peer = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let mut methods = Vec::new();
                while let Some(Ok(message)) = ws.next().await {
                    let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                    let method = request["method"].as_str().unwrap();
                    if method == "initialized" {
                        continue;
                    }
                    methods.push(method.to_string());
                    let result = match method {
                        "initialize" => json!({}),
                        "thread/loaded/list" => json!({"data":["session-1"],"nextCursor":null}),
                        "thread/read" => {
                            assert_eq!(request["params"]["includeTurns"], false);
                            json!({"thread":{"id":"session-1","status":{"type":status}}})
                        }
                        _ => panic!("unexpected side effect: {method}"),
                    };
                    ws.send(tokio_tungstenite::tungstenite::Message::Text(
                        json!({"id":request["id"],"result":result})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
                    if method == "thread/read" {
                        break;
                    }
                }
                methods
            });
            let admitted =
                tokio::task::spawn_blocking(move || eligible(&context, &created.record, &state))
                    .await
                    .unwrap();
            assert_eq!(admitted, status == "idle");
            assert_eq!(
                peer.await.unwrap(),
                ["initialize", "thread/loaded/list", "thread/read"]
            );
        }
    }

    #[tokio::test]
    async fn quiet_candidate_admits_system_error_and_refuses_open_tool_call() {
        for (candidate, status, open_tool, expected) in [
            ("quiet", "systemError", false, true),
            ("starting", "systemError", false, false),
            ("unverified", "systemError", false, false),
            ("quiet", "idle", true, false),
            ("quiet", "systemError", true, false),
        ] {
            let tmp = tempfile::TempDir::new().unwrap();
            let context = CliContext {
                state_dir: tmp.path().join("state"),
                host: None,
            };
            let cwd = tmp.path().join("repo");
            std::fs::create_dir(&cwd).unwrap();
            let mut created = crate::create_record(crate::RecordRequest {
                context: &context,
                agent: crate::cli::AgentKind::Codex,
                mode: "interactive",
                coordination_mode: crate::cli::CoordinationMode::Advisory,
                title: None,
                title_state: None,
                explicit_id: Some("quiet-probe-ext"),
                cwd: &cwd,
                prompt: None,
                log_file_name: None,
                agent_args: vec![],
                agent_bin: None,
                provider_resume: Some(crate::ProviderResume {
                    provider: "codex".into(),
                    session_id: "session-1".into(),
                    captured_at: "2000-01-01T00:00:00Z".into(),
                    capture_method: "test".into(),
                    resume_args: vec![],
                    extra: BTreeMap::new(),
                }),
            })
            .unwrap();
            created.release_lifecycle_lock();
            let (_socket_dir, socket) =
                nils_test_support::short_socket_path("quiet-probe-ext.sock");
            let runtime = created.record.runtime.as_mut().unwrap();
            runtime.kind = codex_app_server::RUNTIME_KIND.into();
            runtime.extra.insert(
                codex_app_server::PROTOCOL_KEY.into(),
                json!(codex_app_server::PROTOCOL_VERSION),
            );
            for (key, path) in [
                (codex_app_server::SOCKET_KEY, socket.clone()),
                (codex_app_server::PROXY_KEY, tmp.path().join("proxy")),
                (
                    codex_app_server::THREAD_HANDOFF_KEY,
                    tmp.path().join("handoff"),
                ),
                (
                    codex_app_server::THREAD_ATTACHED_KEY,
                    tmp.path().join("attached"),
                ),
            ] {
                runtime.extra.insert(key.into(), json!(path));
            }
            crate::write_session_record(&context, &created.record).unwrap();
            activity::activate_runtime(&context, &created.record).unwrap();
            let state = activity::activity_status(&context, &created.record.id)
                .unwrap()
                .turn_state;
            let mut value = serde_json::to_value(state).unwrap();
            if candidate == "quiet" {
                value["phase"] = json!("working");
                value["source"]["confidence"] = json!("inferred");
                value["current_turn"] = json!({
                    "provider_turn_id": "turn-1",
                    "started_at": "2000-01-01T00:00:00Z",
                    "last_progress_at": "2000-01-01T00:00:00Z",
                });
                if open_tool {
                    value["current_turn"]["in_flight_tool"] =
                        json!({"started_at": "2000-01-01T00:00:00Z"});
                }
                value["diagnostic"] = json!({
                    "reason":"codex_progress_quiet", "quiet_threshold_seconds":300,
                    "quiet_since":"2000-01-01T00:00:00Z", "quiet_signal":"current_turn.last_progress_at"
                });
            }
            if candidate == "unverified" {
                value["phase"] = json!("unknown");
                value["source"]["confidence"] = json!("inferred");
                value["diagnostic"] = json!({"reason":"codex_startup_idle_unverified"});
            }
            let state: activity::TurnState = serde_json::from_value(value).unwrap();
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let peer = (!open_tool).then(|| {
                tokio::spawn(async move {
                    let (stream, _) =
                        tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
                            .await
                            .expect("timed out waiting for probe connection")
                            .unwrap();
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(message)) = ws.next().await {
                        let request: Value =
                            serde_json::from_str(message.to_text().unwrap()).unwrap();
                        let method = request["method"].as_str().unwrap();
                        if method == "initialized" {
                            continue;
                        }
                        let result = match method {
                            "initialize" => json!({}),
                            "thread/loaded/list" => json!({"data":["session-1"],"nextCursor":null}),
                            "thread/read" => {
                                assert_eq!(request["params"]["includeTurns"], false);
                                json!({"thread":{"id":"session-1","status":{"type":status}}})
                            }
                            "thread/turns/list" if expected => {
                                json!({"data":[{"id":"turn-1","status":"failed"}]})
                            }
                            _ => panic!("unexpected side effect: {method}"),
                        };
                        ws.send(tokio_tungstenite::tungstenite::Message::Text(
                            json!({"id":request["id"],"result":result})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        if method == "thread/turns/list" || (method == "thread/read" && !expected) {
                            break;
                        }
                    }
                })
            });
            let admitted =
                tokio::task::spawn_blocking(move || eligible(&context, &created.record, &state))
                    .await
                    .unwrap();
            assert_eq!(
                admitted, expected,
                "candidate={candidate} status={status} open_tool={open_tool}"
            );
            if let Some(peer) = peer {
                tokio::time::timeout(std::time::Duration::from_secs(5), peer)
                    .await
                    .unwrap_or_else(|_| {
                        panic!("probe peer timed out for candidate={candidate} status={status}")
                    })
                    .unwrap();
            }
        }
    }
}
