//! Drive the daemon reconnect fence and both CLI admissions on the same record.
use super::*;
use crate::daemon_teardown::{Daemon, TmuxGroups};
use pretty_assertions::assert_eq;

fn source(f: &Fixture) -> Value {
    serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap()
}

fn save(f: &Fixture, record: &Value) {
    fs::write(f.record_path("source"), record.to_string()).unwrap();
}

fn stopped_broker(f: &Fixture, launch_id: &str) {
    crate::coordination::write_private_json(
        &f.state.join("coordination/registry.json"),
        &json!({
            "schema_version":"agent-session.coordination-registry.v1",
            "brokers":{"source":{
                "session_id":"source", "incarnation":launch_id, "generation":1,
                "state":"stopped", "capability_digest":"",
                "heartbeat_at":"2026-01-01T00:00:00Z", "heartbeat_epoch":1
            }}
        }),
    );
}

async fn disconnect(f: &Fixture) -> crate::cli::TestProcessGroup {
    let pane = crate::cli::spawn_test_process_group();
    let mut record = source(f);
    record
        .as_object_mut()
        .unwrap()
        .remove("tmux_runtime_never_launched");
    record["delete_tmux_identity"] = json!({
        "launch_id":"source-runtime", "session_id":"$7", "pane_id":"%7",
        "pane_pid":pane.pid(), "process_group_id":pane.pid()
    });
    record["runtime"]["kind"] = json!("codex_app_server");
    record["runtime"]["codex_app_server_protocol"] = json!("v2");
    for key in ["proxy", "thread_handoff", "thread_attached"] {
        record["runtime"][format!("codex_app_server_{key}")] = json!(f.tmp.path().join(key));
    }
    let (_dir, socket) = nils_test_support::short_socket_path("control.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    record["runtime"]["codex_app_server_socket"] = json!(socket);
    record["codex_account_binding"]["state"] = json!("pending");
    record["codex_account_binding"]
        .as_object_mut()
        .unwrap()
        .remove("applied_runtime_id");
    save(f, &record);
    let broker = f.tmp.path().join("control-broker");
    executable(
        &broker,
        r#"#!/bin/sh
[ "$1" = resolve ] || exit 64
echo '{"schema_version":"agent-session.codex-auth-broker.v1","account":"original","access_token":"fixture","chatgpt_account_id":"fixture"}'
"#,
    );
    executable(
        &f.tmux,
        "#!/bin/sh\nif [ \"$1\" = list-windows ]; then printf 'hs-claude-source\\t100\\n'; fi\nexit 0\n",
    );
    let tmux = TmuxGroups::new(f.tmp.path(), &f.tmux);
    let mut command = crate::serve_fixture::command(
        f.tmp.path(),
        nils_test_support::bin::resolve("agent-session"),
        &f.state,
        &tmux.bin,
        |cmd| {
            cmd.args(["--bind", "127.0.0.1:0"]).env(
                "AGENT_SESSION_CODEX_ACCOUNT_BROKER",
                json!([broker]).to_string(),
            );
        },
    );
    let daemon = Daemon::spawn(&mut command, tmux);
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        use futures_util::{SinkExt, StreamExt};
        let (stream, _) = listener.accept().await.unwrap();
        let mut control = tokio_tungstenite::accept_async(stream).await.unwrap();
        for method in ["initialize", "initialized", "account/login/start"] {
            let message = control.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_eq!(request["method"], method);
            if method != "initialized" {
                let result = if method == "initialize" {
                    json!({})
                } else {
                    json!({"type":"chatgptAuthTokens"})
                };
                control
                    .send(
                        json!({"id":request["id"], "result":result})
                            .to_string()
                            .into(),
                    )
                    .await
                    .unwrap();
            }
        }
        // Thread discovery follows durable account application.
        let request = control.next().await.unwrap().unwrap();
        let request: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
        assert_eq!(request["method"], "thread/loaded/list");
        assert!(!daemon.exited().unwrap());
        assert_eq!(source(f)["codex_account_binding"]["state"], "bound");
        assert_eq!(
            source(f)["codex_account_binding"]["applied_runtime_id"],
            "source-runtime"
        );
        // Close the bound connection while tmux still reports a live pane.
        // The same daemon must attempt reconnect without launching a runtime.
        drop(control);
        listener.accept().await.unwrap();
    })
    .await
    .expect("control must bind and reconnect");
    drop(daemon);
    stopped_broker(f, "source-runtime");
    let pending = source(f);
    assert_eq!(pending["runtime"]["launch_id"], "source-runtime");
    assert_eq!(pending["codex_account_binding"]["state"], "pending");
    assert_eq!(pending["codex_account_binding"]["revision"], 1);
    assert!(pending["codex_account_binding"]["applied_runtime_id"].is_null());
    assert_eq!(
        pending["codex_account_binding"]["selected_account"],
        "original"
    );
    pane
}

