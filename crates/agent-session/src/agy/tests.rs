use std::fs;
use std::os::unix::fs::PermissionsExt;

use clap::Parser;
use futures_util::{SinkExt, StreamExt};
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::{assert_eq, assert_ne};

use super::*;

#[path = "../../tests/common/cache.rs"]
mod cache;
#[path = "golden_tests.rs"]
mod golden_tests;

pub(super) fn agent_session_command(home: &Path) -> Command {
    let mut command = Command::new(nils_test_support::bin::resolve("agent-session"));
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("AGENT_HOME", home.join("agent-home"))
        .env("XDG_RUNTIME_DIR", home);
    cache::isolate(&mut command);
    command
}

pub(crate) struct Tmux(pub(crate) PathBuf);

impl Drop for Tmux {
    fn drop(&mut self) {
        // Only target sessions on this fixture's private socket.
        if let Ok(list) = Command::new(&self.0)
            .args(["list-sessions", "-F", "#{session_id}"])
            .output()
        {
            for id in String::from_utf8_lossy(&list.stdout).lines() {
                let _ = Command::new(&self.0)
                    .args(["kill-session", "-t", id])
                    .output();
            }
        }
    }
}

pub(super) fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

const RESUME_ID: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";

#[test]
fn admission_reason_for_noncanonical_recorded_cwd() {
    let fixture = nils_test_support::fixture::Fixture::new();
    let root = fixture.temp_dir();
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    // The launcher resolves aliases before admission. A stored cwd must already be canonical.
    let alias = root.join("alias");
    std::os::unix::fs::symlink(root, &alias).unwrap();
    let error = config::verify(&context, &alias, &root.join("home")).unwrap_err();
    assert_eq!(error.code(), "agy-autonomous-config-unverified");
    assert_eq!(
        error.details().and_then(|d| d["reason"].as_str()),
        Some("cwd-not-canonical")
    );
    assert!(error.message().contains("canonical"));
}

#[test]
fn admit_start_refuses_a_bootstrap_prompt_on_resume() {
    let cli::Command::Start(args) = cli::Cli::try_parse_from([
        "agent-session",
        "start",
        "--agent",
        "agy",
        "--resume",
        RESUME_ID,
        "--prompt",
        "unexpected",
    ])
    .unwrap()
    .command
    else {
        panic!("expected start command");
    };
    assert_eq!(
        admit_start(&args).unwrap_err().code(),
        "agy-resume-unsupported"
    );
}

fn stopped_tmux(root: &Path) -> Tmux {
    let tmux = Tmux(root.join("tmux"));
    executable(
        &tmux.0,
        "#!/bin/sh\necho 'no server running on fixture socket' >&2\nexit 1\n",
    );
    tmux
}

fn record_without_agy_process_identity(context: &CliContext, cwd: &Path) -> SessionRecord {
    let record = serde_json::from_value(json!({
        "schema_version": "agent-session.session.v1",
        "id": "agy-fixture",
        "agent": "agy",
        "mode": "interactive",
        "cwd": cwd,
        "tmux_session": "hs-agy-fixture",
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z",
        "runtime": {
            "kind": "tmux",
            "tmux_session": "hs-agy-fixture",
            "launch_id": "fixture-launch",
            "generation": 1,
            "started_at": "2026-01-01T00:00:00Z"
        },
        "provider_resume": {
            "provider": "agy",
            "session_id": RESUME_ID,
            "captured_at": "2026-01-01T00:00:00Z",
            "capture_method": "agy-acp-session-new",
            "resume_args": []
        }
    }))
    .unwrap();
    crate::write_session_record(context, &record).unwrap();
    record
}

fn assert_missing_process_identity(error: CliError) {
    assert_eq!(error.code(), "session-termination-failed");
    assert_eq!(
        error.details().unwrap()["reason"],
        "runtime-identity-unavailable"
    );
    assert!(
        error
            .message()
            .starts_with("the recorded process boundary liveness probe was unavailable"),
        "{}",
        error.message()
    );
}

