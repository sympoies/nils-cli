//! Codex sessions on the keyed shell route, against a fake app-server.
use super::*;
use futures_util::{SinkExt, StreamExt};
use nils_test_support::fixture::Fixture;
use pretty_assertions::assert_eq;

const ID: &str = "codex-shell";
const THREAD: &str = "shell-thread";
const REQUEST: &str = "shell-attempt-1";
const TEXT: &str = "! echo hello";
const SUPPORTED: &str = "codex-tui/0.180.0 (Linux 6; x86_64) term";
const CAPABILITY: &str = "codex_shell_v1";

/// How the fake app-server answers `thread/shellCommand`.
#[derive(Clone, Copy)]
enum Answer {
    Ack,
    Close,
    Error(i64),
    NoResult,
}

struct Codex {
    root: PathBuf,
    state: Arc<ServeState>,
    launch: String,
    requests: Arc<StdMutex<Vec<Value>>>,
    connections: Arc<AtomicUsize>,
    answer: Arc<StdMutex<Answer>>,
    /// Permits to acknowledge. Tests that need an open request take them away.
    acknowledge: Arc<tokio::sync::Semaphore>,
    control: Option<tokio::task::JoinHandle<Result<(), String>>>,
    server: tokio::task::JoinHandle<()>,
}

/// The daemon's list samples panes on a detached thread, which could still
/// write after the fixture is removed. This list does not sample.
fn daemon(root: &Path, tmux: PathBuf) -> Arc<ServeState> {
    let mut state = state(root, Some(TOKEN), tmux);
    Arc::get_mut(&mut state).unwrap().session_collector =
        Arc::new(|context, tmux| crate::session_views::list_sessions(context, Some(tmux)));
    state
}