#[tokio::test]
async fn stopped_after_control_loss_checks_and_starts_with_original_account() {
    let f = fixture();
    let pane = disconnect(&f).await;
    drop(pane);
    crate::cli::fake_tmux(f.tmp.path());
    let before = deleted_source::snapshot(&f.state);
    let checked = run(&f, &["--check-resume"]);
    assert_eq!(checked.code, 0, "{}", checked.stdout_text());
    assert_eq!(checked.stdout_json()["data"]["account"], "original");
    assert_eq!(deleted_source::snapshot(&f.state), before);
    let started = run(&f, &["--id", "replacement"]);
    assert_eq!(started.code, 0, "{}", started.stdout_text());
    let created: Value =
        serde_json::from_slice(&fs::read(f.record_path("replacement")).unwrap()).unwrap();
    assert_eq!(
        created["codex_account_binding"]["selected_account"],
        "original"
    );
    assert_eq!(created["provider_resume"]["session_id"], CONVERSATION);
}

#[test]
fn conflicting_application_markers_refuse_even_with_matching_reconnect_proof() {
    let f = fixture();
    let mut pending = source(&f);
    let binding = &mut pending["codex_account_binding"];
    binding["state"] = json!("pending");
    binding
        .as_object_mut()
        .unwrap()
        .remove("applied_runtime_id");
    binding["reconnect_from"] = json!({
        "account":"original", "revision":1, "launch_id":"source-runtime"
    });
    save(&f, &pending);
    assert_eq!(run(&f, &["--check-resume"]).code, 0);
    for (field, value) in [
        ("failure_reason", "failed"),
        ("applied_runtime_id", "source-runtime"),
    ] {
        let mut record = pending.clone();
        record["codex_account_binding"][field] = json!(value);
        save(&f, &record);
        let before = deleted_source::snapshot(&f.state);
        for args in [
            &["--check-resume", "--account", "original"][..],
            &["--account", "original"],
        ] {
            let error = &run(&f, args).stdout_json()["error"];
            assert_eq!(error["code"], "resume-source-unknown", "{field}");
            assert_eq!(
                error["details"],
                json!({"session_created":false,"safe_to_retry":false})
            );
            assert_eq!(deleted_source::snapshot(&f.state), before);
        }
    }
}

#[test]
fn pending_without_applied_proof_requires_existing_session_resume() {
    let f = fixture();
    let mut record = source(&f);
    let binding = &mut record["codex_account_binding"];
    binding["state"] = json!("pending");
    binding
        .as_object_mut()
        .unwrap()
        .remove("applied_runtime_id");
    save(&f, &record);
    for args in [
        &["--check-resume", "--account", "original"][..],
        &["--account", "original"],
    ] {
        let error = run(&f, args).stdout_json()["error"].clone();
        assert_eq!(error["code"], "resume-source-unknown");
        assert_eq!(error["details"]["reason"], "codex-binding-unproven");
        assert!(
            error["message"].as_str().unwrap().contains("binding"),
            "{error}"
        );
        assert!(
            error["hint"].as_str().unwrap().contains(&format!(
                "{} resume source",
                nils_common::session_binary::NAME
            )),
            "{error}"
        );
    }
}

fn refused(f: &Fixture, expected: &str) {
    let before = deleted_source::snapshot(&f.state);
    for args in [
        &["--check-resume", "--account", "original"][..],
        &["--account", "original", "--id", "blocked"],
    ] {
        let out = run(f, args);
        assert_eq!(
            out.stdout_json()["error"]["code"],
            expected,
            "{}",
            out.stdout_text()
        );
        assert_eq!(deleted_source::snapshot(&f.state), before);
    }
}

#[tokio::test]
async fn reconnect_proof_does_not_override_live_process_or_account_changes() {
    let f = fixture();
    let pane = disconnect(&f).await;
    refused(&f, "resume-source-live");
    executable(
        &f.tmux,
        "#!/bin/sh\nprintf 'no server running on fixture\\n' >&2\nexit 1\n",
    );
    assert!(pane.is_running());
    refused(&f, "resume-source-unknown");
    drop(pane);
    let pending = source(&f);
    let checked = run(&f, &["--check-resume"]);
    assert_eq!(checked.code, 0, "{}", checked.stdout_text());

    // A record that lost the application proof is indistinguishable from
    // a never-applied account, even with complete evidence of exit.
    let mut unproven = pending.clone();
    unproven["codex_account_binding"]
        .as_object_mut()
        .unwrap()
        .remove("reconnect_from");
    save(&f, &unproven);
    let error = run(&f, &["--check-resume"]).stdout_json()["error"].clone();
    assert_eq!(error["details"]["reason"], "codex-binding-unproven");
    refused(&f, "resume-source-unknown");

    // The preceding successful preflight cannot authorize a later start.
    for case in [
        "queued",
        "applying",
        "failed",
        "binding-failed",
        "account",
        "revision",
        "runtime",
    ] {
        let mut changed = pending.clone();
        match case {
            "queued" | "applying" | "failed" => {
                changed["codex_account_next"] = json!({
                    "schema_version":"agent-session.codex-account-next.v1",
                    "account":"other", "revision":2, "state":case, "updated_at":"2026-01-01T00:00:00Z"
                });
            }
            "binding-failed" => changed["codex_account_binding"]["state"] = json!("failed"),
            "account" => changed["codex_account_binding"]["selected_account"] = json!("other"),
            "revision" => changed["codex_account_binding"]["revision"] = json!(2),
            "runtime" => {
                stopped_broker(&f, "replacement");
                changed["runtime"]["launch_id"] = json!("replacement");
                changed["delete_tmux_identity"]["launch_id"] = json!("replacement");
            }
            _ => unreachable!(),
        }
        save(&f, &changed);
        refused(&f, "resume-source-unknown");
    }
}
