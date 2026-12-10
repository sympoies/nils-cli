//! Clock progression inside one attempt must not consume a wake without delivery.
use super::*;
use pretty_assertions::assert_eq;

struct Fixture {
    _temp: tempfile::TempDir,
    context: CliContext,
    record: SessionRecord,
    args: GuardArgs,
    proof: std::cell::RefCell<Option<activity::shadow::StoppedIdle>>,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: temp.path().to_path_buf(),
            host: None,
        };
        let record: SessionRecord = serde_json::from_value(json!({
            "schema_version":"agent-session.session.v1", "id":"fixture", "agent":"claude",
            "mode":"interactive", "title":null, "cwd":"/", "tmux_session":"fixture",
            "prompt_file":null, "log_file":null, "created_at":"", "updated_at":"",
            "runtime":{"kind":"tmux", "tmux_session":"fixture", "generation":1,
                "launch_id":"runtime-one", "started_at":"2000-01-01T00:00:00Z"}
        }))
        .unwrap();
        let dir = context.state_dir.join("sessions/fixture");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("activity.json"), serde_json::to_vec(&json!({
        "schema_version":"agent-session.activity.v1", "runtime_id":"runtime-one", "runtime_generation":1,
        "state":{"schema_version":"agent-session.turn-state.v1", "phase":"working", "revision":3,
            "phase_changed_at":"2000-01-01T00:00:00Z",
            "source":{"kind":"provider_hook", "confidence":"observed", "provider":"claude"},
            "current_turn":{"provider_turn_id":"turn-one", "started_at":"2000-01-01T00:00:00Z"},
            "diagnostic":{"reason":"completion_evidence_pending"}},
        "last_provider_event_kind":"stop_observed", "last_provider_event_provider":"claude",
        "last_provider_event_turn_id":"turn-one", "last_provider_event_at":"2000-01-01T00:00:00Z",
        "last_event_at":"2000-01-01T00:00:00Z"
    })).unwrap()).unwrap();
        write_cached_idle(&dir.join("activity.shadow.json"), "2000-01-01T00:00:01Z");
        let args = GuardArgs {
            require_idle: true,
            ..GuardArgs::default()
        };
        Self {
            _temp: temp,
            context,
            record,
            args,
            proof: Default::default(),
        }
    }
    fn admission(&self) -> Admission<'_> {
        Admission {
            stopped_idle: &self.proof,
            context: &self.context,
            record: &self.record,
            args: &self.args,
            tmux_bin: Path::new("unused"),
            verify_composer: false,
            deadline: Instant::now() + Duration::from_secs(60),
        }
    }
    fn path(&self, name: &str) -> std::path::PathBuf {
        self.context.state_dir.join("sessions/fixture").join(name)
    }
    fn edit(&self, name: &str, change: impl FnOnce(&mut serde_json::Value)) {
        let path = self.path(name);
        let mut value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        change(&mut value);
        fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    }
}

fn write_cached_idle(path: &Path, observed_at: &str) {
    let document = json!({
        "schema_version":"agent-session.activity-shadow.v1", "runtime_id":"runtime-one",
        "runtime_generation":1, "activity_revision":3,
        "observation":{"observer_version":"claude-agents.v1", "rule_id":"claude_agents_idle",
            "projection":"waiting", "observed_at":observed_at, "disagrees":true}
    });
    fs::write(path, serde_json::to_vec(&document).unwrap()).unwrap();
}

fn at(seconds: u8) -> jiff::Timestamp {
    format!("2000-01-01T00:00:{seconds:02}Z").parse().unwrap()
}

#[test]
fn admitted_stopped_idle_survives_age_between_claim_and_submit() {
    let fixture = Fixture::new();
    let admission = fixture.admission();
    admission.idle_at("admission", at(30)).unwrap(); // age 29
    admission.idle_at("claimed", at(31)).unwrap(); // age 30
    admission.idle_at("submit", at(32)).unwrap(); // age 31
    let separate = fixture.admission();
    let unbound = Admission {
        stopped_idle: &Default::default(),
        ..separate
    };
    assert!(unbound.idle_at("claimed", at(32)).is_err());
    let retry = admission.idle_at("admission", at(32)).unwrap_err();
    assert_eq!(retry.details().unwrap()["safe_to_retry"], true);
}

