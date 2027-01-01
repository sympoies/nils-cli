//! Canonical Codex admission using only disposable provider fixtures.
use super::*;
use pretty_assertions::assert_eq;

pub(crate) const SINGLE_FILE_MODE: &str = "legacy"; // stale-audit: keep-contract

pub(super) fn fixture() -> Fixture {
    configure(Fixture::new())
}

pub(super) fn configure(f: Fixture) -> Fixture {
    fs::create_dir_all(f.root.join("sessions/2026/01/01")).unwrap();
    fs::write(f.root.join(format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl")),
        json!({"type":"session_meta","payload":{"id":CONVERSATION,"cwd":f.tmp.path(),"source":"cli","timestamp":"2026-01-01T00:00:00Z"}}).to_string()).unwrap();
    assert!(
        nils_provider_resume::resolve_resume_source_in_config_dir(
            nils_provider_resume::ResumeProvider::Codex,
            &f.root,
            CONVERSATION
        )
        .is_ok()
    );
    let mut source: Value =
        serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
    source["agent"] = json!("codex");
    source["provider_resume"]["provider"] = json!("codex");
    source["codex_account_binding"] = json!({"schema_version":"agent-session.codex-account-binding.v1",
        "selected_account":"original","revision":1,"state":"bound","applied_runtime_id":"source-runtime","updated_at":"2026-01-01T00:00:00Z"});
    source
        .as_object_mut()
        .unwrap()
        .remove("claude_account_binding");
    fs::write(f.record_path("source"), source.to_string()).unwrap();
    install_tools(f.tmp.path(), &f.tmp.path().join("provider"));
    f
}

pub(crate) fn install_tools(dir: &Path, provider: &Path) {
    executable(
        &dir.join("broker"),
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> {}
[ "$1" = list ] || exit 64
printf '%s\n' '{{"schema_version":"agent-session.codex-auth-broker.v1","accounts":[{{"account":"original"}}]}}'
"#,
            shell_words::quote(dir.join("broker-calls").to_str().unwrap())
        ),
    );
    executable(
        provider,
        r#"#!/bin/sh
case "$*" in
--version) echo 'codex-cli 0.145.0';;
--help) echo '  --no-daemon';;
'app-server --help') echo '--listen <URL> unix://PATH';;
*) exit 1;;
esac
"#,
    );
}
pub(super) fn run(f: &Fixture, extra: &[&str]) -> nils_test_support::cmd::CmdOutput {
    run_at(
        f.tmp.path(),
        &f.root,
        &f.tmp.path().join("provider"),
        extra,
        &[],
    )
}

pub(crate) fn run_at(
    dir: &Path,
    root: &Path,
    provider: &Path,
    extra: &[&str],
    env: &[(&str, &str)],
) -> nils_test_support::cmd::CmdOutput {
    let (_runtime, socket) = nils_test_support::short_socket_path("resume.sock");
    let runtime_root = socket.parent().unwrap();
    fs::set_permissions(runtime_root, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime_before = deleted_source::snapshot(runtime_root);
    let options = CmdOptions::new()
        .with_env_remove_prefix("AGENT_SESSION_")
        .with_env("HOME", dir.to_str().unwrap())
        .with_env("CODEX_HOME", root.to_str().unwrap())
        .with_env("XDG_RUNTIME_DIR", runtime_root.to_str().unwrap())
        .with_env("AGENT_HOME", dir.join("agent-home").to_str().unwrap())
        .with_env(
            "AGENT_SESSION_CODEX_ACCOUNT_BROKER",
            &json!([dir.join("broker")]).to_string(),
        )
        .with_env("AGENT_SESSION_CODEX_BIN", provider.to_str().unwrap())
        .with_env("AGENT_SESSION_TMUX_BIN", dir.join("tmux").to_str().unwrap())
        .with_env(
            "AGENT_SESSION_FAKE_TMUX_LOG",
            dir.join("tmux.log").to_str().unwrap(),
        )
        .with_env("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1");
    let options = options.with_envs(env);
    let state = dir.join("state");
    let mut args = vec![
        "--state-dir",
        state.to_str().unwrap(),
        "--host",
        "test-machine",
        "start",
        "--agent",
        "codex",
        "--resume",
        CONVERSATION,
        "--format",
        "json",
    ];
    args.extend_from_slice(extra);
    let out = run_resolved("agent-session", &args, &options);
    if extra.contains(&"--check-resume") {
        assert_eq!(
            deleted_source::snapshot(runtime_root),
            runtime_before,
            "preflight must not prepare a socket directory"
        );
    }
    out
}
#[test]
fn codex_options_required_on_resume() {
    check_options(&["--agent-arg=CANARY"]);
}

#[test]
fn codex_options_required_on_preflight() {
    check_options(&["--check-resume", "--agent-arg=CANARY"]);
}

fn check_options(extra: &[&str]) {
    let f = fixture();
    executable(
        &f.tmp.path().join("provider"),
        r#"#!/bin/sh
touch "$CODEX_HOME/invoked"
case "$*" in
--version) echo 'codex-cli 0.177.3';;
'app-server --help') echo '--listen <URL> unix://PATH';;
*) exit 1;;
esac
"#,
    );
    let before = deleted_source::snapshot(&f.state);
    let history = deleted_source::snapshot(&f.root);
    let out = run(&f, extra);
    assert_eq!(out.code, 64);
    let error = &out.stdout_json()["error"];
    assert_eq!(error["code"], "reserved-agent-arg");
    assert_eq!(
        error["details"],
        json!({"session_created":false,"safe_to_retry":false})
    );
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("only options") && message.contains("start --resume"));
    assert!(!out.stdout_text().contains("CANARY"));
    assert!(!out.stderr_text().contains("CANARY"));
    assert_eq!(deleted_source::snapshot(&f.state), before);
    assert_eq!(deleted_source::snapshot(&f.root), history);
    assert!(!f.tmp.path().join("broker-calls").exists());
    assert!(!f.tmp.path().join("tmux.log").exists());
}

