//! Codex create through `serve` with custom providers and fixture brokers.
use super::super::super::*;
use pretty_assertions::assert_eq;
use std::sync::atomic::{AtomicBool, Ordering};

fn fixture_codex_broker(lock: &GlobalStateLock, root: &Path) -> (EnvGuard, PathBuf) {
    let log = root.join("broker.log");
    let script = format!(
        "#!/usr/bin/env sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1\" in\n  list) printf '%s\\n' '{{\"schema_version\":\"agent-session.codex-auth-broker.v1\",\"accounts\":[{{\"account\":\"account-a\"}},{{\"account\":\"account-b\"}}],\"selection_strategies\":[\"current_default\"]}}' ;;\n  select) printf '%s\\n' '{{\"schema_version\":\"agent-session.codex-auth-broker.v1\",\"account\":\"account-a\"}}' ;;\n  *) exit 1 ;;\nesac\n",
        log.display()
    );
    let broker = executable(&root.join("codex-broker"), &script);
    let argv = serde_json::to_string(&vec![broker.to_string_lossy().into_owned()]).unwrap();
    let guard = EnvGuard::set(lock, "AGENT_SESSION_CODEX_ACCOUNT_BROKER", &argv);
    (guard, log)
}

fn fixture_codex_env(lock: &GlobalStateLock, root: &Path) -> (impl Drop, [EnvGuard; 6]) {
    let (runtime_dir, _) = nils_test_support::short_socket_path("socket");
    fs::set_permissions(runtime_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let codex = executable(
        &root.join("codex"),
        "#!/bin/sh\ncase \"$*\" in\n--version) echo 'codex-cli 0.162.1';;\n'app-server --help') echo '--listen <URL> unix://';;\n*) exit 1;;\nesac\n",
    );
    let guards = [
        EnvGuard::set(lock, "HOME", root.to_str().unwrap()),
        EnvGuard::set(lock, "CODEX_HOME", root.to_str().unwrap()),
        EnvGuard::set(lock, "AGENT_SESSION_CODEX_BIN", codex.to_str().unwrap()),
        EnvGuard::set(
            lock,
            "XDG_RUNTIME_DIR",
            runtime_dir.path().to_str().unwrap(),
        ),
        EnvGuard::set(lock, "AGENT_SESSION_CODEX_RUNTIME", "app-server"),
        EnvGuard::set(lock, "AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "10"),
    ];
    (runtime_dir, guards)
}

// Let a mistaken binding finish so the handler exposes the selected account
// instead of failing because the fixture has no app-server response.
fn binding_driver(driver_state: Arc<ServeState>, id: &str) -> tokio::task::JoinHandle<Vec<String>> {
    let session_id = id.to_string();
    let bound = Arc::new(AtomicBool::new(false));
    let bound_for_driver = bound.clone();
    tokio::spawn(async move {
        let launch_id = loop {
            if let Ok(record) = load_session_record(&driver_state.context, &session_id)
                && let Some(launch_id) = record
                    .runtime
                    .as_ref()
                    .map(|runtime| runtime.launch_id.clone())
                    .filter(|value| !value.is_empty())
            {
                let view = crate::codex_account::view_for_record(&record);
                if view.state == "pending" {
                    assert!(
                        record.prompt_file.is_none(),
                        "prompt must be deferred until account binding completes"
                    );
                    assert_eq!(view.selected_account.as_deref(), Some("account-a"));
                    break launch_id;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        let (handle, mut commands) = codex_app_server::control_channel();
        driver_state.codex_controls.lock().unwrap().insert(
            session_id.clone(),
            CodexControlEntry {
                launch_id: launch_id.clone(),
                handle,
            },
        );
        crate::codex_account::finish_binding(
            &driver_state.context,
            &session_id,
            &launch_id,
            "account-a",
            1,
            Ok(()),
        )
        .unwrap();
        bound_for_driver.store(true, Ordering::SeqCst);

        let mut submitted = Vec::new();
        if let Some(command) = commands.recv().await {
            assert!(
                bound_for_driver.load(Ordering::SeqCst),
                "prompt must arrive after binding finishes"
            );
            let codex_app_server::ControlCommand::Prompt {
                message, response, ..
            } = command
            else {
                panic!("expected structured Prompt command");
            };
            submitted.push(message);
            response.send(Ok("turn-initial".into())).unwrap();
        }
        submitted
    })
}

fn non_openai_custom_provider_args() -> Vec<String> {
    vec![
        "-c".into(),
        "model_provider=\"fixture_local\"".into(),
        "-c".into(),
        "model_providers.fixture_local.requires_openai_auth=false".into(),
        "-c".into(),
        "model_providers.fixture_local.base_url=\"http://127.0.0.1:1/v1\"".into(),
    ]
}

fn openai_auth_custom_provider_args() -> Vec<String> {
    vec![
        "-c".into(),
        "model_provider=\"fixture_openai\"".into(),
        "-c".into(),
        "model_providers.fixture_openai.requires_openai_auth=true".into(),
        "-c".into(),
        "model_providers.fixture_openai.base_url=\"http://127.0.0.1:1/v1\"".into(),
    ]
}

fn local_provider_args() -> Vec<String> {
    vec![
        "-c".into(),
        "model_provider=\"local\"".into(),
        "-c".into(),
        "model_providers.local.name=\"Local\"".into(),
        "-c".into(),
        "model_providers.local.base_url=\"http://127.0.0.1:1/v1\"".into(),
    ]
}

#[tokio::test]
async fn omitted_auth_skips_default() {
    assert_direct_launch("codex-omitted-auth", local_provider_args()).await;
}

#[tokio::test]
async fn omitted_auth_refuses_account() {
    assert_account_conflict(
        "codex-omitted-auth-explicit",
        "account",
        local_provider_args(),
    )
    .await;
}

#[tokio::test]
async fn ollama_skips_default() {
    assert_direct_launch(
        "codex-ollama",
        vec!["-c".into(), "model_provider=ollama".into()],
    )
    .await;
}

#[tokio::test]
async fn ollama_refuses_account() {
    assert_account_conflict(
        "codex-ollama-explicit",
        "account",
        vec!["-c".into(), "model_provider=ollama".into()],
    )
    .await;
}

#[tokio::test]
async fn lmstudio_skips_default() {
    assert_direct_launch(
        "codex-lmstudio",
        vec!["-c".into(), "model_provider=lmstudio".into()],
    )
    .await;
}

#[tokio::test]
async fn lmstudio_refuses_account() {
    assert_account_conflict(
        "codex-lmstudio-explicit",
        "account",
        vec!["-c".into(), "model_provider=lmstudio".into()],
    )
    .await;
}

fn unquoted_provider_args() -> Vec<String> {
    vec![
        "-c".into(),
        "model_provider=local".into(),
        "-c".into(),
        "model_providers.local.name=Local".into(),
        "-c".into(),
        "model_providers.local.base_url=http://127.0.0.1:1/v1".into(),
    ]
}

#[tokio::test]
async fn unquoted_provider_skips_default() {
    assert_direct_launch("codex-unquoted", unquoted_provider_args()).await;
}

#[tokio::test]
async fn unquoted_provider_refuses_account() {
    assert_account_conflict(
        "codex-unquoted-explicit",
        "account",
        unquoted_provider_args(),
    )
    .await;
}

fn builtin_args(provider: &str) -> Vec<String> {
    vec!["-c".into(), format!("model_provider={provider}")]
}

#[tokio::test]
async fn amazon_bedrock_skips_default() {
    assert_direct_launch("codex-amazon-bedrock", builtin_args("amazon-bedrock")).await;
}

#[tokio::test]
async fn amazon_bedrock_refuses_account() {
    assert_account_conflict(
        "codex-amazon-bedrock-explicit",
        "account",
        builtin_args("amazon-bedrock"),
    )
    .await;
}

#[tokio::test]
async fn amazon_bedrock_runtime_skips_default() {
    assert_direct_launch(
        "codex-amazon-bedrock-runtime",
        builtin_args("amazon-bedrock-runtime"),
    )
    .await;
}

#[tokio::test]
async fn amazon_bedrock_runtime_refuses_account() {
    assert_account_conflict(
        "codex-amazon-bedrock-runtime-explicit",
        "account",
        builtin_args("amazon-bedrock-runtime"),
    )
    .await;
}

#[tokio::test]
async fn gcp_skips_default() {
    assert_direct_launch("codex-gcp", builtin_args("gcp")).await;
}

#[tokio::test]
async fn gcp_refuses_account() {
    assert_account_conflict("codex-gcp-explicit", "account", builtin_args("gcp")).await;
}

fn explicit_no_auth_cases() -> [(&'static str, Vec<String>); 6] {
    [
        ("codex-custom-no-auth", non_openai_custom_provider_args()),
        ("codex-oss-no-auth", vec!["--oss".into()]),
        (
            "codex-equals",
            vec![
                "-c=model_provider=local".into(),
                "-c=model_providers.local.requires_openai_auth=false".into(),
            ],
        ),
        (
            "codex-long",
            vec![
                "--config=model_provider=local".into(),
                "--config=model_providers.local.requires_openai_auth=false".into(),
            ],
        ),
        (
            "codex-attached",
            vec![
                "-cmodel_provider=local".into(),
                "-cmodel_providers.local.requires_openai_auth=false".into(),
            ],
        ),
        (
            "codex-inline",
            vec![
                "--config".into(),
                "model_provider=local".into(),
                "--config".into(),
                "model_providers.local={requires_openai_auth=false}".into(),
            ],
        ),
    ]
}

#[tokio::test]
async fn codex_custom_provider_create_skips_broker_default_and_submits_prompt_once() {
    for (id, agent_args) in explicit_no_auth_cases() {
        assert_direct_launch(id, agent_args).await;
    }
}

async fn assert_direct_launch(id: &str, agent_args: Vec<String>) {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("workspace");
    fs::create_dir(&cwd).unwrap();
    let (_broker_guard, broker_log) = fixture_codex_broker(&lock, tmp.path());
    let (_runtime_dir, _codex_guards) = fixture_codex_env(&lock, tmp.path());
    let tmux_log = tmp.path().join("tmux.log");
    let st = state(tmp.path(), Some(TOKEN), logging_tmux(tmp.path(), &tmux_log));

    let driver = binding_driver(st.clone(), id);
    let (status, body) = call(
        router(st.clone()),
        post_json(
            "/sessions",
            Some(TOKEN),
            json!({
                "agent": "codex",
                "id": id,
                "cwd": cwd,
                "prompt": "hello custom provider",
                "agent_args": agent_args,
            }),
        ),
    )
    .await;
    driver.abort();

    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(
        body["data"]["session"]["codex_account"]["applicable"],
        false
    );
    assert_eq!(body["data"]["session"]["codex_account"]["supported"], false);
    assert_eq!(
        body["data"]["session"]["codex_account"]["state"],
        "unsupported"
    );
    assert_eq!(
        body["data"]["session"]["codex_account"]["selected_account"],
        Value::Null
    );

    let broker_calls = fs::read_to_string(&broker_log).unwrap_or_default();
    assert!(
        !broker_calls.contains("select"),
        "broker select should not run for {id}: {broker_calls}"
    );

    let record = load_session_record(&st.context, id).unwrap();
    assert!(!record.extra.contains_key("codex_account_binding"));
    let prompt_file = record
        .prompt_file
        .as_deref()
        .expect("initial prompt file must be written for direct launch");
    assert_eq!(
        fs::read_to_string(prompt_file).unwrap(),
        "hello custom provider"
    );
    let tmux_calls = fs::read_to_string(&tmux_log).unwrap();
    assert_eq!(
        tmux_calls.matches(prompt_file).count(),
        1,
        "initial prompt must be passed once to tmux launch: {tmux_calls}"
    );
}

#[tokio::test]
async fn codex_custom_provider_create_refuses_explicit_account_before_launch() {
    for (id, agent_args) in explicit_no_auth_cases() {
        assert_account_conflict(id, "account", agent_args).await;
    }
    assert_account_conflict(
        "codex-custom-explicit-codex-account",
        "codex_account",
        non_openai_custom_provider_args(),
    )
    .await;
}

async fn assert_account_conflict(id: &str, field: &str, agent_args: Vec<String>) {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("workspace");
    fs::create_dir(&cwd).unwrap();
    let (_broker_guard, broker_log) = fixture_codex_broker(&lock, tmp.path());
    let (_runtime_dir, _codex_guards) = fixture_codex_env(&lock, tmp.path());
    let tmux_log = tmp.path().join("tmux.log");
    let st = state(tmp.path(), Some(TOKEN), logging_tmux(tmp.path(), &tmux_log));

    let mut payload = json!({
        "agent": "codex",
        "id": id,
        "cwd": cwd,
        "prompt": "must not launch",
        "agent_args": agent_args,
    });
    payload[field] = json!("account-a");

    let driver = binding_driver(st.clone(), id);
    let (status, body) = call(
        router(st.clone()),
        post_json("/sessions", Some(TOKEN), payload),
    )
    .await;
    driver.abort();

    assert_eq!(status, StatusCode::BAD_REQUEST, "body={body}");
    assert_eq!(body["error"]["code"], "codex-account-provider-conflict");
    assert!(
        load_session_record(&st.context, id).is_err(),
        "no session record may remain after refusal for {id}"
    );
    assert!(
        !tmux_log.exists(),
        "no tmux command may run after refusal for {id}"
    );
    assert!(
        !broker_log.exists(),
        "no broker command may run after refusal for {id}"
    );
}

#[tokio::test]
async fn codex_ordinary_and_openai_auth_custom_provider_bind_default_and_submit_prompt_after_binding()
 {
    let lock = GlobalStateLock::new();
    for (id, agent_args) in [
        ("codex-ordinary-default", Vec::<String>::new()),
        (
            "codex-name-only",
            vec!["-c".into(), "model_provider=other".into()],
        ),
        (
            "codex-reserved-openai",
            vec![
                "-c".into(),
                "model_providers.openai.requires_openai_auth=false".into(),
            ],
        ),
        (
            "codex-openai-custom-provider",
            openai_auth_custom_provider_args(),
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("workspace");
        fs::create_dir(&cwd).unwrap();
        let (_broker_guard, broker_log) = fixture_codex_broker(&lock, tmp.path());
        let (_runtime_dir, _codex_guards) = fixture_codex_env(&lock, tmp.path());
        let tmux_log = tmp.path().join("tmux.log");
        let st = state(tmp.path(), Some(TOKEN), logging_tmux(tmp.path(), &tmux_log));

        let driver = binding_driver(st.clone(), id);
        let (status, body) = call(
            router(st.clone()),
            post_json(
                "/sessions",
                Some(TOKEN),
                json!({
                    "agent": "codex",
                    "id": id,
                    "cwd": cwd,
                    "prompt": "hello bound codex",
                    "agent_args": agent_args,
                }),
            ),
        )
        .await;

        assert_eq!(status, StatusCode::OK, "body={body}");
        assert_eq!(body["data"]["session"]["codex_account"]["applicable"], true);
        assert_eq!(body["data"]["session"]["codex_account"]["state"], "bound");
        assert_eq!(
            body["data"]["session"]["codex_account"]["selected_account"],
            "account-a"
        );
        let submitted = driver.await.unwrap();
        assert_eq!(submitted, vec!["hello bound codex".to_string()]);
        let broker_calls = fs::read_to_string(&broker_log).unwrap_or_default();
        assert!(
            broker_calls.contains("select"),
            "broker select should run for {id}: {broker_calls}"
        );
    }
}
