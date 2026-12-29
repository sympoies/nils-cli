use super::cli::{
    fake_agent, fake_tmux, run, sha256_hex, tmux_calls,
    write_resumable_session_record_with_agent_bin,
};
use nils_test_support::cmd::CmdOutput;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Fixture {
    tmp: tempfile::TempDir,
    state: PathBuf,
    tmux: PathBuf,
    log: PathBuf,
    record: PathBuf,
}

impl Fixture {
    fn new(agent: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let cwd = tmp.path().join("repo");
        fs::create_dir(&cwd).unwrap();
        let (tmux, log) = fake_tmux(tmp.path());
        let backend = tmp.path().join("tmux-backend");
        fs::rename(&tmux, &backend).unwrap();
        // Inject a transient transport failure only after the test arms it.
        // All subsequent probes use the fixture's real live/stopped state.
        fs::write(
            &tmux,
            format!(
                r#"#!/bin/sh
if [ "$1" = has-session ] && [ -f "$AGENT_SESSION_FAKE_TMUX_LOG.permanent" ]; then
  case "$(cat "$AGENT_SESSION_FAKE_TMUX_LOG.permanent")" in
    exit-127) exit 127 ;;
    permission-denied) printf '%s\n' 'permission denied opening fixture socket' >&2; exit 1 ;;
  esac
fi
if [ "$1" = has-session ] && [ -f "$AGENT_SESSION_FAKE_TMUX_LOG.hung" ]; then
  sleep 30
  exit 42
fi
if [ "$1" = has-session ] && [ -f "$AGENT_SESSION_FAKE_TMUX_LOG.uncertain" ]; then
  if [ "${{RESUME_STATUS_PERSISTENT:-0}}" != 1 ]; then
    rm -f "$AGENT_SESSION_FAKE_TMUX_LOG.uncertain"
  fi
  printf '%s\n' 'server exited unexpectedly' >&2
  exit 1
fi
if [ "$1" = new-session ]; then
  rm -f "$AGENT_SESSION_FAKE_TMUX_LOG.killed"
fi
exec {} "$@"
"#,
                shell_words::quote(&backend.to_string_lossy()),
            ),
        )
        .unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
        let provider = fake_agent(tmp.path(), agent);
        let args = if agent == "codex" {
            vec![
                "resume",
                "resume-session-id",
                "--cd",
                cwd.to_str().unwrap(),
                "--no-alt-screen",
            ]
        } else {
            vec!["--resume", "resume-session-id"]
        };
        let session = write_resumable_session_record_with_agent_bin(
            &state,
            "resume-fixture",
            agent,
            "hs-resume-fixture",
            &cwd,
            &args,
            Some(&provider),
        );
        let fixture = Self {
            tmp,
            state,
            tmux,
            log,
            record: session.join("session.json"),
        };
        let first = fixture.resume(false);
        assert_eq!(first.code, 0, "{}", first.stdout_text());
        fixture
    }

    fn resume(&self, persistent: bool) -> CmdOutput {
        self.lifecycle("resume", &[], persistent)
    }

    fn lifecycle(&self, command: &str, options: &[&str], persistent: bool) -> CmdOutput {
        let mut args = vec![
            "--state-dir",
            self.state.to_str().unwrap(),
            command,
            "resume-fixture",
            "--tmux-bin",
            self.tmux.to_str().unwrap(),
            "--format",
            "json",
        ];
        args.extend_from_slice(options);
        run(
            self.tmp.path(),
            &args,
            &[
                ("AGENT_SESSION_FAKE_TMUX_LOG", self.log.to_str().unwrap()),
                ("AGENT_SESSION_FAKE_TMUX_ABSENT_BEFORE_LAUNCH", "1"),
                ("AGENT_SESSION_FAKE_TMUX_ABSENT_AFTER_KILL", "1"),
                (
                    "RESUME_STATUS_PERSISTENT",
                    if persistent { "1" } else { "0" },
                ),
            ],
        )
    }

    fn assert_conflict(&self, expected: &str, actual: Option<&str>) {
        let snapshot = || {
            let dir = self.record.parent().unwrap();
            ["session.json", "resume.json", "activity.json"]
                .map(|name| fs::read(dir.join(name)).ok())
        };
        let before = snapshot();
        let calls = tmux_calls(&self.log);
        for (command, force) in [("resume", false), ("restart", false), ("restart", true)] {
            let mut options = vec!["--expected-incarnation", expected];
            if force {
                options.push("--force");
            }
            let result = self.lifecycle(command, &options, false);
            assert_eq!(result.code, 65, "{command}: {}", result.stdout_text());
            let error = &result.stdout_json()["error"];
            assert_eq!(error["code"], "session-incarnation-conflict");
            assert_eq!(
                error["details"],
                json!({
                    "id": "resume-fixture",
                    "expected_session_incarnation": expected,
                    "actual_session_incarnation": actual,
                })
            );
            assert_eq!(snapshot(), before);
            assert_eq!(tmux_calls(&self.log), calls);
        }
    }

    fn arm_unknown(&self) {
        fs::write(self.log.with_extension("log.uncertain"), b"uncertain").unwrap();
    }

    fn kill(&self) {
        let record = self.stored();
        let identity = &record["delete_tmux_identity"];
        let target = identity["session_id"].as_str().unwrap();
        let group = identity["process_group_id"].as_i64().unwrap().to_string();
        // The shared fake maps managed names to numeric IDs. Kill that exact
        // ID so both aliases are absent, as for a real tmux session kill.
        let status = std::process::Command::new(&self.tmux)
            .args(["kill-session", "-t", target])
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &self.log)
            .env("AGENT_SESSION_FAKE_TMUX_PROCESS_GROUP_ID", group)
            .status()
            .unwrap();
        assert!(status.success());
        for target in [record["tmux_session"].as_str().unwrap(), target] {
            let probe = std::process::Command::new(&self.tmux)
                .args(["has-session", "-t", target])
                .env("AGENT_SESSION_FAKE_TMUX_LOG", &self.log)
                .output()
                .unwrap();
            assert_eq!(probe.status.code(), Some(1), "killed target: {target}");
        }
    }

    fn launches(&self) -> usize {
        tmux_calls(&self.log)
            .iter()
            .filter(|call| call.first().is_some_and(|arg| arg == "new-session"))
            .count()
    }

    fn stop_broker(&self) {
        // The fake tmux stops the fixture process group without executing the
        // real launch wrapper's broker stop after a provider exit.
        // Model that authenticated cleanup explicitly. macOS correctly refuses
        // to replace an unrevoked broker using absent process-group evidence.
        let record = self.stored();
        let incarnation = record["runtime"]["launch_id"].as_str().unwrap();
        let capability = self.record.parent().unwrap().join(format!(
            "coordination/capability-{}",
            sha256_hex(incarnation)
        ));
        let stopped = run(
            self.tmp.path(),
            &[
                "--state-dir",
                self.state.to_str().unwrap(),
                "broker",
                "stop",
                "--session",
                "resume-fixture",
                "--capability-file",
                capability.to_str().unwrap(),
                "--format",
                "json",
            ],
            &[],
        );
        assert_eq!(stopped.code, 0, "{}", stopped.stdout_text());
    }

    fn stored(&self) -> Value {
        serde_json::from_slice(&fs::read(&self.record).unwrap()).unwrap()
    }
}