#[test]
fn codex_preflight_is_exact_read_only_and_resolves_original_account() {
    let f = fixture();
    let before = deleted_source::snapshot(&f.state);
    let history = deleted_source::snapshot(&f.root);
    let out = run(
        &f,
        &["--check-resume", "--prompt-file", "/nonexistent/prompt"],
    );
    assert_eq!(
        out.stdout_json(),
        json!({"schema_version":"cli.agent-session.resume-preflight.v1","ok":true,
        "data":{"agent":"codex","provider_session_id":CONVERSATION,"machine":"test-machine","account":"original"}})
    );
    assert_eq!(deleted_source::snapshot(&f.state), before);
    assert_eq!(deleted_source::snapshot(&f.root), history);
    assert!(
        fs::read_to_string(f.tmp.path().join("broker-calls"))
            .unwrap()
            .lines()
            .all(|line| line == "list --format json")
    );
}
#[test]
fn codex_start_uses_same_conversation_new_managed_id_and_normal_registration() {
    let f = fixture();
    super::super::cli::fake_tmux(f.tmp.path());
    let source = fs::read(f.record_path("source")).unwrap();
    let out = run(
        &f,
        &[
            "--id",
            "replacement",
            "--no-parent",
            "--role",
            "coordinator",
            "--workspace",
            "example",
            "--issue",
            "example/project#7",
            "--title",
            "Resume fixture",
            "--title-mode",
            "pinned",
            "--prompt",
            "fixture bootstrap",
            "--agent-arg=--model",
            "--agent-arg=fixture-model",
            "--agent-arg=--no-daemon",
            "--paste-delay-ms",
            "0",
        ],
    );
    assert_eq!(out.code, 0, "{} {}", out.stdout_text(), out.stderr_text());
    assert_eq!(
        out.stdout_json()["schema_version"],
        "cli.agent-session.start.v1"
    );
    assert_eq!(out.stdout_json()["data"]["session"]["id"], "replacement");
    let created: Value =
        serde_json::from_slice(&fs::read(f.record_path("replacement")).unwrap()).unwrap();
    assert_eq!(created["provider_resume"]["session_id"], CONVERSATION);
    assert_eq!(
        created["provider_resume"]["resume_args"],
        json!([
            "resume",
            CONVERSATION,
            "--cd",
            f.tmp.path(),
            "--no-alt-screen"
        ])
    );
    assert_eq!(
        created["codex_account_binding"]["selected_account"],
        "original"
    );
    assert_eq!(created["role"], "coordinator");
    assert_eq!(created["workspace"], "example");
    assert_eq!(created["title_mode"], "pinned");
    assert_eq!(created["work"]["issues"][0]["number"], 7);
    assert_eq!(fs::read(f.record_path("source")).unwrap(), source);
    let calls = fs::read_to_string(f.tmp.path().join("tmux.log")).unwrap();
    assert!(calls.contains(CONVERSATION));
    assert!(!calls.contains("--session-id"));
    assert!(calls.contains("fixture-model"));
    assert!(calls.contains("--remote"));
    assert!(!calls.contains("--no-daemon"));
    assert_eq!(
        fs::read_to_string(f.state.join("sessions/replacement/prompt.md")).unwrap(),
        "fixture bootstrap"
    );
}