impl Codex {
    async fn start(fixture: &Fixture, agent: &'static str, busy: bool) -> Self {
        let root = fixture.runtime_dir();
        let launch = seed_codex_app_server_session(root, ID);
        let real = minimal_tmux(root);
        let tmux = executable(
            &root.join("journal-tmux"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n\
                 [ \"$1\" != list-windows ] || {{ printf 'hs-codex-{ID}|1\\n'; exit; }}\n\
                 exec '{}' \"$@\"\n",
                root.join("tmux.log").display(),
                real.display()
            ),
        );
        let state = daemon(root, tmux);
        let mut record = load_session_record(&state.context, ID).unwrap();
        codex_app_server::replace_thread_binding(&record, THREAD).unwrap();
        record.provider_resume = Some(crate::ProviderResume {
            provider: "codex".into(),
            session_id: THREAD.into(),
            captured_at: "2026-10-26T00:00:00Z".into(),
            capture_method: codex_app_server::PROVIDER_RESUME_CAPTURE_METHOD.into(),
            resume_args: Vec::new(),
            extra: Default::default(),
        });
        crate::write_session_record(&state.context, &record).unwrap();
        activity::activate_runtime(&state.context, &record).unwrap();
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let connections = Arc::new(AtomicUsize::new(0));
        let answer = Arc::new(StdMutex::new(Answer::Ack));
        let acknowledge = Arc::new(tokio::sync::Semaphore::new(1));
        let listener =
            tokio::net::UnixListener::bind(fixture.runtime_dir().join(format!("{ID}.sock")))
                .unwrap();
        let server = tokio::spawn({
            let (requests, connections) = (requests.clone(), connections.clone());
            let (answer, acknowledge) = (answer.clone(), acknowledge.clone());
            async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    connections.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(serve(
                        stream,
                        agent,
                        busy,
                        requests.clone(),
                        answer.clone(),
                        acknowledge.clone(),
                    ));
                }
            }
        });
        let mut codex = Self {
            root: root.to_path_buf(),
            state,
            launch,
            requests,
            connections,
            answer,
            acknowledge,
            control: None,
            server,
        };
        codex.connect().await;
        codex
    }

    /// Register and start one control connection, as the daemon loop does.
    async fn connect(&mut self) {
        let record = load_session_record(&self.state.context, ID).unwrap();
        let (handle, commands, ready) = codex_app_server::starting_control_channel();
        self.state.codex_controls.lock().unwrap().insert(
            ID.into(),
            CodexControlEntry {
                launch_id: self.launch.clone(),
                handle: handle.clone(),
            },
        );
        assert!(
            !self.advertised().await,
            "a starting control is not support"
        );
        self.control = Some(tokio::spawn(codex_app_server::run_control(
            self.state.context.clone(),
            record,
            commands,
            ready,
        )));
        handle.wait_ready(Duration::from_secs(5)).await.unwrap();
    }

    async fn disconnect(&mut self) {
        let control = self.control.take().unwrap();
        control.abort();
        let _ = control.await;
    }

    async fn stop(mut self) {
        if self.control.is_some() {
            self.disconnect().await;
        }
        self.server.abort();
        let _ = self.server.await;
    }

    async fn post(&self, route: &str, text: &str, key: &str) -> (StatusCode, Value) {
        let body = json!({"text": text, "expected_session_incarnation": self.launch,
            "request_id": key});
        call(
            router(self.state.clone()),
            post_json(&format!("/sessions/{ID}/{route}"), Some(TOKEN), body),
        )
        .await
    }

    async fn shell(&self, text: &str, key: &str) -> (StatusCode, Value) {
        self.post("shell/v1", text, key).await
    }

    async fn lookup(&self, key: &str) -> Value {
        let uri = format!(
            "/sessions/{ID}/prompt/v2/receipts/{key}?expected_session_incarnation={}",
            self.launch
        );
        call(router(self.state.clone()), get_auth(&uri, Some(TOKEN)))
            .await
            .1["data"]["receipt"]
            .clone()
    }

    async fn advertised(&self) -> bool {
        let (status, body) = call(
            router(self.state.clone()),
            get_auth("/sessions", Some(TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let session = &body["data"]["sessions"][0];
        assert_eq!(session["id"], ID, "{body}");
        session["capabilities"]
            .as_array()
            .is_some_and(|all| all.iter().any(|one| one == CAPABILITY))
    }

    fn shells(&self) -> Vec<Value> {
        let requests = self.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .all(|request| !request["method"].as_str().unwrap().starts_with("turn/")),
            "a shell reply must not touch a turn: {requests:?}"
        );
        requests
            .iter()
            .filter(|request| request["method"] == "thread/shellCommand")
            .map(|request| request["params"].clone())
            .collect()
    }

    fn assert_terminal_untouched(&self) {
        let journal = fs::read_to_string(self.root.join("tmux.log")).unwrap_or_default();
        for verb in ["send-keys", "paste-buffer", "load-buffer", "set-buffer"] {
            assert!(!journal.contains(verb), "{journal}");
        }
    }

    async fn assert_refused(&self, text: &str, key: &str, status: StatusCode, code: &str) {
        let before = self.shells().len();
        let (actual, body) = self.shell(text, key).await;
        assert_eq!(actual, status, "{body}");
        assert_eq!(body["error"]["code"], code, "{body}");
        assert_eq!(
            body["error"]["details"]["receipt"]["outcome"], "refused",
            "{body}"
        );
        assert_eq!(self.shells().len(), before, "{code} must precede the write");
        self.assert_terminal_untouched();
    }
}

async fn serve(
    stream: tokio::net::UnixStream,
    agent: &'static str,
    busy: bool,
    requests: Arc<StdMutex<Vec<Value>>>,
    answer: Arc<StdMutex<Answer>>,
    acknowledge: Arc<tokio::sync::Semaphore>,
) {
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    while let Some(Ok(ClientMessage::Text(text))) = socket.next().await {
        let request: Value = serde_json::from_str(&text).unwrap();
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        requests.lock().unwrap().push(request.clone());
        let mut frames = Vec::new();
        let mut reply = json!({ "id": id });
        reply["result"] = match request["method"].as_str().unwrap() {
            "initialize" => json!({ "userAgent": agent }),
            "thread/loaded/list" => json!({ "data": [THREAD], "nextCursor": null }),
            "thread/resume" => json!({}),
            "thread/turns/list" => json!({ "data": [] }),
            "thread/read" => {
                let status = if busy { "active" } else { "idle" };
                json!({ "thread": { "id": THREAD, "status": { "type": status } } })
            }
            "account/rateLimits/read" => {
                if busy {
                    frames.push(json!({"method": "turn/started", "params": {
                        "threadId": THREAD, "turn": {"id": "active", "status": "inProgress"}}}));
                }
                json!({ "rateLimits": {} })
            }
            "thread/shellCommand" => {
                acknowledge.acquire().await.unwrap().forget();
                // Codex can report the command before it acknowledges it.
                frames.push(json!({"method": "item/started", "params": {
                    "threadId": THREAD, "turnId": "active",
                    "item": {"type": "commandExecution", "source": "userShell"}}}));
                let answer = *answer.lock().unwrap();
                match answer {
                    Answer::Ack => json!({}),
                    Answer::Close => return,
                    Answer::Error(code) => {
                        reply = json!({"id": id, "error": {"code": code, "message": "refused"}});
                        Value::Null
                    }
                    Answer::NoResult => Value::Null,
                }
            }
            method => panic!("unexpected fake Codex request: {method}"),
        };
        if reply["result"].is_null() {
            reply.as_object_mut().unwrap().remove("result");
        }
        frames.push(reply);
        for frame in frames {
            let frame = ClientMessage::Text(frame.to_string().into());
            if socket.send(frame).await.is_err() {
                return;
            }
        }
    }
}

fn run(test: impl AsyncFnOnce(&Fixture)) {
    let fixture = Fixture::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(test(&fixture));
    // Dropping a connection can schedule blocking retirement work. Finish it
    // while the fixture still exists.
    drop(runtime);
}

#[test]
fn codex_shell_dispatches_once_without_a_turn_when_idle_or_busy() {
    for busy in [false, true] {
        run(async |fixture| {
            let codex = Codex::start(fixture, SUPPORTED, busy).await;
            let (left, right) =
                tokio::join!(codex.shell(TEXT, REQUEST), codex.shell(TEXT, REQUEST));
            assert!(
                left.0 == StatusCode::OK || right.0 == StatusCode::OK,
                "{left:?} {right:?}"
            );
            let (status, body) = codex.shell(TEXT, REQUEST).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["data"]["submitted"], false);
            assert_eq!(body["data"]["command_dispatched"], true);
            let receipt = &body["data"]["receipt"];
            assert_eq!(receipt["outcome"], "command_dispatched");
            assert_eq!(&codex.lookup(REQUEST).await, receipt);
            for (status, body) in [
                codex.shell("! echo changed", REQUEST).await,
                codex.post("prompt/v2", TEXT, REQUEST).await,
            ] {
                assert_eq!(status, StatusCode::CONFLICT, "{body}");
                assert_eq!(body["error"]["code"], "request-id-conflict");
            }
            assert_eq!(
                codex.shells(),
                [json!({"threadId": THREAD, "command": "echo hello"})]
            );
            codex.assert_terminal_untouched();
            codex.stop().await;
        });
    }
}