#[test]
fn lifecycle_rejects_replaced_incarnation_before_runtime_effects() {
    let fixture = Fixture::new("claude");
    let first = fixture.stored();
    let old = first["runtime"]["launch_id"].as_str().unwrap();
    fixture.kill();
    fixture.stop_broker();
    let resumed = fixture.lifecycle("resume", &["--expected-incarnation", old], false);
    assert_eq!(resumed.code, 0, "{}", resumed.stdout_text());
    let replacement = fixture.stored();
    let current = replacement["runtime"]["launch_id"].as_str().unwrap();
    assert_ne!(old, current);
    fixture.assert_conflict(old, Some(current));
    let running = fixture.lifecycle("resume", &["--expected-incarnation", current], false);
    assert_eq!(running.code, 0, "{}", running.stdout_text());
    assert_eq!(fixture.launches(), 2);
    fixture.kill();
    fixture.stop_broker();
    fixture.assert_conflict(old, Some(current));
}

#[test]
fn lifecycle_refuses_an_unavailable_incarnation() {
    let fixture = Fixture::new("claude");
    let initial = fixture.stored();
    let old = initial["runtime"]["launch_id"].as_str().unwrap();
    fixture.kill();
    fixture.stop_broker();
    for empty_id in [false, true] {
        for name in ["session.json", "resume.json"] {
            let path = fixture.record.with_file_name(name);
            let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            doc["runtime"] = initial["runtime"].clone();
            if empty_id {
                doc["runtime"]["launch_id"] = json!("");
            } else {
                doc["runtime"] = Value::Null;
            }
            fs::write(path, serde_json::to_vec(&doc).unwrap()).unwrap();
        }
        fixture.assert_conflict(old, None);
    }
}

#[test]
fn resume_status_recovers_immediately_after_runtime_kill_with_broker_cleanup() {
    for agent in ["codex", "claude"] {
        let fixture = Fixture::new(agent);
        let before = fixture.stored();
        fixture.kill();
        fixture.stop_broker();
        fixture.arm_unknown();
        // Immediately resume: no heartbeat-expiry wait or caller retry.
        let resumed = fixture.resume(false);
        assert_eq!(resumed.code, 0, "{}", resumed.stdout_text());
        let after = fixture.stored();
        assert_eq!(after["id"], before["id"]);
        assert_eq!(after["tmux_session"], before["tmux_session"]);
        assert_eq!(after["provider_resume"], before["provider_resume"]);
        assert_eq!(after["runtime"]["generation"], json!(3));
        assert_ne!(
            after["runtime"]["launch_id"],
            before["runtime"]["launch_id"]
        );
        assert_eq!(fixture.launches(), 2);
        let again = fixture.resume(false);
        assert_eq!(again.code, 0, "{}", again.stdout_text());
        assert_eq!(fixture.launches(), 2, "resume must not launch twice");
    }
}