#[test]
fn codex_admission_refuses_wrong_account_capability_and_unsafe_sources() {
    use std::os::fd::AsRawFd;
    for case in [
        "wrong-account",
        "missing-account",
        "unlisted",
        "broker-unavailable",
        "capability",
        "history",
        "cwd",
        "live",
        "unknown",
        "busy",
        "second-account",
        "pending-switch",
        "reserved-args",
        "alternate-provider",
    ] {
        let f = fixture();
        let mut extra = Vec::new();
        let mut held = None;
        let expected = match case {
            "reserved-args" => {
                extra.push("--agent-arg=--last");
                "resume-unsupported"
            }
            "alternate-provider" => {
                extra.push("--agent-arg=--oss");
                "resume-unsupported"
            }
            "wrong-account" => {
                extra.extend(["--account", "different"]);
                "resume-account-mismatch"
            }
            "missing-account" | "pending-switch" => {
                let mut source: Value =
                    serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
                if case == "missing-account" {
                    source
                        .as_object_mut()
                        .unwrap()
                        .remove("codex_account_binding");
                } else {
                    source["codex_account_next"] = json!({"schema_version":"agent-session.codex-account-next.v1", "account":"other","revision":1,"state":"queued","updated_at":"2026-01-01T00:00:00Z"});
                }
                fs::write(f.record_path("source"), source.to_string()).unwrap();
                "resume-source-unknown"
            }
            "unlisted" => {
                executable(
                    &f.broker,
                    "#!/bin/sh\necho '{\"schema_version\":\"agent-session.codex-auth-broker.v1\",\"accounts\":[]}'\n",
                );
                "resume-account-mismatch"
            }
            "broker-unavailable" => {
                executable(&f.broker, "#!/bin/sh\nexit 64\n");
                "resume-unsupported"
            }
            "capability" => {
                executable(
                    &f.tmp.path().join("provider"),
                    "#!/bin/sh\necho 'codex-cli 0.1.0'\n",
                );
                "resume-unsupported"
            }
            "history" => {
                fs::remove_file(
                    f.root
                        .join(format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl")),
                )
                .unwrap();
                "resume-history-missing"
            }
            "cwd" => {
                extra.extend(["--cwd", "/"]);
                "resume-unsupported"
            }
            "live" => {
                executable(&f.tmux, "#!/bin/sh\nexit 0\n");
                "resume-source-live"
            }
            "unknown" => {
                executable(&f.tmux, "#!/bin/sh\nexit 2\n");
                "resume-source-unknown"
            }
            "second-account" => {
                let mut source: Value =
                    serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
                source["id"] = json!("second");
                source["codex_account_binding"]["selected_account"] = json!("different");
                fs::create_dir_all(f.state.join("sessions/second")).unwrap();
                fs::write(f.record_path("second"), source.to_string()).unwrap();
                fs::write(f.state.join("session-locks/second.lock"), "").unwrap();
                "resume-source-unknown"
            }
            "busy" => {
                let file = fs::File::open(f.state.join("session-locks/source.lock")).unwrap();
                assert_eq!(
                    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                    0
                );
                held = Some(file);
                "resume-source-live"
            }
            _ => unreachable!(),
        };
        let before = deleted_source::snapshot(&f.state);
        for checking in [true, false] {
            let mut args = extra.clone();
            args.extend(["--id", "blocked"]);
            if checking {
                args.push("--check-resume");
            }
            let out = run(&f, &args);
            assert_eq!(
                out.stdout_json()["error"]["code"],
                expected,
                "{case}: {}",
                out.stdout_text()
            );
            assert_eq!(
                out.stdout_json()["error"]["details"],
                json!({"session_created":false,"safe_to_retry":false}),
                "{case}"
            );
            assert_eq!(deleted_source::snapshot(&f.state), before, "{case}");
        }
        drop(held);
    }
}

#[test]
fn codex_start_rechecks_sources_and_history_after_runtime_preparation() {
    for case in ["account", "history", "new-source"] {
        let f = fixture();
        assert_eq!(run(&f, &["--check-resume"]).code, 0);
        let quote = |p: &Path| shell_words::quote(p.to_str().unwrap()).into_owned();
        let hook = match case {
            "history" => format!(
                "rm -- {}",
                quote(
                    &f.root
                        .join(format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl"))
                )
            ),
            _ => {
                let mut source: Value =
                    serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
                let target = if case == "account" {
                    source["codex_account_binding"]["selected_account"] = json!("other");
                    f.record_path("source")
                } else {
                    source["id"] = json!("late-source");
                    source["codex_account_binding"]["state"] = json!("pending");
                    fs::create_dir_all(f.state.join("sessions/late-source")).unwrap();
                    fs::write(f.state.join("session-locks/late-source.lock"), "").unwrap();
                    f.record_path("late-source")
                };
                let staged = f.tmp.path().join("raced-source");
                fs::write(&staged, source.to_string()).unwrap();
                format!("cp {} {}", quote(&staged), quote(&target))
            }
        };
        on_prepare(
            &f.tmp.path().join("provider"),
            &f.tmp.path().join("probe-count"),
            &hook,
        );
        let out = run(&f, &["--id", "raced"]);
        let expected = match case {
            "history" => "resume-history-missing",
            "account" => "resume-account-mismatch",
            _ => "resume-source-unknown",
        };
        assert_eq!(
            out.stdout_json()["error"]["code"],
            expected,
            "{case}: {}",
            out.stdout_text()
        );
        assert_eq!(
            out.stdout_json()["error"]["details"],
            json!({"session_created":false,"safe_to_retry":false})
        );
        assert!(!f.state.join("sessions/raced").exists());
        assert!(!f.tmp.path().join("tmux.log").exists());
    }
}

#[test]
fn codex_preflight_uses_retained_provider_root_without_default_history_fallback() {
    let f = fixture();
    let retained = f.tmp.path().join("retained-provider");
    fs::rename(&f.root, &retained).unwrap();
    let mut source: Value =
        serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
    source["runtime"]["agent_profile_provider_config_dir"] = json!(retained);
    fs::write(f.record_path("source"), source.to_string()).unwrap();
    let out = run(&f, &["--check-resume"]);
    assert_eq!(out.code, 0, "{}", out.stdout_text());
    assert_eq!(out.stdout_json()["data"]["account"], "original");
    fs::remove_file(retained.join(format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl")))
        .unwrap();
    fs::create_dir_all(f.root.join("sessions")).unwrap();
    fs::write(f.root.join(format!("sessions/rollout-{CONVERSATION}.jsonl")),
        json!({"type":"session_meta","payload":{"id":CONVERSATION,"cwd":f.tmp.path(),"source":"cli","timestamp":"2026-01-01T00:00:00Z"}}).to_string()).unwrap();
    let out = run(&f, &["--check-resume"]);
    assert_eq!(out.stdout_json()["error"]["code"], "resume-history-missing");
}

#[test]
fn move_source_plan_checks_incarnation_and_returns_portable_metadata_read_only() {
    const LAUNCH: &str = "00000000-0000-4000-8000-000000000010";
    const OTHER_LAUNCH: &str = "00000000-0000-4000-8000-000000000011";
    let f = fixture();
    let mut source: Value =
        serde_json::from_slice(&fs::read(f.record_path("source")).unwrap()).unwrap();
    let cwd = fs::canonicalize(f.tmp.path()).unwrap();
    source["cwd"] = json!(cwd);
    fs::write(
        f.root
            .join(format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl")),
        json!({"type":"session_meta","payload":{"id":CONVERSATION,"cwd":cwd,"source":"cli",
            "timestamp":"2026-01-01T00:00:00Z"}})
        .to_string(),
    )
    .unwrap();
    source["runtime"]["launch_id"] = json!(LAUNCH);
    source["runtime"]["agent_profile_provider_config_dir"] = json!(f.root);
    source["codex_account_binding"]["applied_runtime_id"] = json!(LAUNCH);
    source["tmux_runtime_never_launched"] = json!(LAUNCH);
    fs::write(f.record_path("source"), source.to_string()).unwrap();
    let before = deleted_source::snapshot(&f.state);
    let options = CmdOptions::new()
        .with_env_remove_prefix("AGENT_SESSION_")
        .with_env("HOME", f.tmp.path().to_str().unwrap())
        .with_env(
            "AGENT_HOME",
            f.tmp.path().join("agent-home").to_str().unwrap(),
        )
        .with_env("CODEX_HOME", f.root.to_str().unwrap())
        .with_env("AGENT_SESSION_TMUX_BIN", f.tmux.to_str().unwrap())
        .with_env("AGENT_SESSION_RESUME_MOVE_HOST", "host-a");
    let plan = |incarnation| {
        run_resolved(
            "agent-session",
            &[
                "--state-dir",
                f.state.to_str().unwrap(),
                "resume-move",
                "plan",
                "--session",
                "source",
                "--incarnation",
                incarnation,
                "--destination",
                "host-b",
                "--format",
                "json",
            ],
            &options,
        )
    };

    let result = plan(LAUNCH);
    assert_eq!(result.code, 0, "{}", result.stderr_text());
    let response = result.stdout_json();
    assert_eq!(
        response["schema_version"],
        "cli.agent-session.resume-move-plan.v1"
    );
    assert_eq!(response["data"]["source_session_id"], "source");
    assert_eq!(response["data"]["source_incarnation"], LAUNCH);
    assert_eq!(response["data"]["source_host"], "host-a");
    assert_eq!(response["data"]["destination_host"], "host-b");
    assert_eq!(response["data"]["provider"], "codex");
    assert_eq!(response["data"]["provider_session_id"], CONVERSATION);
    assert_eq!(response["data"]["account"], "original");
    assert_eq!(response["data"]["history"]["role"], "codex_rollout");
    assert_eq!(
        response["data"]["history"]["relative_path"],
        format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl")
    );
    assert!(
        !result
            .stdout_text()
            .contains(f.tmp.path().to_str().unwrap())
    );

    assert_eq!(response["data"]["history_mode"], SINGLE_FILE_MODE);
    let path = f
        .root
        .join(format!("sessions/2026/01/01/rollout-{CONVERSATION}.jsonl"));
    let mut meta: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for mode in [
        json!("paginated"),
        json!("future"),
        json!(null),
        json!(7),
        json!({(SINGLE_FILE_MODE): null}),
    ] {
        meta["payload"]["history_mode"] = mode;
        fs::write(&path, meta.to_string()).unwrap();
        let refused = plan(LAUNCH);
        assert_ne!(refused.code, 0);
        assert_eq!(
            refused.stdout_json()["error"]["code"],
            "resume-move-history-unsupported"
        );
    }
    meta["payload"]["history_mode"] = json!(SINGLE_FILE_MODE);
    meta["payload"]["history_base"] = json!(null);
    fs::write(&path, meta.to_string()).unwrap();
    assert_eq!(
        plan(LAUNCH).stdout_json()["data"]["history_mode"],
        SINGLE_FILE_MODE
    );
    let misplaced = f.root.join("sessions/other.jsonl");
    fs::rename(path, &misplaced).unwrap();
    assert_eq!(
        plan(LAUNCH).stdout_json()["error"]["code"],
        "resume-move-history-unsupported"
    );
    fs::remove_file(misplaced).unwrap();
    assert_eq!(
        plan(LAUNCH).stdout_json()["error"]["code"],
        "resume-move-history-unsupported"
    );
    let refused = plan(OTHER_LAUNCH);
    assert_ne!(refused.code, 0);
    assert_eq!(
        refused.stdout_json()["error"]["code"],
        "resume-move-session-mismatch"
    );
    assert_eq!(deleted_source::snapshot(&f.state), before);
}

#[path = "reconnect.rs"]
mod reconnect;

pub(crate) fn on_prepare(provider: &Path, counter: &Path, hook: &str) {
    // The first two probes belong to observational and guarded admission.
    // The third is start-only runtime preparation, before final admission.
    let counter = shell_words::quote(counter.to_str().unwrap());
    let script = fs::read_to_string(provider).unwrap();
    executable(
            provider,
            &script.replace(
                "--version) echo",
                &format!("--version) count=$(cat {counter} 2>/dev/null || printf 0); count=$((count + 1)); printf '%s\\n' \"$count\" > {counter}; if [ \"$count\" -eq 3 ]; then {hook}; fi; echo"),
            ),
        );
}