#[test]
fn codex_shell_unproven_result_stays_unknown_and_is_never_sent_again() {
    for answer in [Answer::Close, Answer::NoResult, Answer::Error(-32603)] {
        run(async |fixture| {
            let mut codex = Codex::start(fixture, SUPPORTED, false).await;
            *codex.answer.lock().unwrap() = answer;
            let (status, body) = codex.shell(TEXT, REQUEST).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
            assert_eq!(body["error"]["details"]["receipt"]["outcome"], "unknown");

            // A new daemon has a fresh connection to a server that would accept.
            codex.disconnect().await;
            *codex.answer.lock().unwrap() = Answer::Ack;
            codex.acknowledge.add_permits(1);
            codex.state = daemon(&codex.root, codex.state.tmux_bin.clone());
            codex.connect().await;
            let connections = codex.connections.load(Ordering::SeqCst);
            assert_eq!(codex.lookup(REQUEST).await["outcome"], "unknown");
            let (_, retried) = codex.shell(TEXT, REQUEST).await;
            assert_eq!(retried["error"]["details"]["receipt"]["outcome"], "unknown");
            let settle = format!(
                "/sessions/{ID}/prompt/v2/{REQUEST}/settle?expected_session_incarnation={}",
                codex.launch
            );
            let (_, settled) = call(
                router(codex.state.clone()),
                post_json(&settle, Some(TOKEN), json!({})),
            )
            .await;
            assert_eq!(
                settled["error"]["details"]["receipt"]["outcome"], "unknown",
                "{settled}"
            );
            assert_eq!(codex.shells().len(), 1);
            assert_eq!(
                codex.connections.load(Ordering::SeqCst),
                connections,
                "prompt evidence cannot settle a shell claim"
            );
            codex.assert_terminal_untouched();
            codex.stop().await;
        });
    }
}

#[test]
fn codex_shell_reports_a_provider_refusal_as_refused() {
    run(async |fixture| {
        let codex = Codex::start(fixture, SUPPORTED, false).await;
        *codex.answer.lock().unwrap() = Answer::Error(-32600);
        let (status, body) = codex.shell(TEXT, REQUEST).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "codex-shell-rejected");
        assert_eq!(codex.lookup(REQUEST).await["outcome"], "refused");
        codex.stop().await;
    });
}