#[test]
fn stopping_runtime_requires_agy_process_identity() {
    let fixture = nils_test_support::fixture::Fixture::new();
    let root = fixture.temp_dir();
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let mut record = record_without_agy_process_identity(&context, root);
    let tmux = stopped_tmux(root);
    // Prove the tmux boundary independently. A published conversation still
    // requires its own process evidence even when tmux has no server.
    crate::mark_tmux_runtime_never_launched(&mut record);

    let result = crate::stop_session_runtime_locked_unjournaled(&context, &mut record, &tmux.0);
    assert_missing_process_identity(result.expect_err("stop must verify the agy processes"));
    assert!(crate::load_session_record(&context, &record.id).is_ok());
}

#[test]
fn committing_deletion_requires_agy_process_identity() {
    let fixture = nils_test_support::fixture::Fixture::new();
    let root = fixture.temp_dir();
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let record = record_without_agy_process_identity(&context, root);
    let directory = crate::resolve_session_record_path(&context, &record.id)
        .unwrap()
        .record_path
        .parent()
        .unwrap()
        .to_path_buf();
    let fence = crate::SessionRegistryFence::from_record(&record);
    let id = record.id.clone();

    // Enter after the tmux stop so that only the deletion gate can refuse.
    let result = crate::delete_recovery::finish_session_delete(
        &context,
        record,
        directory,
        fence,
        crate::board::CloseReason::Deleted,
    );
    assert_missing_process_identity(result.expect_err("deletion must verify the agy processes"));
    assert!(crate::load_session_record(&context, &id).is_ok());
}

#[test]
fn serve_refuses_ordinary_structured_prompt_for_agy() {
    let fixture = nils_test_support::fixture::Fixture::new();
    let root = fixture.temp_dir();
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let record = record_without_agy_process_identity(&context, root);
    let tmux = stopped_tmux(root);
    let (_daemon, url) = launch_serve(&context, &tmux, root);
    let output = serve_client()
        .post(url.join(&format!("sessions/{}/prompt", record.id)).unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"text": "fixture prompt", "expected_session_incarnation": "fixture-launch"}))
        .send()
        .unwrap();
    assert_eq!(output.status().as_u16(), 409);
    assert_eq!(
        output.json::<serde_json::Value>().unwrap()["error"]["code"],
        "agy-send-unsupported"
    );
}

#[test]
fn serve_refuses_agy_import_by_provider_resume_id() {
    let fixture = nils_test_support::fixture::Fixture::new();
    let root = fixture.temp_dir();
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let tmux = stopped_tmux(root);
    let (_daemon, url) = launch_serve(&context, &tmux, root);
    let output = serve_client()
        .post(url.join("sessions").unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"agent": "agy", "id": "agy-import", "provider_resume_id": RESUME_ID}))
        .send()
        .unwrap();
    assert_eq!(
        output.json::<serde_json::Value>().unwrap()["error"]["code"],
        "agy-resume-unsupported"
    );
    assert!(
        !context
            .state_dir
            .join("sessions/agy-import/session.json")
            .exists()
    );
}

#[test]
fn ready_line_reports_the_session_mode() {
    assert_eq!(ready_line("plan"), "agy ACP ready (read-only), mode plan");
    assert_eq!(ready_line("default"), "agy ACP ready, mode default");
}