#[test]
fn resume_status_transient_unknown_then_running_is_idempotent() {
    let fixture = Fixture::new("claude");
    let before = fixture.stored();
    fixture.arm_unknown();
    let resumed = fixture.resume(false);
    assert_eq!(resumed.code, 0, "{}", resumed.stdout_text());
    assert_eq!(fixture.stored(), before);
    assert_eq!(fixture.launches(), 1);
}

#[test]
fn resume_status_persistent_unknown_is_bounded_and_retryable() {
    let fixture = Fixture::new("claude");
    fixture.kill();
    let before = fixture.stored();
    fixture.arm_unknown();
    let started = Instant::now();
    let launch = before["runtime"]["launch_id"].as_str().unwrap();
    let resumed = fixture.lifecycle("resume", &["--expected-incarnation", launch], true);
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(resumed.code, 1);
    let error = &resumed.stdout_json()["error"];
    assert_eq!(error["code"], "session-status-unknown");
    assert_eq!(error["details"]["retryable"], true);
    assert_eq!(error["details"]["next_action"], "retry-resume");
    assert_eq!(fixture.stored(), before);
    assert_eq!(fixture.launches(), 1, "unknown status must never launch");
}

#[test]
fn resume_status_hung_probe_respects_total_budget() {
    let fixture = Fixture::new("claude");
    fixture.kill();
    let before = fixture.stored();
    fs::write(fixture.log.with_extension("log.hung"), b"hung").unwrap();
    let started = Instant::now();
    let resumed = fixture.resume(false);
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(resumed.code, 1);
    assert_eq!(
        resumed.stdout_json()["error"]["code"],
        "session-status-unknown"
    );
    assert_eq!(fixture.stored(), before);
    assert_eq!(fixture.launches(), 1);
}

#[test]
fn resume_status_concurrent_requests_launch_one_replacement() {
    let fixture = Fixture::new("claude");
    fixture.kill();
    fixture.stop_broker();
    fixture.arm_unknown();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| fixture.resume(false));
        let second = scope.spawn(|| fixture.resume(false));
        let results = [first.join().unwrap(), second.join().unwrap()];
        assert!(
            results.iter().any(|resumed| resumed.code == 0),
            "{:?}",
            results
                .iter()
                .map(CmdOutput::stdout_text)
                .collect::<Vec<_>>()
        );
        for resumed in results {
            if resumed.code != 0 {
                // A waiter that observed the old incarnation before taking the
                // lock is refused after the first caller replaces it.
                assert_eq!(
                    resumed.stdout_json()["error"]["code"],
                    "session-runtime-changed"
                );
            }
        }
    });
    assert_eq!(fixture.launches(), 2);
    assert_eq!(fixture.stored()["runtime"]["generation"], 3);
}

#[cfg(target_os = "macos")]
#[test]
fn resume_status_raw_kill_preserves_macos_broker_retirement_requirement() {
    let fixture = Fixture::new("claude");
    fixture.kill();
    fixture.arm_unknown();
    let resumed = fixture.resume(false);
    assert_eq!(resumed.code, 1, "{}", resumed.stdout_text());
    let error = &resumed.stdout_json()["error"];
    // The transient tmux error was retried successfully, but cannot authorize
    // revoking a controller's retained coordination capability.
    assert_eq!(error["code"], "coordination-runtime-unverified");
    assert_eq!(error["details"]["proof_step"], "process-group-probe");
}

#[test]
fn resume_status_permanent_probe_failure_is_not_retryable() {
    for cause in ["exit-127", "permission-denied", "missing-executable"] {
        let fixture = Fixture::new("claude");
        fixture.kill();
        let before = fixture.stored();
        if cause == "missing-executable" {
            fs::rename(&fixture.tmux, fixture.tmp.path().join("disabled-tmux")).unwrap();
        } else {
            fs::write(fixture.log.with_extension("log.permanent"), cause).unwrap();
        }
        let resumed = fixture.resume(false);
        assert_eq!(resumed.code, 1, "{cause}");
        let error = &resumed.stdout_json()["error"];
        assert_eq!(error["code"], "session-status-unknown", "{cause}");
        assert_eq!(error["details"]["retryable"], false, "{cause}");
        assert_eq!(error["details"]["next_action"], "inspect-tmux", "{cause}");
        assert_eq!(fixture.stored(), before);
        assert_eq!(fixture.launches(), 1);
    }
}