#[test]
fn admitted_idle_is_revoked_by_current_conflicting_evidence() {
    use std::os::fd::AsRawFd;
    for case in [
        "runtime",
        "generation",
        "revision",
        "newer-work",
        "newer-waiting",
        "attention",
        "busy",
        "blocked",
        "ingress",
        "future",
        "backwards",
    ] {
        let fixture = Fixture::new();
        let admission = fixture.admission();
        admission.idle_at("admission", at(30)).unwrap();
        let mut record = fixture.record.clone();
        let mut ingress = None;
        match case {
            "runtime" => {
                record.runtime.as_mut().unwrap().launch_id = "replaced".into();
                for name in ["activity.json", "activity.shadow.json"] {
                    fixture.edit(name, |d| d["runtime_id"] = json!("replaced"));
                }
            }
            "generation" => {
                record.runtime.as_mut().unwrap().generation = 2;
                for name in ["activity.json", "activity.shadow.json"] {
                    fixture.edit(name, |d| d["runtime_generation"] = json!(2));
                }
            }
            "revision" => {
                fixture.edit("activity.json", |d| d["state"]["revision"] = json!(4));
                fixture.edit("activity.shadow.json", |d| d["activity_revision"] = json!(4));
            }
            "newer-work" => fixture.edit("activity.json", |d| {
                d["last_provider_event_kind"] = json!("progress");
                d["last_event_at"] = json!("2000-01-01T00:00:02Z");
            }),
            "newer-waiting" => fixture.edit("activity.json", |d| {
                d["state"]["revision"] = json!(4);
                d["state"]["phase"] = json!("waiting");
                d["state"]["current_turn"] = serde_json::Value::Null;
            }),
            "attention" => fixture.edit("activity.json", |d| d["state"]["current_turn"]["attention"] = json!({"kind":"clarification", "requested_at":"2000-01-01T00:00:02Z", "pending_count":1})),
            "busy" | "blocked" => fixture.edit("activity.shadow.json", |d| {
                d["observation"]["rule_id"] = json!(if case == "busy" {"claude_agents_busy"} else {"claude_agents_waiting_permission_prompt"});
                d["observation"]["projection"] = json!(if case == "busy" {"working"} else {"needs_input"});
            }),
            "ingress" => {
                let file = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(fixture.path(".activity-ingress.lock")).unwrap();
                // SAFETY: the fixture owns this descriptor until after the guard check.
                assert_eq!(unsafe {libc::flock(file.as_raw_fd(), libc::LOCK_SH)}, 0);
                ingress = Some(file);
            }
            "future" => fixture.edit("activity.shadow.json", |d| d["observation"]["observed_at"] = json!("2000-01-01T00:00:40Z")),
            "backwards" => fixture.edit("activity.shadow.json", |d| d["observation"]["observed_at"] = json!("2000-01-01T00:00:00Z")),
            _ => unreachable!(),
        }
        let changed = Admission {
            record: &record,
            ..admission
        };
        let error = changed.idle_at("claimed", at(30)).expect_err(case);
        assert_eq!(error.details().unwrap()["safe_to_retry"], false, "{case}");
        drop(ingress);
        if case == "busy" {
            fixture.edit("activity.shadow.json", |d| {
                d["observation"]["rule_id"] = json!("claude_agents_idle");
                d["observation"]["projection"] = json!("waiting");
            });
            assert!(changed.idle_at("claimed", at(32)).is_err());
        }
    }
}

#[test]
fn a_recent_observation_before_stop_cannot_admit_or_authorize_codex() {
    let mut fixture = Fixture::new();
    fixture.edit("activity.json", |d| {
        d["last_provider_event_at"] = json!("2000-01-01T00:00:02Z");
        d["last_event_at"] = json!("2000-01-01T00:00:02Z");
    });
    assert!(fixture.admission().idle_at("admission", at(30)).is_err());
    // Restore the positive control before changing only the provider.
    fixture.edit("activity.json", |d| {
        d["last_provider_event_at"] = json!("2000-01-01T00:00:00Z");
        d["last_event_at"] = json!("2000-01-01T00:00:00Z");
    });
    fixture.admission().idle_at("admission", at(30)).unwrap();
    fixture.record.agent = "codex".into();
    assert!(fixture.admission().idle_at("admission", at(30)).is_err());
}

const PROVIDER_SESSION: &str = "00000000-0000-4000-8000-000000000001";

