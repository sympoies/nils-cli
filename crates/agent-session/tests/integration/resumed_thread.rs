//! Fake tmux does not start the Codex app server or its account control loop.
use crate::cli::sha256_hex;
use nils_test_support::cmd::CmdOutput;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{fs, path::Path, thread, time::Duration};

pub(super) fn with_provider(
    state: &Path,
    session: &str,
    generation: u64,
    run: impl FnOnce() -> CmdOutput,
) -> CmdOutput {
    thread::scope(|scope| {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        scope.spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    tokio::select! {
                        _ = stopped => (),
                        _ = serve_resumed_thread(state, session, generation) => panic!("app server stopped early"),
                    }
                });
        });
        let output = run();
        drop(stop);
        output
    })
}

async fn serve_resumed_thread(state: &Path, session: &str, generation: u64) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let path = state.join("sessions").join(session).join("session.json");
    let read = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    while read()["runtime"]["generation"] != generation {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Wait for resume to release the record before applying the pending
    // account. Only the new launch may serve idle checks on its own socket.
    let record = {
        let lock = fs::File::open(state.join(format!("session-locks/{session}.lock"))).unwrap();
        lock.lock().unwrap();
        let mut record = read();
        assert_eq!(record["runtime"]["generation"], generation);
        if record["codex_account_binding"].is_object() {
            assert_eq!(record["codex_account_binding"]["state"], "pending");
            record["codex_account_binding"]["state"] = json!("bound");
            record["codex_account_binding"]["applied_runtime_id"] =
                record["runtime"]["launch_id"].clone();
            crate::coordination::write_private_json(&path, &record);
        }
        record
    };
    let runtime = &record["runtime"];
    let id = record["provider_resume"]["session_id"].as_str().unwrap();
    let listener =
        tokio::net::UnixListener::bind(runtime["codex_app_server_socket"].as_str().unwrap())
            .unwrap();
    fs::write(
        runtime["codex_app_server_thread_attached"]
            .as_str()
            .unwrap(),
        sha256_hex(&format!("agent-session-codex-thread-v1\0{id}")),
    )
    .unwrap();
    // Admission checks idle on both sides of the terminal observation.
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            let request: Value = serde_json::from_str(&text).unwrap();
            let Some(request_id) = request.get("id") else {
                continue;
            };
            let result = match request["method"].as_str().unwrap() {
                "initialize" => json!({}),
                "thread/loaded/list" => json!({"data":[id],"nextCursor":null}),
                "thread/read" => {
                    assert_eq!(request["params"]["threadId"], id);
                    json!({"thread":{"id":id,"status":{"type":"idle"}}})
                }
                method => panic!("unexpected readiness request {method}"),
            };
            socket
                .send(Message::Text(
                    json!({"id":request_id,"result":result}).to_string().into(),
                ))
                .await
                .unwrap();
        }
    }
}
