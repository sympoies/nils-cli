use super::*;
use crate::restart::test_control;
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::io::Write;

struct Fixture {
    tmp: tempfile::TempDir,
    context: CliContext,
    record: SessionRecord,
    tmux: std::path::PathBuf,
    _bin: EnvGuard,
}

impl Fixture {
    fn new(lock: &GlobalStateLock) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let (context, record, tmux, _bin) = claude_fixture(lock, &tmp, "idle");
        Self {
            tmp,
            context,
            record,
            tmux,
            _bin,
        }
    }

    fn event(&self, id: &str, turn: &str, kind: &str, fields: Value) {
        let mut event = json!({
            "schema_version": activity::TURN_EVENT_VERSION, "event_id": id,
            "runtime_id": self.record.runtime.as_ref().unwrap().launch_id,
            "provider": "claude", "provider_session_id": "old-conversation",
            "provider_turn_id": turn, "kind": kind,
            "confidence": "observed", "source_kind": "provider_hook",
        });
        event
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        activity::ingest_event(
            &self.context,
            &self.record.id,
            serde_json::from_value(event).unwrap(),
        )
        .unwrap();
    }

    fn start(&self, tool: bool) {
        self.event("start", "turn", "turn_started", json!({}));
        if tool {
            self.event(
                "bash",
                "turn",
                "progress",
                json!({"tool_call": {
                    "phase": "started", "tool_name": "Bash",
                    "call_id": format!("local:v1:{}", "a".repeat(64)),
                    "input_digest": format!("local:v1:{}", "b".repeat(64))
                }}),
            );
        }
    }

    fn stop(&self, turn: &str, reason: &str) {
        self.event(
            &format!("stop-{turn}"),
            turn,
            "stop_observed",
            json!({
                "completion_candidate": reason == "candidate",
                "completion_candidate_reason": reason
            }),
        );
    }

    fn idle_prompt(&self) {
        self.event("idle", "turn", "turn_completed", json!({}));
    }

    fn open_tools(&self) -> Option<bool> {
        activity::pending::open_claude_tools(&self.context, &self.record)
    }

    // Exercise one waiting admission under its normal fences without retry sleeps.
    fn refusal(&self) -> CliError {
        let options = ClearOptions {
            wait_idle: Some(2),
            ..Default::default()
        };
        let mut attempt = clear::Attempt::start(&self.context, &self.record, &options).unwrap();
        let _lock = acquire_session_record_lock(&self.context, &self.record.id).unwrap();
        let error = admit_clear(
            &self.context,
            &self.record,
            &self.tmux,
            Some(Instant::now() + Duration::from_secs(2)),
            &options,
            &mut attempt,
        )
        .unwrap_err();
        assert!(!self.tmp.path().join("submissions").exists());
        error
    }

    fn assert_refused(&self) {
        activity::shadow::sample_claude_idle(&self.context, &self.record);
        assert_eq!(self.open_tools(), Some(true));
        let error = self.refusal();
        assert_eq!(error.details().unwrap()["state"], "provider-tool-pending");
    }

    fn confirm_clear(&self, tool: bool) {
        let _events = test_control::install_events(self.tmp.path());
        let old = self.record.clone();
        let observer = test_control::on(
            &self.context,
            test_control::Phase::ClearSubmitted,
            "",
            move |context, _| {
                let path = session_dir(context, &old.id).join("activity.shadow.json");
                let shadow: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                assert_eq!(
                    shadow["observation"]["tool_calls_closed"],
                    json!(tool.then_some("closed-at-turn-end"))
                );
                observe_native(context, &old, "new-conversation").unwrap();
            },
        );
        let began = Instant::now();
        let result = operation(
            &self.context,
            ConversationArgs {
                id: self.record.id.clone(),
                expect_idle: true,
                timeout: 1,
                tmux_bin: Some(self.tmux.clone()),
                format: crate::OutputFormat::Json,
            },
            Operation::Clear(ClearOptions {
                wait_idle: Some(2),
                ..Default::default()
            }),
        );
        eprintln!("clear including confirmation: {:?}", began.elapsed());
        assert!(result.is_ok(), "expected a confirmed clear, got {result:?}");
        let view = result.unwrap();
        observer.join().unwrap();
        assert_eq!(view.new_provider_session_id, "new-conversation");
        assert_eq!(
            serde_json::to_value(view.receipt).unwrap()["outcome"],
            "completed"
        );
        assert_eq!(
            fs::read_to_string(self.tmp.path().join("submissions")).unwrap(),
            "/clear\n"
        );
        assert_eq!(
            fs::read_to_string(self.tmp.path().join("keys")).unwrap(),
            "Enter\n"
        );
    }
}