/// A Stop ten minutes old that never received `idle_prompt`, with no cached
/// structured sample and a stub `claude agents --json` on `$bin_dir`.
fn stop_without_completion(bin_dir: &Path, stub_body: &str) -> (Fixture, std::path::PathBuf) {
    let calls = bin_dir.join("calls");
    let bin = bin_dir.join("claude");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\n[ -n \"$STUB_PROBE\" ] && exit 0\nprintf 'x\\n' >> '{}'\n{stub_body}\n",
            calls.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    // A sibling fork can hold the write descriptor until it execs (ETXTBSY).
    nils_test_support::cmd::retry_executable_file_busy(|| {
        std::process::Command::new(&bin)
            .env("STUB_PROBE", "1")
            .status()
    })
    .unwrap();
    let mut fixture = Fixture::new();
    let ago = |seconds: i64| {
        jiff::Timestamp::now()
            .checked_sub(jiff::SignedDuration::from_secs(seconds))
            .unwrap()
            .to_string()
    };
    let (started, stopped) = (ago(660), ago(600));
    fixture.edit("activity.json", |d| {
        d["state"]["phase_changed_at"] = json!(started);
        d["state"]["current_turn"]["started_at"] = json!(started);
        d["last_provider_event_at"] = json!(stopped);
        d["last_event_at"] = json!(stopped);
    });
    fs::remove_file(fixture.path("activity.shadow.json")).unwrap();
    let mut record = serde_json::to_value(&fixture.record).unwrap();
    record["provider_resume"] = json!({"provider":"claude", "session_id":PROVIDER_SESSION,
        "captured_at":"2000-01-01T00:00:00Z", "capture_method":"test", "resume_args":[]});
    fixture.record = serde_json::from_value(record).unwrap();
    // The sampler re-reads the stored record before it keeps a sample.
    crate::write_session_record(&fixture.context, &fixture.record).unwrap();
    (fixture, calls)
}

fn listing(status: &str) -> String {
    format!("printf '%s\\n' '[{{\"sessionId\":\"{PROVIDER_SESSION}\",\"status\":\"{status}\"}}]'")
}

fn call_count(calls: &Path) -> usize {
    fs::read_to_string(calls).map_or(0, |calls| calls.lines().count())
}

#[test]
fn exact_stop_without_cached_sample_is_admitted_by_one_live_idle_sample() {
    let lock = nils_test_support::GlobalStateLock::new();
    let stubs = tempfile::tempdir().unwrap();
    let (fixture, calls) = stop_without_completion(stubs.path(), &listing("idle"));
    let _bin = nils_test_support::EnvGuard::set(
        &lock,
        "AGENT_SESSION_CLAUDE_BIN",
        stubs.path().join("claude").to_str().unwrap(),
    );
    let admission = fixture.admission();
    admission
        .idle_at("admission", jiff::Timestamp::now())
        .expect("a live post-Stop idle sample admits the wake");
    admission
        .idle_at("claimed", jiff::Timestamp::now())
        .expect("the admitted proof is rechecked from the stored sample");
    assert_eq!(call_count(&calls), 1);
    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.path("activity.shadow.json")).unwrap()).unwrap();
    assert_eq!(stored["observation"]["rule_id"], "claude_agents_idle");
    assert_eq!(stored["activity_revision"], 3);
}

#[test]
fn stopped_wake_refreshes_expired_cached_idle_at_admission() {
    let lock = nils_test_support::GlobalStateLock::new();
    let stubs = tempfile::tempdir().unwrap();
    let (fixture, calls) = stop_without_completion(stubs.path(), &listing("idle"));
    let _bin = nils_test_support::EnvGuard::set(
        &lock,
        "AGENT_SESSION_CLAUDE_BIN",
        stubs.path().join("claude").to_str().unwrap(),
    );
    let stale = jiff::Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_secs(60))
        .unwrap();
    write_cached_idle(&fixture.path("activity.shadow.json"), &stale.to_string());

    let admission = fixture.admission();
    assert_eq!(
        admission
            .idle_at("admission", jiff::Timestamp::now())
            .map_err(|error| error.code().to_owned()),
        Ok(())
    );
    admission.idle_at("submit", jiff::Timestamp::now()).unwrap();
    assert_eq!(call_count(&calls), 1);
}

#[test]
fn stopped_wake_reports_stalled_completion_after_the_quiet_window() {
    let lock = nils_test_support::GlobalStateLock::new();
    let stubs = tempfile::tempdir().unwrap();
    let (fixture, calls) = stop_without_completion(stubs.path(), "exit 1");
    let _bin = nils_test_support::EnvGuard::set(
        &lock,
        "AGENT_SESSION_CLAUDE_BIN",
        stubs.path().join("claude").to_str().unwrap(),
    );
    // The second wake reads the freshly cached unavailable observation.
    // That observation must not hide an already stalled Stop.
    let admission = fixture.admission();
    for _ in 0..2 {
        let error = admission
            .idle_at("admission", jiff::Timestamp::now())
            .unwrap_err();
        assert_eq!(error.code(), "send-completion-evidence-missing");
        assert_eq!(
            error.details().unwrap()["reason"],
            "completion-evidence-stalled"
        );
    }
    assert_eq!(call_count(&calls), 1);
}