#[test]
fn managed_launch_reconnects_to_one_bridge_and_fences_oversized_provider_frames() {
    let lock = GlobalStateLock::new();
    let (dir, tmux_socket) = nils_test_support::short_socket_path("tmux.sock");
    let root = dir.path().canonicalize().unwrap();
    let context = CliContext {
        state_dir: root.join("state"),
        host: None,
    };
    let provider = root.join("fake-agy");
    // The launch works in a repository root that is separate from HOME.
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let git = nils_test_support::fixture::Fixture::new();
    assert!(
        git.command("git")
            .current_dir(&workspace)
            .args(["init", "--quiet"])
            .status()
            .unwrap()
            .success()
    );
    let tmux_bin = nils_common::process::find_in_path("tmux").unwrap();
    let tmux = Tmux(root.join("tmux"));
    executable(
        &tmux.0,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = new-session ]; then\n  if [ -f {inject} ]; then mkdir -p {config}; : > {config}/hooks.json; fi\n  if [ -f {replace} ]; then printf '\n# fixture binary changed\n' >> {provider}; fi\nfi\nexec {tmux} -S {socket} -f /dev/null \"$@\"\n",
            inject = shell_words::quote(root.join("inject-config").to_str().unwrap()),
            config = shell_words::quote(workspace.join(".agents").to_str().unwrap()),
            replace = shell_words::quote(root.join("replace-provider").to_str().unwrap()),
            provider = shell_words::quote(provider.to_str().unwrap()),
            tmux = shell_words::quote(tmux_bin.to_str().unwrap()),
            socket = shell_words::quote(tmux_socket.to_str().unwrap()),
        ),
    );
    executable(
        &provider,
        r#"#!/bin/sh
if [ "$*" = "--version" ]; then echo 'agy 1.5.32'; exit 0; fi
if [ "$*" = "acp --help" ]; then echo '  --stdio  Run over stdio'; exit 0; fi
if [ "$*" = "models" ]; then printf 'fixture-configured\tFixture Configured\n'; exit 0; fi
[ "$*" = "acp --stdio" ] || exit 10
[ -z "${AGY_APP_DATA_DIR:-}${GEMINI_DIR:-}${GEMINI_API_KEY:-}" ] || exit 23
printf '%s\n' "$@" > provider-argv
printf '%s\n' "$$" >> provider-pids
echo 'private-stderr-marker' >&2
has_fields() {
    for field do
        case "$line" in *"$field"*) ;; *) return 1;; esac
    done
}
IFS= read -r line || exit 11
has_fields '"method":"initialize"' '"clientCapabilities":{}' || exit 12
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"fake-agy","version":"fixture-version"}}}'
IFS= read -r line || exit 13
has_fields '"method":"session/new"' '"mcpServers":[]' || exit 14
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"f9bff36a-8b35-4a34-8be3-706623580c78","modes":{"currentModeId":"plan","availableModes":[{"id":"default"},{"id":"plan"}]},"configOptions":[{"id":"model","type":"select","currentValue":"fixture-default","options":[{"value":"fixture-configured"}]}]}}'
IFS= read -r line || exit 17
has_fields '"method":"session/set_config_option"' '"configId":"model"' '"value":"fixture-configured"' || exit 18
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","type":"select","currentValue":"fixture-configured"}]}}'
IFS= read -r line || exit 19
has_fields '"method":"session/set_mode"' '"modeId":"default"' || exit 20
printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'
if [ -f missing-mode ]; then exec cat; fi
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"f9bff36a-8b35-4a34-8be3-706623580c78","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}'
for request in 21 22 23; do
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/request_permission","id":'"$request"',"params":{"private":"private-acp-marker","options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"reject"}]}}'
    IFS= read -r line || exit 15
    has_fields '"id":'"$request" '"optionId":"reject"' '"outcome":"selected"' || exit 16