#[test]
fn codex_shell_needs_the_bearer_and_an_exact_body() {
    run(async |fixture| {
        let codex = Codex::start(fixture, SUPPORTED, false).await;
        let uri = format!("/sessions/{ID}/shell/v1");
        let body = json!({"text": TEXT, "expected_session_incarnation": codex.launch,
            "request_id": REQUEST});
        let mut missing = body.clone();
        missing.as_object_mut().unwrap().remove("request_id");
        let mut extra = body.clone();
        extra["timeout_ms"] = json!(1);
        for (token, body, expected) in [
            (None, body.clone(), StatusCode::UNAUTHORIZED),
            (Some("wrong-token"), body, StatusCode::UNAUTHORIZED),
            (Some(TOKEN), missing, StatusCode::BAD_REQUEST),
            (Some(TOKEN), extra, StatusCode::BAD_REQUEST),
        ] {
            let request = post_json(&uri, token, body);
            assert_eq!(call(router(codex.state.clone()), request).await.0, expected);
        }
        assert_eq!(codex.lookup(REQUEST).await, Value::Null);
        for (key, text) in [
            ("prefix", "echo hello"),
            ("blank", "!  "),
            ("control", "! a\u{7}"),
        ] {
            codex
                .assert_refused(text, key, StatusCode::BAD_REQUEST, "invalid-shell-command")
                .await;
        }
        assert_eq!(codex.shells().len(), 0);
        codex.stop().await;
    });
}

#[test]
fn codex_shell_capability_follows_the_running_app_server() {
    run(async |fixture| {
        let mut codex = Codex::start(fixture, SUPPORTED, false).await;
        assert!(codex.advertised().await);
        codex.disconnect().await;
        assert!(!codex.advertised().await);
        codex
            .assert_refused(
                TEXT,
                "closed",
                StatusCode::CONFLICT,
                "codex-shell-unavailable",
            )
            .await;
        codex.connect().await;
        assert!(codex.advertised().await);
        codex.stop().await;
    });
    for agent in ["codex-tui/0.177.2 (Linux 6; x86_64)", ""] {
        run(async |fixture| {
            let codex = Codex::start(fixture, agent, false).await;
            assert!(!codex.advertised().await);
            codex
                .assert_refused(TEXT, "old", StatusCode::CONFLICT, "codex-shell-unsupported")
                .await;
            codex.stop().await;
        });
    }
}

#[test]
fn codex_shell_refuses_a_changed_or_fenced_target_before_the_write() {
    run(async |fixture| {
        let mut codex = Codex::start(fixture, SUPPORTED, false).await;
        let context = codex.state.context.clone();
        let original = load_session_record(&context, ID).unwrap();
        let conflict = StatusCode::CONFLICT;
        let replaced = "session-incarnation-conflict";

        let mut raw = original.clone();
        raw.runtime.as_mut().unwrap().kind = "tmux".into();
        crate::write_session_record(&context, &raw).unwrap();
        codex
            .assert_refused(TEXT, "raw", conflict, "codex-shell-unsupported")
            .await;
        crate::write_session_record(&context, &original).unwrap();

        // The app-server attached another thread than the record names.
        codex_app_server::replace_thread_binding(&original, "other-thread").unwrap();
        codex
            .assert_refused(TEXT, "thread", conflict, "codex-shell-unavailable")
            .await;
        codex_app_server::replace_thread_binding(&original, THREAD).unwrap();

        let fence = crate::restart::RestartFence::acquire(&context, &original, &codex.launch)
            .expect("restart fence");
        codex
            .assert_refused(TEXT, "restart", conflict, "codex-shell-input-blocked")
            .await;
        drop(fence);

        let retirement = codex_app_server::retirement::probe_requests(&context, &original)
            .unwrap()
            .expect("no request is in flight");
        codex
            .assert_refused(TEXT, "retiring", conflict, "codex-shell-unavailable")
            .await;
        drop(retirement);

        let launch = std::mem::replace(&mut codex.launch, "stale-launch".into());
        codex
            .assert_refused(TEXT, "stale", conflict, replaced)
            .await;
        codex.launch = launch;
        assert_eq!(codex.shells().len(), 0);
        assert_eq!(codex.shell(TEXT, REQUEST).await.0, StatusCode::OK);
        codex.stop().await;
    });
}

#[test]
fn codex_shell_survives_disconnect_and_holds_off_retirement_until_acknowledged() {
    run(async |fixture| {
        let codex = Codex::start(fixture, SUPPORTED, false).await;
        let record = load_session_record(&codex.state.context, ID).unwrap();
        codex.acknowledge.acquire().await.unwrap().forget();
        tokio::select! {
            _ = codex.shell(TEXT, REQUEST) => panic!("nothing acknowledged the command"),
            () = async {
                while codex.shells().is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            } => {}
        }
        let retirement =
            || codex_app_server::retirement::probe_requests(&codex.state.context, &record).unwrap();
        assert!(
            retirement().is_none(),
            "an open command must block retirement"
        );
        codex.acknowledge.add_permits(1);
        let receipt = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let receipt = codex.lookup(REQUEST).await;
                if receipt["outcome"] != "unknown" {
                    break receipt;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the attempt outlives its caller");
        assert_eq!(receipt["outcome"], "command_dispatched");
        assert!(retirement().is_some());
        assert_eq!(codex.shells().len(), 1);
        codex.stop().await;
    });
}