#[test]
fn exact_stop_without_cached_sample_stays_refused_unless_live_sample_is_idle() {
    for (case, body) in [
        ("busy", listing("busy")),
        ("waiting", listing("waiting")),
        ("unmatched", "printf '[]'".to_string()),
        ("unavailable", "exit 1".to_string()),
    ] {
        let lock = nils_test_support::GlobalStateLock::new();
        let stubs = tempfile::tempdir().unwrap();
        let (fixture, calls) = stop_without_completion(stubs.path(), &body);
        let _bin = nils_test_support::EnvGuard::set(
            &lock,
            "AGENT_SESSION_CLAUDE_BIN",
            stubs.path().join("claude").to_str().unwrap(),
        );
        let admission = fixture.admission();
        for _ in 0..2 {
            let error = admission
                .idle_at("admission", jiff::Timestamp::now())
                .expect_err(case);
            // The stored sample may surface as the unobservable refusal once
            // serve's own projection reads it; both are existing refusals.
            assert!(
                matches!(
                    error.code(),
                    "send-completion-evidence-missing" | "send-idle-unobservable"
                ),
                "{case}: {}",
                error.code()
            );
        }
        // The stored sample is reused for one sampler interval.
        assert_eq!(call_count(&calls), 1, "{case}");
    }
}

/// Ingest a real Claude turn that ends at a qualifying Stop while one tool call
/// never reported its result (an interrupted or denied tool), with no
/// `idle_prompt` and no cached structured sample.
fn ingest_stop_with_open_tool(fixture: &Fixture, completion_candidate_reason: &str) {
    fs::remove_file(fixture.path("activity.json")).unwrap();
    activity::activate_runtime(&fixture.context, &fixture.record).unwrap();
    let candidate = completion_candidate_reason == "candidate";
    for (id, kind, call, stop) in [
        ("turn-start", "turn_started", None, false),
        (
            "tool-start",
            "progress",
            Some(
                json!({"phase":"started", "call_id":format!("local:v1:{}", "a".repeat(64)),
                "input_digest":format!("local:v1:{}", "b".repeat(64))}),
            ),
            false,
        ),
        ("turn-stop", "stop_observed", None, true),
    ] {
        let event: activity::TurnEvent = serde_json::from_value(json!({
            "schema_version": activity::TURN_EVENT_VERSION, "event_id": id,
            "runtime_id": "runtime-one", "provider": "claude",
            "provider_session_id": PROVIDER_SESSION, "provider_turn_id": "turn-one",
            "kind": kind, "tool_call": call,
            "completion_candidate": stop && candidate,
            "completion_candidate_reason": stop.then_some(completion_candidate_reason),
            "confidence": "observed", "source_kind": "provider_hook"
        }))
        .unwrap();
        activity::ingest_event(&fixture.context, &fixture.record.id, event).unwrap();
    }
}

#[test]
fn stop_with_an_open_tool_call_is_woken_after_one_live_idle_sample() {
    let lock = nils_test_support::GlobalStateLock::new();
    let stubs = tempfile::tempdir().unwrap();
    let (fixture, calls) = stop_without_completion(stubs.path(), &listing("idle"));
    let _bin = nils_test_support::EnvGuard::set(
        &lock,
        "AGENT_SESSION_CLAUDE_BIN",
        stubs.path().join("claude").to_str().unwrap(),
    );
    ingest_stop_with_open_tool(&fixture, "candidate");
    let admission = fixture.admission();
    assert_eq!(
        admission
            .idle_at("admission", jiff::Timestamp::now())
            .map_err(|error| error.code().to_owned()),
        Ok(()),
        "a Stop whose turn left a tool call open must still take the live sample"
    );
    assert_eq!(call_count(&calls), 1);
    let state = activity::state_for_view(&fixture.context, &fixture.record).unwrap();
    assert_eq!(
        (state.phase, state.current_turn.is_none()),
        (activity::TurnPhase::Waiting, true)
    );
}

#[test]
fn stop_with_background_tasks_and_an_open_tool_call_stays_refused() {
    let lock = nils_test_support::GlobalStateLock::new();
    let stubs = tempfile::tempdir().unwrap();
    let (fixture, _calls) = stop_without_completion(stubs.path(), &listing("idle"));
    let _bin = nils_test_support::EnvGuard::set(
        &lock,
        "AGENT_SESSION_CLAUDE_BIN",
        stubs.path().join("claude").to_str().unwrap(),
    );
    ingest_stop_with_open_tool(&fixture, "background_tasks_present");
    assert!(
        fixture
            .admission()
            .idle_at("admission", jiff::Timestamp::now())
            .is_err()
    );
}