done
touch permission-refused
while [ ! -f overflow ]; do sleep 0.05; done
# An overlong unterminated frame must fence the bridge without waiting for LF.
dd if=/dev/zero bs=65536 count=17 2>/dev/null | tr '\000' x
exec cat
"#,
    );
    let _home = EnvGuard::set(&lock, "HOME", root.to_str().unwrap());
    let _agent_home = EnvGuard::set(
        &lock,
        "AGENT_HOME",
        root.join("agent-home").to_str().unwrap(),
    );
    let _xdg = EnvGuard::set(&lock, "XDG_RUNTIME_DIR", root.to_str().unwrap());
    let _model = EnvGuard::set(&lock, "AGENT_SESSION_AGY_MODEL", "fixture-configured");
    let _app_data = EnvGuard::set(&lock, "AGY_APP_DATA_DIR", "synthetic-override");
    let _gemini_dir = EnvGuard::set(&lock, "GEMINI_DIR", "synthetic-override");
    let _api_key = EnvGuard::set(&lock, "GEMINI_API_KEY", "synthetic-must-not-inherit");
    let _tmux = EnvGuard::remove(&lock, "TMUX");
    let _origin = EnvGuard::remove(&lock, "AGENT_SESSION_ID");

    // The default file agy 1.5.30 writes for a signed-in host must admit.
    let default_settings = root.join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(default_settings.parent().unwrap()).unwrap();
    fs::write(
        &default_settings,
        br#"{"colorScheme":"tokyo night","model":"Example Model (Medium)","statusLine":{"type":"","command":"","enabled":true},"trustedWorkspaces":["/example/workspace"]}"#,
    )
    .unwrap();
    fs::set_permissions(&default_settings, fs::Permissions::from_mode(0o600)).unwrap();

    let caller_workspace = root.join("caller-workspace");
    std::os::unix::fs::symlink(&workspace, &caller_workspace).unwrap();
    let start = |id| {
        let cli = cli::Cli::try_parse_from([
            "agent-session",
            "start",
            "--agent",
            "agy",
            "--id",
            id,
            "--cwd",
            caller_workspace.to_str().unwrap(),
            "--tmux-bin",
            tmux.0.to_str().unwrap(),
            "--agent-bin",
            provider.to_str().unwrap(),
        ])
        .unwrap();
        let cli::Command::Start(args) = cli.command else {
            panic!("start command")
        };
        crate::start_session(&context, *args, crate::StartFailureDisposition::ReturnError)
    };
    let started = start("agy-fixture");
    assert_eq!(
        started.as_ref().err().map(CliError::code),
        None,
        "the caller's symlinked cwd must resolve to the managed workspace"
    );
    let view = serde_json::to_value(started.unwrap().result).unwrap();
    assert_eq!(view["cwd"], workspace.to_str().unwrap());
    assert_eq!(view["startup"]["state"], "ready");
    assert_eq!(view["terminal"], "none");
    assert_eq!(view["session_mode"], "structured");
    assert_eq!(view["session_controls"]["clear"], true);
    assert_eq!(view["terminal_input"], "read_only");
    assert_eq!(
        view["attach_command"].as_str().expect("attach command"),
        format!(
            "env -u TMUX tmux attach -r -t {}",
            view["tmux_session"].as_str().expect("tmux session")
        )
    );
    // Resumable is a metadata property; consumers gate the action on
    // the session being stopped, not on this flag alone.
    assert_eq!(view["resumable"], true);
    assert_eq!(
        view["provider_resume"]["session_id"],
        "f9bff36a-8b35-4a34-8be3-706623580c78"
    );
    assert_ne!(
        view["session_incarnation"],
        view["provider_resume"]["session_id"]
    );

    let record = crate::load_session_record(&context, "agy-fixture").unwrap();
    let extra = &record.runtime.as_ref().unwrap().extra;
    assert_eq!(extra["agy_acp_credits"], "disabled");
    assert_eq!(extra.get("agy_acp_profile"), None);
    assert_eq!(extra["agy_acp_version"], "1.5.32");
    let socket = runtime_socket(&record).unwrap();
    let first = control::inspect(&context, &record).unwrap();
    let pid = first.processes.child.pid.to_string();
    assert_eq!(
        verify_stopped(&record).unwrap_err().reason(),
        "process-still-running",
    );
    assert_eq!(
        fs::read_to_string(workspace.join("provider-pids"))
            .unwrap()
            .trim(),
        pid
    );
    assert_ne!(first.processes.bridge.pid, first.processes.child.pid);
    assert_eq!(
        fs::read_to_string(workspace.join("provider-argv")).unwrap(),
        "acp\n--stdio\n"
    );

    for _ in 0..2 {
        let (_daemon, url) = launch_serve(&context, &tmux, &root);
        assert_serve_read_only(&url, &view["session_incarnation"]);
        let reloaded = crate::load_session_record(&context, "agy-fixture").unwrap();
        assert_eq!(control::inspect(&context, &reloaded).unwrap(), first);
    }
    let reloaded = crate::load_session_record(&context, "agy-fixture").unwrap();
    assert_eq!(
        ensure_terminal_writable(&reloaded).unwrap_err().code(),
        "session-terminal-input-read-only"
    );

    let mut stale = reloaded.clone();
    stale.runtime.as_mut().unwrap().generation += 1;
    assert_eq!(
        control::inspect(&context, &stale).unwrap_err().code(),
        "agy-runtime-binding-invalid"
    );

    let capture = crate::capture_visible_pane(
        &tmux.0,
        &crate::managed_tmux_pane_target(&record.tmux_session),
    )
    .unwrap();
    assert!(capture.contains("agy ACP ready, mode default"));
    assert!(!capture.contains("private-stderr-marker"));
    assert!(!capture.contains("private-acp-marker"));
    assert!(!capture.contains("private-attach-input"));
    assert!(workspace.join("permission-refused").is_file());

    fs::write(workspace.join("overflow"), b"").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while socket.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !socket.exists(),
        "oversized required frame must close control"
    );
    assert_eq!(
        check_attach(&context, &reloaded).unwrap_err().code(),
        "agy-bridge-unavailable"
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    while crate::session_status(&context, &tmux.0, &reloaded) != "stopped" {
        assert!(
            Instant::now() < deadline,
            "the held-launch wrapper did not stop"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let deleted = crate::delete_session(&context, "agy-fixture", tmux.0.clone()).unwrap();
    assert!(deleted.deleted);
    assert!(verify_stopped(&reloaded).is_ok());

    let settings = root.join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        br#"{"agentMode":"plan","toolPermission":"strict","permissions":{"allow":[],"ask":["command(*)"]}}"#,
    )
    .unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();

    fs::write(workspace.join("missing-mode"), b"").unwrap();
    let error = match start("agy-no-mode") {
        Ok(_) => panic!("an ACK without mode readback must refuse readiness"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "agy-autonomous-mode-unverified");
    let failed = crate::load_session_record(&context, "agy-no-mode").unwrap();
    assert!(failed.provider_resume.is_none());

    fs::remove_file(workspace.join("missing-mode")).unwrap();
    let launches = fs::read_to_string(workspace.join("provider-pids")).unwrap();
    fs::write(root.join("replace-provider"), b"").unwrap();
    let error = match start("agy-replaced-provider") {
        Ok(_) => panic!("a changed executable must be refused before ACP spawn"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "agy-autonomous-executable-unavailable");
    assert_eq!(
        fs::read_to_string(workspace.join("provider-pids")).unwrap(),
        launches
    );
    fs::remove_file(root.join("replace-provider")).unwrap();

    fs::write(root.join("inject-config"), b"").unwrap();
    let error = match start("agy-late-config") {
        Ok(_) => panic!("configuration introduced during the held launch must be refused"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "agy-autonomous-config-unverified");
    let direct = config::verify(&context, &workspace, &root).unwrap_err();
    assert_eq!(
        error.details().unwrap()["reason"],
        "workspace-customization"
    );
    assert_eq!(error.message(), direct.message());
    assert_eq!(
        fs::read_to_string(workspace.join("provider-pids")).unwrap(),
        launches
    );
}

pub(super) struct Daemon(std::process::Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) const BEARER: &str = "synthetic-operator-token";

pub(super) fn launch_serve(
    context: &CliContext,
    tmux: &Tmux,
    root: &Path,
) -> (Daemon, reqwest::Url) {
    launch_serve_with_env(context, tmux, root, &[])
}

/// A daemon whose environment also carries `extra`, for example a pinned
/// provider binary.
pub(super) fn launch_serve_with_env(
    context: &CliContext,
    tmux: &Tmux,
    root: &Path,
    extra: &[(&str, &Path)],
) -> (Daemon, reqwest::Url) {
    let endpoint = context.state_dir.join("coordination/daemon-endpoint.json");
    if endpoint.exists() {
        fs::remove_file(endpoint).unwrap();
    }
    let mut daemon = Daemon(
        agent_session_command(root)
            .env("AGENT_SESSION_TOKEN", BEARER)
            .envs(extra.iter().copied())
            .arg("--state-dir")
            .arg(&context.state_dir)
            .args(["serve", "--bind", "127.0.0.1:0", "--tmux-bin"])
            .arg(&tmux.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok((url, _)) = crate::coordination::remote::daemon_endpoint(context) {
            return (daemon, url);
        }
        assert!(daemon.0.try_wait().unwrap().is_none(), "serve exited");
        assert!(
            Instant::now() < deadline,
            "serve did not publish its loopback endpoint"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn serve_client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap()
}

fn assert_serve_read_only(url: &reqwest::Url, incarnation: &serde_json::Value) {
    let client = serve_client();
    let list: serde_json::Value = client
        .get(url.join("sessions").unwrap())
        .bearer_auth(BEARER)
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .unwrap();
    let session = &list["data"]["sessions"][0];
    assert_eq!(session["session_incarnation"], *incarnation);
    assert_eq!(session["terminal"], "none");
    assert_eq!(session["terminal_input"], "read_only");
    let send = client
        .post(url.join("sessions/agy-fixture/send").unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"keys":["enter"]}))
        .send()
        .unwrap();
    assert_eq!(send.status().as_u16(), 409);
    assert_eq!(
        send.json::<serde_json::Value>().unwrap()["error"]["code"],
        "session-terminal-input-read-only"
    );

    let send = client
        .post(url.join("sessions/agy-fixture/send").unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"text":"fixture prompt","keys":["enter"]}))
        .send()
        .unwrap();
    assert_eq!(send.status().as_u16(), 409);
    assert_eq!(
        send.json::<serde_json::Value>().unwrap()["error"]["code"],
        "agy-send-unsupported"
    );

    let interrupt = client
        .post(url.join("sessions/agy-fixture/interrupt").unwrap())
        .bearer_auth(BEARER)
        .json(&json!({"expected_session_incarnation":incarnation}))
        .send()
        .unwrap();
    // The scripted provider asks for permission outside any turn, which is
    // unattributable work: admission is closed and no cancellation is sent.
    assert_eq!(interrupt.status().as_u16(), 503);
    assert_eq!(
        interrupt.json::<serde_json::Value>().unwrap()["error"]["code"],
        "agy-interrupt-unavailable"
    );

    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
    let mut ws = url.join("sessions/agy-fixture/attach").unwrap();
    ws.set_scheme("ws").unwrap();
    let mut request = ws.as_str().into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {BEARER}").parse().unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(8), async {
                let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
                for input in [
                    json!({"keys":["enter"]}),
                    json!({"text":"private-attach-input"}),
                ] {
                    socket
                        .send(Message::Text(input.to_string().into()))
                        .await
                        .unwrap();
                    loop {
                        let message = socket.next().await.expect("attach remains open").unwrap();
                        assert!(
                            !message.is_close(),
                            "attach must continue streaming after refusal"
                        );
                        if let Message::Text(text) = message {
                            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                            if value["type"] == "input_rejected" {
                                assert_eq!(
                                    value["schema_version"],
                                    "agent-session.attach.event.v1"
                                );
                                assert_eq!(value["code"], "session-terminal-input-read-only");
                                assert_eq!(value["retryable"], false);
                                break;
                            }
                        }
                    }
                }
                socket.close(None).await.unwrap();
            })
            .await
            .expect("attach rejects both input frames within the deadline");
        });
}