#[test]
fn matching_idle_prompt_before_sampling_still_allows_verified_tool_closure() {
    let lock = GlobalStateLock::new();
    let f = Fixture::new(&lock);
    f.start(true);
    f.stop("turn", "candidate");
    f.idle_prompt();
    assert_eq!(f.open_tools(), Some(true));
    f.confirm_clear(true);
}

#[test]
fn stopped_bash_without_result_and_tool_free_control_clear_once() {
    let lock = GlobalStateLock::new();
    for tool in [true, false] {
        let f = Fixture::new(&lock);
        f.start(tool);
        f.stop("turn", "candidate");
        f.confirm_clear(tool);
    }
}

#[cfg(target_os = "linux")]
fn watch_reads(path: &Path) -> fs::File {
    use std::os::{fd::FromRawFd, unix::ffi::OsStrExt};
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: transfer the new descriptor once and keep the path live for the call.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    assert!(fd >= 0);
    let file = unsafe { fs::File::from_raw_fd(fd) };
    assert!(
        unsafe { libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_OPEN | libc::IN_ACCESS) } >= 0
    );
    file
}

#[test]
fn waiting_clear_does_not_scan_claude_history() {
    let lock = GlobalStateLock::new();
    // The listing is capped at 1 MiB and 1.5 s. 892 MiB approximates the
    // reported 935 MB. Measure access directly, independent of disk speed.
    for mib in [0, 892] {
        let mut f = Fixture::new(&lock);
        let root = f.tmp.path();
        let config = root.join("config");
        f.record.runtime.as_mut().unwrap().extra.insert(
            crate::AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY.into(),
            json!(config),
        );
        crate::write_session_record(&f.context, &f.record).unwrap();
        let projects = config.join("projects");
        let project = projects.join("synthetic");
        fs::create_dir_all(&project).unwrap();
        let path = project.join("old-conversation.jsonl");
        let mut history = fs::File::create(&path).unwrap();
        writeln!(
            history,
            "{}",
            json!({"sessionId":"old-conversation", "cwd":f.record.cwd,
            "type":"user","message":{"role":"user","content":"probe"}})
        )
        .unwrap();
        let row = json!({"sessionId":"old-conversation","type":"assistant",
            "message":{"role":"assistant","content":"x".repeat(64 * 1024)}})
        .to_string();
        let block = format!("{row}\n").repeat(16);
        for _ in 0..mib {
            history.write_all(block.as_bytes()).unwrap();
        }
        writeln!(
            history,
            "{}",
            json!({"sessionId":"old-conversation","type":"assistant",
            "message":{"role":"assistant","content":"done"}})
        )
        .unwrap();
        drop(history);
        assert_eq!(
            crate::resolve_provider_transcript_path_from_roots(
                AgentKind::Claude,
                "old-conversation",
                None,
                Some(&projects)
            ),
            Some(path.clone())
        );
        fs::write(
            root.join("fake-claude"),
            r#"#!/bin/sh
root=${0%/*}
[ "$*" = 'agents --json' ] && [ "$CLAUDE_CONFIG_DIR" = "$root/config" ] || exit 42
echo probe >> "$root/listings"
exec cat "$root/claude-agents.json"
"#,
        )
        .unwrap();
        f.start(true);
        f.stop("turn", "candidate");
        #[cfg(target_os = "linux")]
        let mut watch = watch_reads(&path);
        f.confirm_clear(true);
        let calls = fs::read_to_string(root.join("listings"))
            .unwrap()
            .lines()
            .count();
        eprintln!(
            "history bytes={}, native listings={calls}",
            path.metadata().unwrap().len()
        );
        assert_eq!(calls, 3);
        #[cfg(target_os = "linux")]
        assert_eq!(
            watch.read(&mut [0; 4096]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn idle_prompt_requires_the_matching_latest_qualifying_stop() {
    let lock = GlobalStateLock::new();
    for case in [
        "no-stop",
        "background_tasks_present",
        "stop_hook_active_no_background_tasks",
        "other-turn",
        "other-prompt",
        "before-idle-progress",
        "after-idle-progress",
        "clarification",
        "approval",
        "failure",
    ] {
        let f = Fixture::new(&lock);
        f.start(true);
        match case {
            "no-stop" => {}
            "other-turn" => f.stop("other", "candidate"),
            "background_tasks_present" | "stop_hook_active_no_background_tasks" => {
                f.stop("turn", case)
            }
            _ => f.stop("turn", "candidate"),
        }
        if case == "before-idle-progress" {
            f.event("work", "turn", "progress", json!({}));
        }
        match case {
            "failure" => f.event("fail", "turn", "turn_failed", json!({})),
            "other-prompt" => f.event("idle", "other", "turn_completed", json!({})),
            _ => f.idle_prompt(),
        }
        match case {
            "after-idle-progress" => f.event("work", "turn", "progress", json!({})),
            "approval" | "clarification" => f.event(
                "attention",
                "turn",
                "attention_requested",
                json!({"attention_id":"request", "attention_kind":case}),
            ),
            _ => {}
        }
        if matches!(case, "approval" | "clarification") {
            assert_eq!(f.refusal().code(), "agent-blocked");
            assert_eq!(f.open_tools(), Some(true));
        } else {
            f.assert_refused();
        }
    }
}

#[test]
fn only_exact_unambiguous_native_idle_can_retire_calls_after_idle_prompt() {
    let lock = GlobalStateLock::new();
    let idle = json!({"sessionId":"old-conversation","status":"idle"});
    let busy = json!({"sessionId":"old-conversation","status":"busy"});
    for listing in [
        json!([busy]),
        json!([idle, busy]),
        json!([{"sessionId":"old-conversation","state":"blocked"}]),
        json!([{"sessionId":"old-conversation","status":"shell"}]),
        json!([{"sessionId":"other","status":"idle"}]),
        Value::Null,
    ] {
        let f = Fixture::new(&lock);
        f.start(true);
        f.stop("turn", "candidate");
        f.idle_prompt();
        fs::write(f.tmp.path().join("claude-agents.json"), listing.to_string()).unwrap();
        f.assert_refused();
    }
}

#[test]
fn later_verified_tool_free_turn_recovers_unresolved_call() {
    let lock = GlobalStateLock::new();
    let f = Fixture::new(&lock);
    f.start(true);
    f.idle_prompt();
    assert_eq!(f.open_tools(), Some(true));
    f.event("next", "later", "turn_started", json!({}));
    f.stop("later", "candidate");
    f.confirm_clear(true);
}

#[test]
fn closure_does_not_transfer_to_another_conversation() {
    let lock = GlobalStateLock::new();
    let mut f = Fixture::new(&lock);
    f.start(true);
    f.stop("turn", "candidate");
    f.idle_prompt();
    activity::shadow::sample_claude_idle(&f.context, &f.record);
    assert_eq!(f.open_tools(), Some(false));
    f.record.provider_resume.as_mut().unwrap().session_id = "other".into();
    assert_eq!(f.open_tools(), None);
}

#[test]
fn cached_idle_from_before_stop_cannot_close_calls_after_idle_prompt() {
    let lock = GlobalStateLock::new();
    let f = Fixture::new(&lock);
    f.start(true);
    activity::shadow::sample_claude_idle(&f.context, &f.record);
    f.stop("turn", "candidate");
    f.idle_prompt();
    f.assert_refused();
}

#[test]
fn verified_idle_after_prompt_preserves_clear_guards() {
    let lock = GlobalStateLock::new();
    let f = Fixture::new(&lock);
    f.start(true);
    f.stop("turn", "candidate");
    f.idle_prompt();
    let ingress = activity::pending::probe_lock(&f.context, &f.record.id)
        .unwrap()
        .unwrap();
    assert_eq!(f.refusal().code(), "send-provider-event-pending");
    drop(ingress);
    fs::write(
        f.tmp.path().join("pane"),
        pane(AgentKind::Claude, Scenario::Draft),
    )
    .unwrap();
    assert_eq!(f.refusal().code(), "send-composer-not-empty");
    let registry = unread_mail(&f.context, &f.record);
    write_private_file(&registry, b"invalid registry").unwrap();
    assert_eq!(f.refusal().code(), "session-mailbox-unknown");
}

#[test]
fn an_unanswered_question_still_blocks_a_stop_with_native_idle() {
    let lock = GlobalStateLock::new();
    let f = Fixture::new(&lock);
    f.start(true);
    f.event(
        "question",
        "turn",
        "attention_requested",
        json!({"attention_id":"request", "attention_kind":"clarification"}),
    );
    f.stop("turn", "candidate");
    activity::shadow::sample_claude_idle(&f.context, &f.record);
    assert_eq!(
        activity::pending::claude_unsettled(&f.context, &f.record),
        Some(Some(activity::pending::ClaudeUnsettled::ProviderEvent))
    );
    assert!(!activity::pending::clear_needs_claude_sample(
        &f.context, &f.record
    ));
    assert_eq!(
        f.refusal().details().unwrap()["state"],
        "provider-event-pending"
    );
}