#[test]
fn the_bridge_binding_is_refused_for_a_different_process_group() {
    let temp = tempfile::tempdir().unwrap();
    let context = crate::tests::test_context(temp.path());
    let id = crate::tests::create_test_record_id(&context, AgentKind::Agy, None, None);
    let mut record = crate::load_session_record(&context, &id).unwrap();
    let pane = crate::tests::TestProcessGroup::spawn();
    let pane_pid = pane.pid() as libc::pid_t;
    let launch_id = record.runtime.as_ref().map(|rt| rt.launch_id.clone());
    let identity = |process_group_id| crate::TmuxRuntimeIdentity {
        macos_boot_id: crate::capture_macos_boot_id(),
        launch_id: launch_id.clone(),
        session_id: "$91".to_owned(),
        pane_id: "%91".to_owned(),
        pane_pid,
        pane_start_time: None,
        process_group_id: Some(process_group_id),
        process_session_id: None,
        process_session_members: Vec::new(),
        control_group_members: Vec::new(),
        control_group: None,
        cgroup_mount: None,
        pid_namespace: None,
    };

    crate::persist_tmux_runtime_identity(&mut record, &identity(pane_pid)).unwrap();
    control::check_process_group(&record, pane_pid).unwrap();

    // A group the pane never led, such as the one a pane inherits before it
    // becomes its own leader, is not the live group of the bridge or the pane.
    let stale = pane_pid - 1;
    crate::persist_tmux_runtime_identity(&mut record, &identity(stale)).unwrap();
    assert_eq!(
        control::check_process_group(&record, pane_pid)
            .unwrap_err()
            .code(),
        "agy-runtime-binding-invalid"
    );
}
